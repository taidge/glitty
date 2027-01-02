//! Shared startup handshake, event delivery and close receipts.
use super::*;

type Waiters = Arc<Mutex<Option<Vec<Sender<()>>>>>;

pub(crate) struct Lifetime {
    started: Arc<AtomicBool>,
    pub(super) reason: Arc<Mutex<Option<crate::ExitReason>>>,
    notifications: Sender<Option<Event>>,
    waiters: Waiters,
    pub(super) waker: Option<Arc<dyn crate::transport::TransportWaker>>,
    #[cfg(feature = "pty-alacritty")]
    pub(super) poll: Option<Arc<polling::Poller>>,
}

impl Lifetime {
    pub(super) fn wake(&self) {
        if let Some(waker) = &self.waker {
            waker.wake();
        }
        #[cfg(feature = "pty-alacritty")]
        if let Some(poll) = &self.poll {
            let _ = poll.notify();
        }
    }

    pub(super) fn stop_notifications(&self) {
        let _ = self.notifications.send(None);
    }

    pub(super) fn started(&self) -> bool {
        self.started.load(Ordering::Acquire)
    }

    pub(super) fn subscribe(&self, tx: Sender<()>) {
        if let Some(waiters) = self.waiters.lock().unwrap().as_mut() {
            waiters.push(tx);
        } else {
            let _ = tx.send(());
        }
    }
}

struct Completion(Waiters);

impl Drop for Completion {
    fn drop(&mut self) {
        if let Some(waiters) = self.0.lock().unwrap().take() {
            for tx in waiters {
                let _ = tx.send(());
            }
        }
    }
}

pub(crate) struct Startup {
    pub(super) started: Arc<AtomicBool>,
    pub(super) ready: Option<Sender<Result<(), String>>>,
}

impl Startup {
    pub(crate) fn complete(&mut self, shared: &Shared) {
        let mut display = shared.source.0.lock().unwrap();
        self.started.store(true, Ordering::Release);
        shared.pending.store(false, Ordering::Release);
        shared.publish(&display);
        display.dirty = false;
        drop(display);
        if let Some(tx) = self.ready.take() {
            let _ = tx.send(Ok(()));
        }
    }
}

pub(crate) fn pty_size(geometry: Geometry) -> PtySize {
    let w = geometry.window();
    PtySize {
        rows: w.num_lines,
        cols: w.num_cols,
        pixel_width: w.num_cols.saturating_mul(w.cell_width),
        pixel_height: w.num_lines.saturating_mul(w.cell_height),
    }
}

#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
pub(super) fn shell_spec(
    root: &Path,
    rows: u16,
    cols: u16,
    profile: Option<&profiles::Profile>,
) -> Result<LaunchSpec, String> {
    let (program, args, env) = if let Some(profile) = profile {
        if !profile.path.is_absolute() || !profile.path.is_file() {
            return Err(format!(
                "Terminal executable unavailable: {}",
                profile.path.display()
            ));
        }
        (
            profile.path.clone(),
            profile.args.clone(),
            profile.env.clone(),
        )
    } else {
        #[cfg(windows)]
        let args = vec!["-NoLogo".into(), "-NoProfile".into()];
        #[cfg(not(windows))]
        let args = Vec::new();
        (default_shell(), args, Default::default())
    };
    Ok(LaunchSpec {
        program,
        args,
        env,
        cwd: root.to_owned(),
        geometry: Geometry::new(cols, rows, 8., 20.),
    })
}

#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
pub(crate) fn launch(
    spec: LaunchSpec,
    driver: Driver,
    options: SpawnOptions,
    notify: impl Fn(Event) + Send + Sync + 'static,
    wait_ready: bool,
    monitor: Option<foreground::Start>,
    init: impl FnOnce(&mut Display),
) -> Result<Terminal, String> {
    let title = spec
        .program
        .file_stem()
        .unwrap_or_default()
        .to_string_lossy()
        .into_owned();
    let (input, writes) = mpsc::sync_channel(256);
    let window = spec.geometry.window();
    let mut display = Display::new(
        window.num_lines,
        window.num_cols,
        options.scrollback.lines(),
        input.clone(),
    );
    display.cell_size = (window.cell_width, window.cell_height);
    display.palette = options.palette;
    if let Some(history) = options.replay {
        display.restore_replay(&history);
    }
    display.notifications.configure(options.notifications);
    display.set_interaction(options.interaction);
    display.automatic.replace(options.auto_replies);
    init(&mut display);

    let (commands, events) = mpsc::channel();
    let (ready, handshake) = mpsc::channel();
    let started = Arc::new(AtomicBool::new(false));
    let mut startup = Startup {
        started: started.clone(),
        ready: wait_ready.then_some(ready),
    };
    let waiters = Arc::new(Mutex::new(Some(Vec::new())));
    let completion = Completion(waiters.clone());

    // Construct the waker before spawning. The UI may enqueue a key or a
    // resize before tty::new finishes, so the pump drains before its first wait.
    #[cfg(feature = "pty-alacritty")]
    let poll = if driver == Driver::Alacritty {
        Some(Arc::new(polling::Poller::new().map_err(|e| e.to_string())?))
    } else {
        None
    };
    let reason = Arc::new(Mutex::new(None));
    let (out, delivery) = mpsc::channel();
    let life = Lifetime {
        notifications: out.clone(),
        reason: reason.clone(),
        started: started.clone(),
        waiters,
        waker: None,
        #[cfg(feature = "pty-alacritty")]
        poll: poll.clone(),
    };

    // publish() is also used under the grid lock by local scrolling. Keep
    // callbacks ordered without running host code while holding that lock.
    let shared = Arc::new(Shared {
        source: BufferSource(Arc::new(Mutex::new(display))),
        frame: Default::default(),
        title: Default::default(),
        directory: Default::default(),
        notify: Box::new(move |event| {
            if started.load(Ordering::Acquire) || matches!(event, Event::Exit(_)) {
                let _ = out.send(Some(event));
            }
        }),
        pending: AtomicBool::new(false),
        closing: AtomicBool::new(false),
        exited: AtomicBool::new(false),
        application_cursor: AtomicBool::new(false),
    });

    let owner = Arc::downgrade(&shared);
    thread::Builder::new()
        .name("glitty-notify".into())
        .spawn(move || {
            while let Ok(Some(event)) = delivery.recv() {
                if owner
                    .upgrade()
                    .is_none_or(|s| s.closing.load(Ordering::Acquire))
                {
                    break;
                }
                notify(event);
            }
        })
        .map_err(|e| e.to_string())?;

    let worker = Worker {
        #[cfg(feature = "pty-portable")]
        shell_integration: options.shell_integration,
        shared: shared.clone(),
        commands: commands.clone(),
        events,
    };
    let program = title.clone();
    thread::Builder::new()
        .name("glitty-pty".into())
        .spawn(move || {
            let _completion = completion;
            let result: Result<Option<i32>, String> = if !spec.cwd.is_dir() {
                Err(format!("Folder unavailable: {}", spec.cwd.display()))
            } else if worker.shared.closing.load(Ordering::Acquire) {
                Ok(None)
            } else {
                match driver {
                    #[cfg(feature = "pty-portable")]
                    Driver::Portable => {
                        worker.portable(&spec, writes, options.fixture, monitor, &mut startup)
                    }
                    #[cfg(feature = "pty-alacritty")]
                    Driver::Alacritty => pump::run(
                        &worker,
                        &spec,
                        writes,
                        options.fixture,
                        monitor,
                        &mut startup,
                        poll.as_ref().unwrap(),
                    )
                    .map_err(|e| e.to_string()),
                }
            };
            use crate::ExitReason;
            let shared = &worker.shared;
            let end = if shared.closing.load(Ordering::Acquire) {
                ExitReason::Closed
            } else {
                match result {
                    Ok(code) => ExitReason::Exited(code),
                    Err(error) if startup.started.load(Ordering::Acquire) => {
                        ExitReason::IoError(error)
                    }
                    Err(error) => ExitReason::StartupFailed(error),
                }
            };
            shared.exited.store(true, Ordering::Release);
            if let Some(tx) = startup.ready.take() {
                let message = match end {
                    ExitReason::StartupFailed(error) => error,
                    _ => "Terminal launch cancelled".to_owned(),
                };
                let _ = tx.send(Err(message));
                return;
            }
            shared.finish_output();
            // Observing a terminal reason guarantees that the last frame,
            // title and directory are already available to a racing reader.
            *reason.lock().unwrap() = Some(end.clone());
            if !shared.closing.load(Ordering::Acquire) {
                let message = match end {
                    ExitReason::Exited(Some(code)) => format!("{program} exited with code {code}"),
                    ExitReason::Exited(None) => format!("{program} exited"),
                    ExitReason::StartupFailed(error) | ExitReason::IoError(error) => {
                        format!("Terminal error: {error}")
                    }
                    ExitReason::Closed => return,
                };
                (shared.notify)(Event::Exit(message));
            }
        })
        .map_err(|e| e.to_string())?;
    if wait_ready {
        handshake
            .recv()
            .map_err(|_| "Terminal startup interrupted".to_owned())??;
    }
    Ok(Terminal {
        title,
        shared,
        input,
        commands,
        finished: Some(life),
    })
}

pub(crate) fn launch_transport(
    title: String,
    geometry: Geometry,
    options: SpawnOptions,
    mut transport: Box<dyn crate::transport::Transport>,
    notify: impl Fn(Event) + Send + Sync + 'static,
    wait_ready: bool,
    init: impl FnOnce(&mut Display),
) -> Result<Terminal, String> {
    let (input, writes) = mpsc::sync_channel(256);
    let window = geometry.window();
    let mut display = Display::new(
        window.num_lines,
        window.num_cols,
        options.scrollback.lines(),
        input.clone(),
    );
    display.cell_size = (window.cell_width, window.cell_height);
    display.palette = options.palette;
    if let Some(history) = options.replay {
        display.restore_replay(&history);
    }
    display.notifications.configure(options.notifications);
    display.set_interaction(options.interaction);
    display.automatic.replace(options.auto_replies);
    init(&mut display);

    let (commands, events) = mpsc::channel();
    let (ready, handshake) = mpsc::channel();
    let started = Arc::new(AtomicBool::new(false));
    let mut startup = Startup {
        started: started.clone(),
        ready: wait_ready.then_some(ready),
    };
    let waiters = Arc::new(Mutex::new(Some(Vec::new())));
    let completion = Completion(waiters.clone());

    let (waker, fallback_rx) = match transport.waker() {
        Some(custom) => (Some(custom), None),
        None => {
            let (tx, rx) = mpsc::sync_channel(1);
            let waker: Arc<dyn crate::transport::TransportWaker> = Arc::new(move || {
                let _ = tx.try_send(());
            });
            (Some(waker), Some(rx))
        }
    };

    let reason = Arc::new(Mutex::new(None));
    let (out, delivery) = mpsc::channel();
    let life = Lifetime {
        notifications: out.clone(),
        reason: reason.clone(),
        started: started.clone(),
        waiters,
        waker,
        #[cfg(feature = "pty-alacritty")]
        poll: None,
    };

    let shared = Arc::new(Shared {
        source: BufferSource(Arc::new(Mutex::new(display))),
        frame: Default::default(),
        title: Default::default(),
        directory: Default::default(),
        notify: Box::new(move |event| {
            if started.load(Ordering::Acquire) || matches!(event, Event::Exit(_)) {
                let _ = out.send(Some(event));
            }
        }),
        pending: AtomicBool::new(false),
        closing: AtomicBool::new(false),
        exited: AtomicBool::new(false),
        application_cursor: AtomicBool::new(false),
    });

    let owner = Arc::downgrade(&shared);
    thread::Builder::new()
        .name("glitty-notify".into())
        .spawn(move || {
            while let Ok(Some(event)) = delivery.recv() {
                if owner
                    .upgrade()
                    .is_none_or(|s| s.closing.load(Ordering::Acquire))
                {
                    break;
                }
                notify(event);
            }
        })
        .map_err(|e| e.to_string())?;

    let worker_shared = shared.clone();
    let program = if title.is_empty() {
        "session".to_owned()
    } else {
        title.clone()
    };
    thread::Builder::new()
        .name("glitty-transport".into())
        .spawn(move || {
            let _completion = completion;
            let result = if worker_shared.closing.load(Ordering::Acquire) {
                Ok(None)
            } else {
                crate::transport::run(
                    &worker_shared,
                    &events,
                    &mut *transport,
                    geometry,
                    writes,
                    &mut startup,
                    fallback_rx.as_ref(),
                )
                .map_err(|e| e.to_string())
            };
            transport.close();

            use crate::ExitReason;
            let end = if worker_shared.closing.load(Ordering::Acquire) {
                ExitReason::Closed
            } else {
                match result {
                    Ok(code) => ExitReason::Exited(code),
                    Err(error) if startup.started.load(Ordering::Acquire) => {
                        ExitReason::IoError(error)
                    }
                    Err(error) => ExitReason::StartupFailed(error),
                }
            };
            worker_shared.exited.store(true, Ordering::Release);
            if let Some(tx) = startup.ready.take() {
                let message = match end {
                    ExitReason::StartupFailed(error) => error,
                    _ => "Terminal launch cancelled".to_owned(),
                };
                let _ = tx.send(Err(message));
                return;
            }
            worker_shared.finish_output();
            *reason.lock().unwrap() = Some(end.clone());
            if !worker_shared.closing.load(Ordering::Acquire) {
                let message = match end {
                    ExitReason::Exited(Some(code)) => format!("{program} exited with code {code}"),
                    ExitReason::Exited(None) => format!("{program} exited"),
                    ExitReason::StartupFailed(error) | ExitReason::IoError(error) => {
                        format!("Terminal error: {error}")
                    }
                    ExitReason::Closed => return,
                };
                (worker_shared.notify)(Event::Exit(message));
            }
        })
        .map_err(|e| e.to_string())?;
    if wait_ready {
        handshake
            .recv()
            .map_err(|_| "Terminal startup interrupted".to_owned())??;
    }
    Ok(Terminal {
        title,
        shared,
        input,
        commands,
        finished: Some(life),
    })
}
#[cfg(not(any(feature = "pty-portable", feature = "pty-alacritty")))]
pub(crate) fn launch(
    _: LaunchSpec,
    driver: Driver,
    _: SpawnOptions,
    _: impl Fn(Event) + Send + Sync + 'static,
    _: bool,
    _: Option<foreground::Start>,
    _: impl FnOnce(&mut Display),
) -> Result<Terminal, String> {
    // A driverless builder fails before calling this function. Driver is empty.
    match driver {}
}
