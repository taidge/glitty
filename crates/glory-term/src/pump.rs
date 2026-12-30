//! Alacritty's standard EventLoop does not expose OSC 7/133. Keep its
//! platform PTY and ANSI processor, feeding the decoder under one model lock.
use super::{
    Listener,
    shell::{Decoder, Model},
};
use alacritty_terminal::{
    event::{Event, EventListener, OnResize},
    event_loop::Msg,
    sync::FairMutex,
    tty::{EventedPty, EventedReadWrite, Pty},
};
use polling::{Event as Interest, Events, PollMode, Poller};
use std::{
    collections::VecDeque,
    io::{self, Read, Write},
    sync::{Arc, mpsc},
    time::Instant,
};

pub(super) struct Sender {
    tx: mpsc::Sender<Msg>,
    poll: Arc<Poller>,
}
impl Sender {
    pub fn send(&self, msg: Msg) -> io::Result<()> {
        self.tx.send(msg).map_err(|_| io::ErrorKind::BrokenPipe)?;
        self.poll.notify()
    }
}

pub fn spawn(mut pty: Pty, model: Arc<FairMutex<Model>>, listener: Listener) -> io::Result<Sender> {
    let (tx, rx) = mpsc::channel();
    let sender = Sender {
        tx,
        poll: Arc::new(Poller::new()?),
    };
    let poll = sender.poll.clone();
    std::thread::Builder::new()
        .name("glitty-pty".into())
        .spawn(move || {
            // SAFETY: the worker exclusively owns pty and deregisters before drop.
            if unsafe { pty.register(&poll, Interest::readable(0), PollMode::Level) }.is_ok() {
                let _ = drive(&mut pty, &poll, rx, &model, &listener);
                let _ = pty.deregister(&poll);
            }
            model.lock().term.exit();
            listener.send_event(Event::Wakeup);
        })?;
    Ok(sender)
}

fn drive(
    pty: &mut Pty,
    poll: &Arc<Poller>,
    rx: mpsc::Receiver<Msg>,
    model: &FairMutex<Model>,
    listener: &Listener,
) -> io::Result<()> {
    let mut decoder = Decoder::default();
    let mut pending = VecDeque::<u8>::new();
    let mut events = Events::new();
    let mut interest = Interest::readable(0);
    let mut buffer = [0u8; 16384];
    loop {
        let deadline = decoder.ansi.sync_timeout().sync_timeout();
        events.clear();
        if let Err(e) = poll.wait(
            &mut events,
            deadline.map(|t| t.saturating_duration_since(Instant::now())),
        ) {
            if e.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(e);
        }
        if deadline.is_some_and(|t| Instant::now() >= t) {
            decoder.timeout(&mut model.lock());
            listener.send_event(Event::Wakeup);
        }
        let exit = !events.is_empty() && pty.next_child_event().is_some();
        for msg in rx.try_iter() {
            match msg {
                Msg::Shutdown => return Ok(()),
                Msg::Input(bytes) => pending.extend(bytes.iter().copied()),
                Msg::Resize(size) if !exit => pty.on_resize(size),
                Msg::Resize(_) => (),
            }
        }
        if exit || events.iter().any(|e| e.readable) {
            let mut processed = 0;
            // ConPTY posts child exit independently of its output reader.
            // Alacritty maps both "pending" and EOF to a zero-byte read.
            // Give the pipe a short quiet period after the final packet,
            // bounded even if a descendant keeps the console open.
            #[cfg(windows)]
            let drain_until = exit.then(|| Instant::now() + std::time::Duration::from_millis(250));
            #[cfg(windows)]
            let mut idle_since = None;
            loop {
                match pty.reader().read(&mut buffer) {
                    #[cfg(windows)]
                    Ok(0) if exit => {
                        let start = *idle_since.get_or_insert_with(Instant::now);
                        let quiet = start + std::time::Duration::from_millis(50);
                        let until = quiet.min(drain_until.unwrap());
                        let remaining = until.saturating_duration_since(Instant::now());
                        if remaining.is_zero() {
                            break;
                        }
                        events.clear();
                        // Notifications (e.g. a resize) can wake the poller early.
                        // Always read once more, even when the wait times out.
                        if let Err(e) = poll.wait(&mut events, Some(remaining))
                            && e.kind() != io::ErrorKind::Interrupted
                        {
                            break;
                        }
                    }
                    Ok(0) => break,
                    Ok(n) => {
                        decoder.push(&mut model.lock(), &buffer[..n]);
                        processed += n;
                        #[cfg(windows)]
                        if let Some(until) = drain_until {
                            idle_since = None;
                            if Instant::now() >= until {
                                break;
                            }
                        }
                        if !exit && processed >= 65536 {
                            break;
                        }
                    }
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) if e.kind() == io::ErrorKind::WouldBlock || exit => break,
                    #[cfg(target_os = "linux")]
                    Err(e) if e.raw_os_error() == Some(5) => break,
                    Err(e) => return Err(e),
                }
            }
            if processed > 0 && decoder.ansi.sync_bytes_count() < processed {
                listener.send_event(Event::Wakeup);
            }
        }
        if exit {
            decoder.timeout(&mut model.lock());
            return Ok(());
        }
        while !pending.is_empty() {
            match pty.writer().write(pending.as_slices().0) {
                Ok(0) => break,
                Ok(n) => {
                    pending.drain(..n);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        if interest.writable == pending.is_empty() {
            interest.writable = !pending.is_empty();
            pty.reregister(poll, interest, PollMode::Level)?;
        }
    }
}
