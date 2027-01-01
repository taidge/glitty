//! Same lifecycle and I/O guarantees, with and without a view.
#![cfg(any(feature = "pty-alacritty", feature = "pty-portable"))]
use glitty_core::{Driver, ExitReason, Geometry, Session, SessionBuilder, paste};
use std::{
    io,
    sync::mpsc,
    time::{Duration, Instant},
};

fn drivers() -> Vec<Driver> {
    vec![
        #[cfg(feature = "pty-alacritty")]
        Driver::Alacritty,
        #[cfg(feature = "pty-portable")]
        Driver::Portable,
    ]
}

fn command() -> SessionBuilder {
    #[cfg(windows)]
    {
        Session::builder("powershell.exe").args([
            "-NoLogo",
            "-NoProfile",
            "-Command",
            r#"
        if (!(Test-Path -LiteralPath .\proof)) {exit 91}
        Write-Host "READY-$env:GLITTY_TEST_VALUE"
        $line=[Console]::ReadLine()
        Write-Host "FINAL-$line"
        exit 17
    "#,
        ])
    }
    #[cfg(unix)]
    {
        Session::builder("/bin/sh").args([
            "-c",
            r#"
        test -f ./proof || exit 91
        echo "READY-$GLITTY_TEST_VALUE"
        read -r line
        echo "FINAL-$line"
        exit 17
    "#,
        ])
    }
}

fn text(s: &Session) -> String {
    s.snapshot_frame()
        .lines
        .iter()
        .flatten()
        .map(|x| x.text.as_str())
        .collect()
}

#[test]
fn lifecycle_and_view_transfer() {
    let temp = tempfile::Builder::new()
        .prefix("glitty 终端 ")
        .tempdir()
        .unwrap();
    std::fs::write(temp.path().join("proof"), b".").unwrap();
    for driver in drivers() {
        let (send, recv) = mpsc::channel();
        let mut s = command()
            .driver(driver)
            .cwd(temp.path())
            .env("GLITTY_TEST_VALUE", "ok")
            .on_wake(move || {
                let _ = send.send(());
            })
            .start()
            .unwrap();
        let mut started = false;
        let mut sent = false;
        let before = s.controller();
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            recv.recv_timeout(deadline.saturating_duration_since(Instant::now()))
                .unwrap_or_else(|_| panic!("{driver:?} timed out, got {:?}", text(&s)));
            let changes = s.drain_changes();
            if changes.started {
                assert!(!started);
                started = true;
            }
            if !sent && text(&s).contains("READY-ok") {
                for raw in ["first\rsecond", "first\r", "first\r\nsecond"] {
                    let reviewed = before.prepare_paste(raw, paste::Warning::Always).unwrap();
                    assert!(matches!(
                        reviewed.decision(),
                        paste::PasteCheck::Ask { count: 2, .. }
                    ));
                    let literal = before.prepare_paste(raw, paste::Warning::Never).unwrap();
                    assert_eq!(literal.decision(), &paste::PasteCheck::Paste(raw.into()));
                }
                let ticket = before
                    .prepare_paste("bad\ninput", paste::Warning::Always)
                    .unwrap();
                assert!(matches!(ticket.decision(), paste::PasteCheck::Ask { .. }));
                let active = s.rebind();
                assert!(before.write(b"stale").is_err());
                assert!(active.confirm_paste(ticket).is_err());
                active.resize(Geometry::new(93, 15, 9., 18.)).unwrap();
                active.write(b"accepted\r").unwrap();
                sent = true;
            }
            if let Some(end) = changes.end {
                assert!(started && sent, "{driver:?} {end:?}: {:?}", text(&s));
                assert!(
                    matches!(end, ExitReason::Exited(Some(17) | None)),
                    "{driver:?} {end:?}"
                );
                assert!(
                    text(&s).contains("FINAL-accepted"),
                    "{driver:?} {:?}",
                    text(&s)
                );
                assert_eq!(s.snapshot_frame().cols, 93);
                assert!(s.drain_changes().end.is_none());
                break;
            }
        }
        let last = s.controller();
        s.close().recv_timeout(Duration::from_secs(5)).unwrap();
        assert!(last.write(b"late").is_err());
    }
}

#[test]
fn failed_start_never_reports_ready() {
    let dir = tempfile::tempdir().unwrap();
    for driver in drivers() {
        let builder = || Session::builder(dir.path().join("missing-program")).driver(driver);
        assert!(builder().spawn().is_err(), "{driver:?}");
        let (tx, rx) = mpsc::channel();
        let mut s = builder()
            .on_wake(move || {
                let _ = tx.send(());
            })
            .start()
            .unwrap();
        rx.recv_timeout(Duration::from_secs(10)).unwrap();
        let changes = s.drain_changes();
        assert!(!changes.started);
        assert!(
            matches!(changes.end, Some(ExitReason::StartupFailed(_))),
            "{changes:?}"
        );
        s.close().recv_timeout(Duration::from_secs(5)).unwrap();
    }
}

#[test]
fn invalid_environment_is_rejected_before_start() {
    for driver in drivers() {
        assert_eq!(
            command()
                .driver(driver)
                .env("incorrect=name", "value")
                .start()
                .err()
                .unwrap()
                .kind(),
            io::ErrorKind::InvalidInput
        );
    }
    #[cfg(feature = "pty-alacritty")]
    assert_eq!(
        command()
            .driver(Driver::Alacritty)
            .env_remove("PATH")
            .spawn()
            .err()
            .unwrap()
            .kind(),
        io::ErrorKind::Unsupported
    );
}

#[test]
fn closing_a_live_child_does_not_require_polling() {
    let temp = tempfile::tempdir().unwrap();
    std::fs::write(temp.path().join("proof"), b"").unwrap();
    for driver in drivers() {
        let s = command().driver(driver).cwd(temp.path()).spawn().unwrap();
        let handle = s.controller();
        let done = s.close();
        assert!(handle.write(b"late").is_err());
        done.recv_timeout(Duration::from_secs(8)).unwrap();
    }
}
