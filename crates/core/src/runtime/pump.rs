//! A polling PTY has a single owner. UI input and protocol responses are
//! drained by this worker even if the host never acknowledges a frame.
use super::*;
use alacritty_terminal::{
    event::{OnResize, WindowSize},
    tty::{self, ChildEvent, EventedPty, EventedReadWrite, Pty},
};
use polling::{Event as Interest, Events, PollMode, Poller};

pub(super) fn run(
    worker: &Worker,
    spec: &LaunchSpec,
    writes: Receiver<input::Input>,
    fixture: bool,
    observer: Option<foreground::Start>,
    startup: &mut launch::Startup,
    poll: &Arc<Poller>,
) -> io::Result<Option<i32>> {
    // An empty string and removal have different shell semantics. Never
    // silently inherit a variable the caller explicitly asked to remove.
    for value in spec.env.values() {
        if value.is_none() {
            return Err(io::Error::new(
                io::ErrorKind::Unsupported,
                "Removing environment variables requires the portable PTY driver",
            ));
        }
    }
    let mut shell_cmd = marks::ShellCommand::from_spec(spec);
    #[cfg(unix)]
    if fixture {
        shell_cmd.env("HISTFILE", "/dev/null");
    }
    // Shells read their startup files asynchronously after spawn.
    // Retain temporary init scripts until after the PTY loop exits.
    let startup_files = marks::configure(
        &mut shell_cmd,
        &spec.program,
        fixture,
        worker.shell_integration,
    );
    let [exe, raw_args @ ..] = shell_cmd.get_argv().as_slice() else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Missing PTY program",
        ));
    };
    let raw_program = exe
        .to_str()
        .ok_or_else(|| io::Error::new(io::ErrorKind::InvalidInput, "PTY program is not UTF-8"))?;
    #[cfg(windows)]
    let program = quote_windows_program(raw_program)?;
    #[cfg(not(windows))]
    let program = raw_program.to_owned();
    let mut args = Vec::with_capacity(raw_args.len());
    for arg in raw_args {
        args.push(
            arg.to_str()
                .ok_or_else(|| {
                    io::Error::new(io::ErrorKind::InvalidInput, "PTY argument is not UTF-8")
                })?
                .to_owned(),
        );
    }
    let mut options = tty::Options {
        shell: Some(tty::Shell::new(program, args)),
        working_directory: Some(spec.cwd.clone()),
        env: [
            ("TERM".into(), "xterm-256color".into()),
            ("COLORTERM".into(), "truecolor".into()),
        ]
        .into(),
        #[cfg(windows)]
        escape_args: true,
        ..Default::default()
    };
    for (name, value) in shell_cmd.overrides() {
        let key = name.to_str().ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::InvalidInput,
                "Environment variable name is not UTF-8",
            )
        })?;
        match value {
            Some(val) => {
                let val = val.to_str().ok_or_else(|| {
                    io::Error::new(
                        io::ErrorKind::InvalidInput,
                        "Environment variable value is not UTF-8",
                    )
                })?;
                options.env.insert(key.to_owned(), val.to_owned());
            }
            None => {
                options.env.remove(key);
            }
        }
    }

    let mut pty = tty::new(&options, spec.geometry.window(), 0)?;
    // SAFETY: this worker owns the PTY until after deregistration.
    unsafe { pty.register(poll, Interest::readable(0), PollMode::Level)? };
    let mut schedule = Schedule::new(launch::pty_size(spec.geometry));
    #[cfg(windows)]
    let pid = pty.child_watcher().pid().map(|pid| pid.get());
    #[cfg(unix)]
    let pid = Some(pty.child().id());
    let monitor = pid.and_then(|pid| {
        observer.and_then(|start| start(pid, foreground::Publisher(worker.commands.clone())))
    });
    startup.complete(&worker.shared);
    let result = drive(
        worker,
        &mut pty,
        poll,
        writes,
        &mut schedule,
        monitor.is_some(),
    );
    drop(monitor);
    let _ = pty.deregister(poll);
    drop(startup_files);
    result
}

/// Alacritty's Windows ConPTY backend passes `Shell::program` verbatim into
/// `CreateProcessW(NULL, lpCommandLine, ...)`. Quote paths containing spaces
/// or tabs (without double-quoting pre-quoted strings) to prevent CWE-428
/// unquoted search-path hijacking and UCRT `argv[0]` splitting.
#[cfg(any(windows, test))]
fn quote_windows_program(program: &str) -> io::Result<String> {
    let inner = if program.len() >= 2 && program.starts_with('"') && program.ends_with('"') {
        &program[1..program.len() - 1]
    } else {
        program
    };
    if inner.is_empty() || inner.contains('"') {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Invalid quotes in PTY program path",
        ));
    }
    if inner.contains([' ', '\t']) {
        Ok(format!("\"{inner}\""))
    } else {
        Ok(inner.to_owned())
    }
}

fn drive(
    worker: &Worker,
    pty: &mut Pty,
    poll: &Arc<Poller>,
    writes: Receiver<input::Input>,
    schedule: &mut Schedule,
    monitored: bool,
) -> io::Result<Option<i32>> {
    let shared = &worker.shared;
    let mut events = Events::new();
    let mut interest = Interest::readable(0);
    let mut buffer = [0u8; 16384];
    let mut pending = Pending::default();
    loop {
        if shared.closing.load(Ordering::Acquire) {
            return Ok(None);
        }
        // On Windows a child can exit before the watcher is registered.
        // The notification then lives only in its channel, not in Events.
        let child = pty.next_child_event();
        let readable = child.is_some() || events.iter().any(|event| event.readable);
        if readable && drain(pty, poll, &mut events, &mut buffer, shared, child.is_some())? {
            schedule.dirty = true;
        }
        if let Some(ChildEvent::Exited(status)) = child {
            return Ok(status.and_then(|s| s.code()));
        }
        for command in worker.events.try_iter() {
            match command {
                Control::Close => return Ok(None),
                #[cfg(feature = "pty-portable")]
                Control::Error(error) => return Err(io::Error::other(error)),
                command => schedule.control(shared, command),
            }
        }
        if let Some(next) = schedule.take_resize(Instant::now()) {
            pty.on_resize(WindowSize {
                num_lines: next.rows,
                num_cols: next.cols,
                cell_width: next.pixel_width / next.cols,
                cell_height: next.pixel_height / next.rows,
            });
        }

        let mut wait = schedule.tick(shared);
        if monitored {
            // The optional host monitor uses a plain mpsc publisher.
            wait = Some(
                wait.unwrap_or(Duration::MAX)
                    .min(Duration::from_millis(120)),
            );
        }
        // Flush after processing output and expired synchronized updates.
        // A caller racing this drain also notifies the poller after enqueue.
        let writable = pending.write(pty.writer(), &writes)?;
        if writable != interest.writable {
            interest.writable = writable;
            pty.reregister(poll, interest, PollMode::Level)?;
        }
        events.clear();
        if let Err(e) = poll.wait(&mut events, wait)
            && e.kind() != io::ErrorKind::Interrupted
        {
            return Err(e);
        }
    }
}

// Keep only one partially written input outside the bounded channel.
// Do not flatten the queue into an unbounded byte deque when a child stalls.
#[derive(Default)]
struct Pending {
    guard: Option<input::PasteGuard>,
    bytes: Vec<u8>,
    offset: usize,
}

impl Pending {
    fn write(
        &mut self,
        writer: &mut impl Write,
        writes: &Receiver<input::Input>,
    ) -> io::Result<bool> {
        let mut budget = 64 * 1024;
        while budget > 0 {
            if self.offset == self.bytes.len() {
                let Ok(input) = writes.try_recv() else {
                    self.bytes = Vec::new();
                    self.offset = 0;
                    return Ok(false);
                };
                let Some((bytes, guard)) = input.parts() else {
                    continue;
                };
                self.bytes = bytes;
                self.guard = guard;
                self.offset = 0;
                if self.bytes.is_empty() {
                    continue;
                }
            }
            // Retry the check after WouldBlock, but always finish a started bracket.
            if self.guard.as_ref().is_some_and(|g| !g.valid()) {
                self.guard = None;
                self.bytes.clear();
                continue;
            }
            let end = self.bytes.len().min(self.offset + budget);
            match writer.write(&self.bytes[self.offset..end]) {
                Ok(0) => break,
                Ok(n) => {
                    self.guard = None;
                    self.offset += n;
                    budget -= n;
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(e),
            }
        }
        Ok(true)
    }
}

fn drain(
    pty: &mut Pty,
    poll: &Arc<Poller>,
    events: &mut Events,
    buffer: &mut [u8],
    shared: &Shared,
    exit: bool,
) -> io::Result<bool> {
    #[cfg(unix)]
    let _ = (poll, events);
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
        match pty.reader().read(buffer) {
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
                if let Err(e) = poll.wait(events, Some(remaining))
                    && e.kind() != io::ErrorKind::Interrupted
                {
                    break;
                }
            }
            Ok(0) => break,
            Ok(n) => {
                shared.process(&buffer[..n], !exit);
                processed += n;
                #[cfg(windows)]
                if let Some(until) = drain_until {
                    idle_since = None;
                    if Instant::now() >= until {
                        break;
                    }
                }
                if (!exit && processed >= 65536) || shared.closing.load(Ordering::Acquire) {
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
    Ok(processed > 0)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_blocked_writer_does_not_drain_or_reorder_the_input_queue() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut pending = Pending::default();
        tx.try_send(input::Input::Direct(b"abcd".to_vec())).unwrap();
        let mut early = [0; 2];
        assert!(pending.write(&mut &mut early[..], &rx).unwrap());
        assert_eq!(&early, b"ab");
        tx.try_send(input::Input::Direct(b"ef".to_vec())).unwrap();
        assert!(pending.write(&mut &mut [0u8; 0][..], &rx).unwrap());
        assert!(matches!(
            tx.try_send(input::Input::Direct(vec![0])),
            Err(mpsc::TrySendError::Full(_)),
        ));
        let mut tail = Vec::new();
        assert!(!pending.write(&mut tail, &rx).unwrap());
        assert_eq!(tail, b"cdef");
    }

    #[test]
    fn revoked_replies_are_checked_only_when_reaching_the_writer() {
        let (tx, rx) = mpsc::sync_channel(2);
        let permit = Arc::new(());
        tx.try_send(input::Input::Automatic(
            b"cancel".to_vec(),
            Arc::downgrade(&permit),
        ))
        .unwrap();
        tx.try_send(input::Input::Direct(b"keep".to_vec())).unwrap();
        drop(permit);
        let mut tail = Vec::new();
        assert!(!Pending::default().write(&mut tail, &rx).unwrap());
        assert_eq!(tail, b"keep");
    }

    #[test]
    fn paste_rechecks_after_block_but_finishes_partial_brackets() {
        let h = crate::mouse_tests::Harness::new(2);
        let mut pending = Pending::default();
        h.term.paste_checked("stale", false, Some(false)).unwrap();
        assert!(pending.write(&mut &mut [0u8; 0][..], &h.writes).unwrap());
        h.feed(b"\x1b[?2004h");
        h.term.paste_checked("ok", false, Some(true)).unwrap();
        let mut start = [0; 2];
        assert!(pending.write(&mut &mut start[..], &h.writes).unwrap());
        h.feed(b"\x1b[?2004l");
        let mut tail = start.to_vec();
        assert!(!pending.write(&mut tail, &h.writes).unwrap());
        assert_eq!(tail, b"\x1b[200~ok\x1b[201~");
    }

    #[test]
    fn windows_program_paths_with_spaces_are_quoted_once_and_embedded_quotes_rejected() {
        assert_eq!(
            quote_windows_program(r"C:\Program Files\PowerShell\7\pwsh.exe").unwrap(),
            r#""C:\Program Files\PowerShell\7\pwsh.exe""#
        );
        assert_eq!(
            quote_windows_program(r#""C:\Program Files\PowerShell\7\pwsh.exe""#).unwrap(),
            r#""C:\Program Files\PowerShell\7\pwsh.exe""#
        );
        assert_eq!(
            quote_windows_program(r"C:\Windows\System32\cmd.exe").unwrap(),
            r"C:\Windows\System32\cmd.exe"
        );
        for bad in [
            "",
            "\"\"",
            r#"C:\bad"quote\pwsh.exe"#,
            r#""C:\unclosed.exe"#,
        ] {
            assert_eq!(
                quote_windows_program(bad).unwrap_err().kind(),
                io::ErrorKind::InvalidInput,
                "{bad:?}"
            );
        }
    }
}
