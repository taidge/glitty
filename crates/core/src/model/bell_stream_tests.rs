use super::*;
use crate::mouse_tests::Harness;

#[test]
fn osc_terminators_never_ring_even_when_filtered_or_split() {
    let wire = concat!(
        "\x1b]2;Workspace 界\x07\x1b]0;New Title\x1b\\",
        "\x1b]633;A\x07> \x1b]633;B\x07",
        "\x1b]99;i=task;Done\x07\x1b]99;p=body;Text\x1b\\",
        "\x1b]52;c;?\x07\x1b]10;#aabbcc\x07"
    )
    .as_bytes();
    for enabled in [false, true] {
        for chunk in [1, 2, 7, wire.len()] {
            let h = Harness::new(3);
            h.term.enable_notifications(enabled);
            for part in wire.chunks(chunk) {
                h.feed(part);
                assert!(h.term.take_bell().is_none());
            }
            assert_eq!(
                h.term.take_notifications().unwrap().len(),
                if enabled { 2 } else { 0 }
            );
            h.feed(b"\x1b]99;i=a;next");
            h.feed(b"\x07\x07");
            assert!(h.term.take_bell().is_some());
            assert!(h.term.take_bell().is_none());
        }
    }
}

#[test]
fn bell_is_independent_of_the_grid_and_survives_synchronized_output() {
    let h = Harness::new(1);
    let other = Harness::new(1);
    h.feed(b"\x1b[?1049h\x1b]2;alt\x07");
    assert!(h.term.take_bell().is_none());
    let start = Instant::now();
    h.feed(b"\x07");
    let end = Instant::now();
    h.feed(b"\x1b[?1049l\x1b[3J");
    let bell = h.term.take_bell().unwrap();
    assert!((start..=end).contains(&bell));
    assert_eq!(other.term.take_bell(), None);

    h.feed(b"\x1b[?2026hbuffered\x07");
    assert!(h.term.take_bell().is_none());
    let flush_start = Instant::now();
    h.term.shared.source.0.lock().unwrap().flush_sync();
    assert!(h.term.take_bell().unwrap() >= flush_start);
    h.expect(&[]);
}

fn observing() -> (Harness, Receiver<Event>) {
    let mut h = Harness::new(1);
    let (tx, rx) = mpsc::channel();
    Arc::get_mut(&mut h.term.shared).unwrap().notify = Box::new(move |event| {
        tx.send(event).unwrap();
    });
    (h, rx)
}

fn publish(h: &Harness) {
    let shared = &h.term.shared;
    let display = shared.source.0.lock().unwrap();
    shared.publish(&display);
}

#[test]
fn hidden_session_coalesces_to_latest_bell_without_acknowledging_its_frame() {
    let (h, events) = observing();
    publish(&h);
    assert!(matches!(events.try_recv(), Ok(Event::Changed)));
    h.feed(b"pending frame");
    publish(&h);
    assert!(events.try_recv().is_err());

    h.feed(b"\x07");
    publish(&h);
    assert!(matches!(events.try_recv(), Ok(Event::Changed)));
    let before = Instant::now();
    h.feed(&[7; 16 * 1024]);
    let after = Instant::now();
    publish(&h);
    publish(&h);
    assert!(events.try_recv().is_err());
    assert!((before..=after).contains(&h.term.take_bell().unwrap()));
    assert!(h.term.take_bell().is_none());
    assert!(h.term.shared.pending.load(Ordering::Acquire));

    h.feed(b"ordinary bytes");
    publish(&h);
    assert!(events.try_recv().is_err());
    h.feed(b"\x07");
    publish(&h);
    assert!(matches!(events.try_recv(), Ok(Event::Changed)));
    drop(h.term.frame());
    assert!(h.term.take_bell().is_some());
    assert!(!h.term.shared.pending.load(Ordering::Acquire));
}

#[test]
fn other_notifications_and_bell_can_share_one_wakeup() {
    let (h, events) = observing();
    h.term.enable_notifications(true);
    h.feed(b"\x1b]0;Title\x07\x1b]99;i=task;message\x07\x07");
    publish(&h);
    publish(&h);
    assert!(matches!(events.try_recv(), Ok(Event::Changed)));
    assert_eq!(h.term.dynamic_title().as_deref(), Some("Title"));
    assert_eq!(h.term.take_notifications().unwrap(), ["i=task;message"]);
    publish(&h);
    assert!(events.try_recv().is_err());
    assert!(h.term.take_bell().is_some());
    publish(&h);
    assert!(events.try_recv().is_err());
}

#[test]
#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
#[ignore = "starts PowerShell on ConPTY or /bin/sh on a Unix PTY"]
fn real_pty_bell_reaches_a_hidden_session_without_a_frame_read() {
    let root = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let (path, args) = (
        shell(),
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-Command".into(),
            concat!(
                "[Console]::WriteLine('WAITING');",
                "1..2 | ForEach-Object { $null=[Console]::ReadLine(); [Console]::WriteLine([char]7) };",
                "$null=[Console]::ReadLine()"
            ).into(),
        ],
    );
    #[cfg(unix)]
    let (path, args) = (
        PathBuf::from("/bin/sh"),
        vec![
            "-c".into(),
            r"echo WAITING; for n in 1 2; do read -r line; printf '\007'; done; read -r hold"
                .into(),
        ],
    );
    let profile = profiles::Profile {
        name: "Bell fixture".into(),
        path,
        args,
        env: crate::fixture_env(),
        icon: None,
        color: None,
        override_name: false,
        configured: false,
    };
    let (tx, rx) = mpsc::channel();
    let term = Terminal::spawn_configured(
        root.path(),
        8,
        80,
        move |event| {
            let _ = tx.send(event);
        },
        Some(profile),
        true,
        false,
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(25);
    // Check readiness in place without consuming a pending repaint.
    while !term.shared.pending.load(Ordering::Acquire)
        || !term
            .shared
            .frame
            .lock()
            .unwrap()
            .lines
            .iter()
            .flatten()
            .any(|span| span.text.contains("WAITING"))
    {
        crate::check_fixture(&term);
        assert!(Instant::now() < deadline, "PTY did not reach input gate");
        thread::sleep(Duration::from_millis(10));
    }
    assert_eq!(term.take_bell(), None);
    for _ in 0..2 {
        while rx.try_recv().is_ok() {}
        let start = Instant::now();
        term.write(b"go\r").unwrap();
        loop {
            match rx.recv_timeout(deadline.saturating_duration_since(Instant::now())) {
                Ok(Event::Changed) => {
                    if let Some(at) = term.take_bell() {
                        assert!((start..=Instant::now()).contains(&at));
                        break;
                    }
                }
                Ok(Event::Exit(status)) => panic!("PTY exited early: {status}"),
                Ok(_) => {}
                Err(error) => panic!("missing BEL wakeup: {error}"),
            }
        }
        assert!(term.shared.pending.load(Ordering::Acquire));
        assert!(term.take_bell().is_none());
    }
    term.close().recv_timeout(Duration::from_secs(10)).unwrap();
}
