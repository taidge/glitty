//! Portable PTYs use blocking handles. A separate reader must remain live
//! while ConPTY is being closed and its final output is being drained.
use super::*;
use portable_pty::{CommandBuilder, native_pty_system};

impl Worker {
    pub(super) fn portable(
        &self,
        spec: &LaunchSpec,
        writes: Receiver<crate::input::Input>,
        fixture: bool,
        observer: Option<foreground::Start>,
        startup: &mut launch::Startup,
    ) -> Result<Option<i32>, String> {
        let initial = launch::pty_size(spec.geometry);
        let program = &spec.program;
        let mut shell_cmd = marks::ShellCommand::from_spec(spec);
        #[cfg(unix)]
        if fixture {
            shell_cmd.env("HISTFILE", "/dev/null");
        }
        // Shells read their startup files asynchronously after spawn.
        // Retain the guard until the child is reaped.
        let _startup = marks::configure(&mut shell_cmd, program, fixture, self.shell_integration);

        let [exe, args @ ..] = shell_cmd.get_argv().as_slice() else {
            return Err("Missing PTY program".into());
        };
        let mut command = CommandBuilder::new(exe);
        command.cwd(&spec.cwd);
        command.env("PWD", &spec.cwd);
        command.env("TERM", "xterm-256color");
        command.env("COLORTERM", "truecolor");
        command.args(args);
        for (name, value) in shell_cmd.overrides() {
            if let Some(value) = value {
                command.env(name, value);
            } else {
                command.env_remove(name);
            }
        }

        let pair = native_pty_system()
            .openpty(initial)
            .map_err(|e| e.to_string())?;
        let reader = pair.master.try_clone_reader().map_err(|e| e.to_string())?;
        let writer = pair.master.take_writer().map_err(|e| e.to_string())?;
        // Prepare both I/O paths before launching the child. No fallible worker
        // setup remains after spawn, so the child always has a reaper.
        let live = Arc::new(AtomicBool::new(true));
        let drained = self.start_reader(reader, live.clone())?;
        self.start_writer(writer, writes, live.clone())?;
        if self.shared.closing.load(Ordering::Acquire) {
            return Ok(None);
        }
        let mut child = pair
            .slave
            .spawn_command(command)
            .map_err(|e| e.to_string())?;
        drop(pair.slave);
        // Capture the lifetime stamp while we still own the live child.
        // Monitoring is optional and must not interfere with reaping.
        let mut schedule = Schedule::new(initial);
        let monitor = child.process_id().and_then(|pid| {
            observer.and_then(|start| start(pid, foreground::Publisher(self.commands.clone())))
        });
        #[cfg(unix)]
        let mut monitor = monitor;
        #[cfg(unix)]
        let mut poll_group = Instant::now();
        startup.complete(&self.shared);
        let mut reaped = false;

        let result = loop {
            if self.shared.closing.load(Ordering::Acquire) {
                break Ok(None);
            }
            #[cfg(unix)]
            if let Some(watch) = monitor.as_mut()
                && Instant::now() >= poll_group
            {
                watch.group(
                    pair.master
                        .process_group_leader()
                        .and_then(|id| u32::try_from(id).ok()),
                );
                poll_group = Instant::now() + Duration::from_millis(200);
            }
            match child.try_wait() {
                Ok(Some(status)) => {
                    reaped = true;
                    break Ok(Some(status.exit_code() as i32));
                }
                Err(error) => break Err(error.to_string()),
                Ok(None) => {}
            }
            if let Some(next) = schedule.take_resize(Instant::now())
                && let Err(error) = pair.master.resize(next)
            {
                break Err(error.to_string());
            }
            let wait = schedule
                .tick(&self.shared)
                .unwrap_or(Duration::MAX)
                .min(Duration::from_millis(120));
            match self.events.recv_timeout(wait) {
                Ok(Control::Error(error)) => break Err(error),
                Ok(Control::Close) => break Ok(None),
                Ok(command) => schedule.control(&self.shared, command),
                Err(mpsc::RecvTimeoutError::Timeout) => {}
                Err(mpsc::RecvTimeoutError::Disconnected) => break Ok(None),
            }
        };
        live.store(false, Ordering::Release);
        drop(monitor);
        // A simultaneous UI close must never signal a PID already reaped
        // by try_wait and potentially reassigned to another process.
        if !reaped {
            let _ = child.kill();
            let _ = child.wait();
        }
        // On Windows ClosePseudoConsole can block while ConPTY flushes. Keep
        // the reader independent and draining through this point.
        drop(pair.master);
        let _ = drained.recv_timeout(Duration::from_millis(250));
        result
    }

    fn start_reader(
        &self,
        mut reader: Box<dyn Read + Send>,
        live: Arc<AtomicBool>,
    ) -> Result<Receiver<()>, String> {
        let commands = self.commands.clone();
        let shared = self.shared.clone();
        let (finished, drained) = mpsc::channel();
        thread::Builder::new()
            .name("glitty-pty-read".into())
            .spawn(move || {
                let mut buffer = [0u8; 16 * 1024];
                loop {
                    match reader.read(&mut buffer) {
                        Ok(0) => break,
                        Ok(n) => {
                            if shared.process(&buffer[..n], live.load(Ordering::Acquire)) {
                                let _ = commands.send(Control::Paint);
                            }
                        }
                        #[cfg(target_os = "linux")]
                        Err(e) if e.raw_os_error() == Some(5) => break,
                        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                        Err(e) => {
                            if !matches!(
                                e.kind(),
                                io::ErrorKind::BrokenPipe | io::ErrorKind::UnexpectedEof
                            ) {
                                let _ = commands.send(Control::Error(e.to_string()));
                            }
                            break;
                        }
                    }
                }
                let _ = finished.send(());
            })
            .map_err(|e| e.to_string())?;
        Ok(drained)
    }

    fn start_writer(
        &self,
        mut writer: Box<dyn Write + Send>,
        writes: Receiver<crate::input::Input>,
        live: Arc<AtomicBool>,
    ) -> Result<(), String> {
        let commands = self.commands.clone();
        let shared = self.shared.clone();
        thread::Builder::new()
            .name("glitty-pty-write".into())
            .spawn(move || {
                while live.load(Ordering::Acquire)
                    && !shared.exited.load(Ordering::Acquire)
                    && !shared.closing.load(Ordering::Acquire)
                {
                    match writes.recv_timeout(Duration::from_millis(100)) {
                        Ok(input) => {
                            if !live.load(Ordering::Acquire)
                                || shared.exited.load(Ordering::Acquire)
                                || shared.closing.load(Ordering::Acquire)
                            {
                                break;
                            }
                            let Some(bytes) = input.into_bytes() else {
                                continue;
                            };
                            if let Err(error) =
                                writer.write_all(&bytes).and_then(|_| writer.flush())
                            {
                                let _ = commands.send(Control::Error(error.to_string()));
                                break;
                            }
                        }
                        Err(mpsc::RecvTimeoutError::Timeout) => continue,
                        Err(mpsc::RecvTimeoutError::Disconnected) => break,
                    }
                }
            })
            .map_err(|e| e.to_string())?;
        Ok(())
    }
}
