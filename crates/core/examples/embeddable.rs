//! Embed a single terminal without a particular window backend.
//! Run with `cargo run -p glitty-core --example embeddable`.
//!
//! A GUI host mounts the same widget inside a sized parent, posts the wake
//! to its event loop and forwards keys only after checking app shortcuts.
//! Here an in-memory Glory host and a small echo child make the example
//! work without a display, a shell-specific prompt or a user's startup files.

use glitty_core::{Geometry, Session, TerminalView, view::project, visible_text};
use std::{
    error::Error,
    io::{self, Write},
    sync::mpsc,
    time::{Duration, Instant},
};

fn main() -> Result<(), Box<dyn Error>> {
    if std::env::args_os().nth(1).as_deref() == Some(std::ffi::OsStr::new("--echo-child")) {
        println!("Ready for input");
        io::stdout().flush()?;
        let mut line = String::new();
        io::stdin().read_line(&mut line)?;
        println!("Received: {}", line.trim_end());
        io::stdout().flush()?;
        return Ok(());
    }

    let geometry = Geometry::new(80, 20, 8., 20.);
    let (wake, events) = mpsc::sync_channel(1);
    let mut session = Session::builder(std::env::current_exe()?)
        .args(["--echo-child"])
        .geometry(geometry)
        .on_wake(move || {
            let _ = wake.try_send(());
        })
        .spawn()?;
    let host = glory::App::memory();
    let pane = TerminalView::new(session.controller());
    pane.set_geometry(geometry)?;
    host.mount(pane.widget(host.scope()))?;

    let deadline = Instant::now() + Duration::from_secs(15);
    let mut sent = false;
    loop {
        // Always take an initial snapshot. The PTY may have written before
        // the first mount. For later wakes the host can skip clean frames.
        let changes = session.drain_changes();
        let frame = session.snapshot_frame();
        pane.present(&frame);
        host.settle(16)?;
        let text = visible_text(&project(&frame, pane.geometry()));
        if text.contains("Received: Hello from Glory") {
            println!("{}", text.trim_end());
            break;
        }
        if changes.end.is_some() {
            return Err("the echo process exited without a reply".into());
        }
        if !sent && text.contains("Ready for input") {
            pane.focus(true)?;
            pane.commit("Hello from Glory")?;
            pane.key("Enter", Default::default(), 1)?;
            sent = true;
        }
        events.recv_timeout(deadline.saturating_duration_since(Instant::now()))?;
    }
    session.close().recv_timeout(Duration::from_secs(5))?;
    Ok(())
}
