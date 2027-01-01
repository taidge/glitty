use super::*;
use crate::{BufferSource, Display, Shared};
use std::sync::{Arc, Mutex, mpsc};

// A single-slot writer exposes attempts to split the paste from Enter.
fn session() -> (Terminal, mpsc::Receiver<crate::input::Input>) {
    let (input, rx) = mpsc::sync_channel(1);
    let (commands, _) = mpsc::channel();
    let display = Display::new(4, 20, 5, input.clone());
    let shared = Arc::new(Shared {
        source: BufferSource(Arc::new(Mutex::new(display))),
        frame: Default::default(),
        title: Default::default(),
        directory: Default::default(),
        notify: Box::new(|_| {}),
        pending: Default::default(),
        closing: Default::default(),
        exited: Default::default(),
        application_cursor: Default::default(),
    });
    (
        Terminal {
            title: "sh".into(),
            shared,
            input,
            commands,
            finished: None,
        },
        rx,
    )
}

#[test]
fn command_views_match_the_live_grid_not_just_the_last_published_frame() {
    use crate::{Control, links::View};
    let (term, _) = session();
    let initial = {
        let mut d = term.shared.source.0.lock().unwrap();
        d.process(b"\x1b]633;A\x07> \x1b]633;B\x07list\x1b]633;C\x07\r\n1\r\n2\r\n3\r\n\x1b]633;D;0\x07> ");
        term.shared.publish(&d);
        assert_eq!(d.capture().finished_command(0).unwrap().command, "list");
        View::from(&d.frame())
    };
    assert!(term.matches_command_view(initial));
    for stale in [
        View {
            rows: initial.rows + 1,
            ..initial
        },
        View {
            cols: initial.cols + 1,
            ..initial
        },
        View {
            base: initial.base + 1,
            ..initial
        },
        View {
            revision: initial.revision + 1,
            ..initial
        },
        View {
            alternate: true,
            ..initial
        },
    ] {
        assert!(!term.matches_command_view(stale));
    }
    let scrolled = {
        let mut d = term.shared.source.0.lock().unwrap();
        d.update(Control::Scroll(1));
        View::from(&d.frame())
    };
    assert!(!term.matches_command_view(initial));
    assert!(term.matches_command_view(scrolled));
    let alternate = {
        let mut d = term.shared.source.0.lock().unwrap();
        d.process(b"\x1b[?1049h");
        assert!(d.capture().finished_command(0).is_none());
        View::from(&d.frame())
    };
    assert!(alternate.alternate);
    assert!(!term.matches_command_view(alternate));
    assert!(!term.matches_command_view(scrolled));
    let mut d = term.shared.source.0.lock().unwrap();
    d.process(b"\x1b[?1049l");
    assert_eq!(d.capture().finished_command(0).unwrap().command, "list");
}

#[test]
fn retention_updates_publish_a_frame_without_synthesizing_output_or_writing_to_the_pty() {
    let (term, input) = session();
    {
        let mut grid = term.shared.source.0.lock().unwrap();
        grid.process(b"one\r\ntwo\r\nthree\r\nfour\r\nfive\r\nsix");
        term.shared.publish(&grid);
    }
    let original = term.frame();
    assert_eq!(original.top, 2);
    assert!(
        !term
            .shared
            .pending
            .load(std::sync::atomic::Ordering::Acquire)
    );
    assert!(!term.set_scrollback(crate::Scrollback::new(5)));
    assert_eq!(term.revision(), original.revision);
    assert!(term.set_scrollback(crate::Scrollback::new(1)));
    assert!(
        !term
            .shared
            .pending
            .load(std::sync::atomic::Ordering::Acquire)
    );
    let smaller = term.frame();
    assert_eq!((smaller.base, smaller.top), (1, 2));
    assert!(smaller.revision > original.revision);
    assert_eq!(smaller.lines, original.lines);
    assert!(input.try_recv().is_err());
    // A subsequent genuine change must still wake the workbench. A pending
    // update stays pending even if a second settings change races with it.
    {
        let mut grid = term.shared.source.0.lock().unwrap();
        grid.process(b"\r\nseven");
        term.shared.publish(&grid);
    }
    assert!(
        term.shared
            .pending
            .load(std::sync::atomic::Ordering::Acquire)
    );
    assert!(term.set_scrollback(crate::Scrollback::new(0)));
    assert!(
        term.shared
            .pending
            .load(std::sync::atomic::Ordering::Acquire)
    );
    assert_eq!(term.frame().base, 3);
}

#[test]
fn execution_observes_the_live_mode_and_places_enter_outside_the_paste() {
    let (term, rx) = session();
    term.submit_text("", true).unwrap();
    assert!(rx.try_recv().is_err());
    term.submit_text("x\ny\r\nz\r", true).unwrap();
    assert_eq!(rx.try_recv().unwrap().into_bytes().unwrap(), b"x\ry\rz\r");
    term.shared.source.0.lock().unwrap().process(b"\x1b[?2004h");
    term.submit_text("a\r\n\x1b[201~b\n", true).unwrap();
    assert_eq!(
        rx.try_recv().unwrap().into_bytes().unwrap(),
        "\x1b[200~a\r␛[201~b\r\x1b[201~\r".as_bytes()
    );
    term.submit_text("'/tmp/运行'", false).unwrap();
    assert_eq!(
        rx.try_recv().unwrap().into_bytes().unwrap(),
        "'/tmp/运行'\r".as_bytes()
    );
    term.shared.source.0.lock().unwrap().process(b"\x1b[?2004l");
    term.submit_text("a\nb", true).unwrap();
    assert_eq!(rx.try_recv().unwrap().into_bytes().unwrap(), b"a\rb\r");
    assert!(rx.try_recv().is_err());
}

#[test]
fn failed_execution_never_enqueues_a_partial_command() {
    let (term, rx) = session();
    term.submit_text("first", false).unwrap();
    assert!(term.submit_text("second", true).is_err());
    assert_eq!(rx.try_recv().unwrap().into_bytes().unwrap(), b"first\r");
    term.shared.closing.store(true, Ordering::Release);
    assert!(term.submit_text("late", false).is_err());
    term.shared.closing.store(false, Ordering::Release);
    term.shared.exited.store(true, Ordering::Release);
    assert!(term.submit_text("gone", true).is_err());
    assert!(rx.try_recv().is_err());
    term.shared.exited.store(false, Ordering::Release);
    drop(rx);
    assert!(term.submit_text("disconnected", true).is_err());
}
