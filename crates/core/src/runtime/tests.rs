use super::*;
use crate::mouse_tests::Harness;

#[test]
fn terminal_is_shareable_and_snapshots_are_immutable() {
    fn shareable<T: Send + Sync>() {}
    shareable::<Terminal>();
    shareable::<crate::Controller>();
    let h = Harness::new(3);
    let shared = &h.term.shared;
    shared.process(b"\x1b]2;working\x07alpha", true);
    shared.publish(&shared.source.0.lock().unwrap());
    assert_eq!(h.term.dynamic_title().as_deref(), Some("working"));
    let first = h.term.snapshot_frame();
    assert!(Arc::ptr_eq(&first, &h.term.snapshot_frame()));
    assert_eq!(first.lines[0][0].text, "alpha");

    shared.process(b"beta", false);
    shared.exited.store(true, Ordering::Release);
    shared.finish_output();
    let last = h.term.snapshot_frame();
    assert!(!Arc::ptr_eq(&first, &last));
    assert_eq!(first.lines[0][0].text, "alpha");
    assert_eq!(last.lines[0][0].text, "alphabeta");
    assert!(last.cursor.is_none());
    assert!(!shared.process(b"late", false));
    assert_eq!(h.term.snapshot_frame().revision, last.revision);
}

#[test]
fn notification_acknowledgement_is_not_needed_for_input_or_replies() {
    let h = Harness::new(2);
    h.term.enqueue(b"typed".to_vec()).unwrap();
    h.term.shared.process(b"\x1b[2;8H\x1b[6n", true);
    assert!(
        h.term
            .enqueue(b"overflow".to_vec())
            .unwrap_err()
            .contains("full")
    );
    h.expect(&[b"typed", b"\x1b[2;8R"]);
    h.term.write(b"next").unwrap();
    h.expect(&[b"next"]);
}

#[test]
fn resize_updates_cells_immediately_and_coalesces_pending_driver_sizes() {
    let h = Harness::new(1);
    let initial = launch::pty_size(Geometry::new(80, 6, 8., 20.));
    let mut schedule = Schedule::new(initial);
    assert!(schedule.tick(&h.term.shared).is_none());
    let geometry = Geometry::new(600, 20, 9.3, 16.7);
    let size = launch::pty_size(geometry);
    h.term.resize_geometry(geometry);
    let snapshot = h.term.snapshot_frame();
    assert_eq!((snapshot.cols, snapshot.lines.len()), (600, 20));
    assert_eq!(h.term.mouse_state().cols, 600);
    assert_eq!(h.term.shared.source.0.lock().unwrap().cell_size, (9, 17));
    assert_eq!((size.pixel_width, size.pixel_height), (5400, 340));

    let before = Instant::now() - Duration::from_secs(1);
    let after = Instant::now() + Duration::from_secs(1);
    schedule.control(&h.term.shared, Control::Resize(size));
    assert!(schedule.take_resize(before).is_none());
    schedule.control(&h.term.shared, Control::Resize(initial));
    assert!(schedule.take_resize(after).is_none());
    schedule.control(&h.term.shared, Control::Resize(size));
    assert_eq!(schedule.take_resize(after), Some(size));
    assert!(schedule.take_resize(after).is_none());
}

#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
#[test]
fn startup_failure_has_no_running_edge_and_close_receipts_are_repeatable() {
    let temp = tempfile::tempdir().unwrap();
    let timeout = Duration::from_secs(5);
    for driver in [
        #[cfg(feature = "pty-alacritty")]
        Driver::Alacritty,
        #[cfg(feature = "pty-portable")]
        Driver::Portable,
    ] {
        for synchronous in [true, false] {
            let (events, rx) = mpsc::channel();
            let result = launch(
                LaunchSpec {
                    program: temp.path().join("not-a-command"),
                    cwd: temp.path().join("missing"),
                    args: Vec::new(),
                    env: Default::default(),
                    geometry: Geometry::new(35, 8, 8., 20.),
                },
                driver,
                SpawnOptions::default(),
                move |event| {
                    let _ = events.send(event);
                },
                synchronous,
                None,
                |_| {},
            );
            if synchronous {
                assert!(result.err().unwrap().contains("Folder unavailable"));
                assert!(matches!(
                    rx.recv_timeout(timeout),
                    Err(mpsc::RecvTimeoutError::Disconnected)
                ));
                continue;
            }
            let term = result.unwrap();
            assert!(
                matches!(rx.recv_timeout(timeout), Ok(Event::Exit(msg)) if msg.starts_with("Terminal error:"))
            );
            assert!(!term.started());
            assert!(term.exited());
            assert!(matches!(
                term.end_reason(),
                Some(ExitReason::StartupFailed(_))
            ));
            assert_eq!(term.snapshot_frame().lines.len(), 8);
            assert!(term.frame().cursor.is_none());
            term.request_close().recv_timeout(timeout).unwrap();
            term.request_close().recv_timeout(timeout).unwrap();
            assert!(matches!(
                rx.recv_timeout(timeout),
                Err(mpsc::RecvTimeoutError::Disconnected)
            ));
            term.close().recv_timeout(timeout).unwrap();
        }
    }
}
