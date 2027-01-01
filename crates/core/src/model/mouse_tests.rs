//! Feed the same Alacritty parser as the PTY reader and inspect what the PTY
//! writer receives. Deliberately leave the rendered frame one repaint behind.
use super::*;
use mouse::{Action, Button, Event as MouseEvent, Modifiers, State};

pub(super) struct Harness {
    pub(super) term: Terminal,
    pub(crate) writes: Receiver<crate::input::Input>,
    controls: Receiver<Control>,
}

impl Harness {
    pub(super) fn new(capacity: usize) -> Self {
        let (input, writes) = mpsc::sync_channel(capacity);
        let (commands, controls) = mpsc::channel();
        let display = Display::new(6, 80, 30, input.clone());
        let shared = Arc::new(Shared {
            source: BufferSource(Arc::new(Mutex::new(display))),
            frame: Default::default(),
            title: Default::default(),
            directory: Default::default(),
            notify: Box::new(|_| {}),
            pending: AtomicBool::new(false),
            closing: AtomicBool::new(false),
            exited: AtomicBool::new(false),
            application_cursor: AtomicBool::new(false),
        });
        Self {
            term: Terminal {
                title: "test".into(),
                input,
                commands,
                shared,
                finished: None,
            },
            writes,
            controls,
        }
    }

    pub(super) fn feed(&self, bytes: &[u8]) -> State {
        self.term.shared.source.0.lock().unwrap().process(bytes);
        self.term.mouse_state()
    }

    fn apply_control(&self) -> State {
        let control = self.controls.try_recv().unwrap();
        self.term.shared.source.0.lock().unwrap().update(control);
        self.term.mouse_state()
    }

    pub(super) fn expect(&self, messages: &[&[u8]]) {
        for expected in messages {
            assert_eq!(
                self.writes
                    .try_recv()
                    .unwrap()
                    .into_bytes()
                    .unwrap()
                    .as_slice(),
                *expected
            );
        }
        assert!(matches!(
            self.writes.try_recv(),
            Err(mpsc::TryRecvError::Empty)
        ));
    }
}

#[test]
fn recent_command_is_bound_to_an_empty_live_prompt_and_an_atomic_write() {
    let h = Harness::new(3);
    let t = &h.term;
    assert!(t.send_recent(0, "cmd", true).is_err());
    h.feed(b"\x1b]633;A\x07> \x1b]633;B\x07");
    let first = t.prompt_generation();
    for text in ["\x1b[201~", "echo\r", "a\nb", "a\u{202e}b", " "] {
        assert!(t.send_recent(first, text, false).is_err());
    }
    h.feed(b"other\x1b[5D");
    assert!(t.send_recent(first, "cmd", true).is_err());
    h.feed(b"\r\n\x1b]633;A\x07> \x1b]633;B\x07\x1b[?2004h");
    let next = t.prompt_generation();
    assert!(t.send_recent(first, "cmd", true).is_err());
    t.send_recent(next, "echo a", true).unwrap();
    h.feed(b"\x1b[?1049h");
    assert!(t.send_recent(next, "echo b", false).is_err());
    h.expect(&[b"\x1b[200~echo a\x1b[201~\r"]);
}

#[test]
fn multiline_review_sends_only_the_displayed_text_in_one_write() {
    let h = Harness::new(3);
    let t = &h.term;
    let command = "echo 一\n  echo two";
    h.feed(b"\x1b[?2004h");
    for run in [true, false] {
        assert!(t.send_recent_multiline(0, command, run).is_err());
    }
    let fresh = b"\r\n\x1b]633;A\x07> \x1b]633;B\x07";
    h.feed(fresh);
    let first = t.prompt_generation();
    for unsafe_text in [
        "\n  ",
        "one",
        "a\nb\r",
        "a\n\x1b[201~",
        "a\n\u{061c}b",
        "a\nb\t",
        "a\n\u{9b}201~",
        "a\nb\u{2028}x",
        "a\n\u{2067}b",
        &format!("\n{}", "a".repeat(8192)),
    ] {
        for run in [true, false] {
            assert!(
                t.send_recent_multiline(first, unsafe_text, run).is_err(),
                "{unsafe_text:?}"
            );
        }
    }
    h.expect(&[]);
    t.send_recent_multiline(first, command, false).unwrap();
    h.expect(&["\x1b[200~echo 一\n  echo two\x1b[201~".as_bytes()]);
    h.feed(fresh);
    let next = t.prompt_generation();
    assert!(t.send_recent_multiline(first, command, true).is_err());
    t.send_recent_multiline(next, command, true).unwrap();
    h.expect(&["\x1b[200~echo 一\n  echo two\x1b[201~\r".as_bytes()]);
    h.feed(fresh);
    let plain = t.prompt_generation();
    h.feed(b"\x1b[?2004l");
    assert!(t.send_recent_multiline(plain, command, false).is_err());
    h.expect(&[]);
    t.send_recent_multiline(plain, command, true).unwrap();
    h.expect(&["echo 一\r  echo two\r".as_bytes()]);
}

#[test]
fn multiline_review_requires_a_live_empty_prompt() {
    for state in [
        b"draft".as_slice(),
        b"draft\x1b[5D",
        b"\x1b[?25l",
        b"\x1b[?1049h",
        b"\x1b]633;C\x07",
        b"\x1b]633;D;0\x07",
        b"\x1b[8m",
        b"\x1b[?2026h",
        b"\x1b[2mghost\x1b[0m\x1b[5D",
    ] {
        let h = Harness::new(2);
        h.feed(b"\x1b]633;A\x07> \x1b]633;B\x07\x1b[?2004h");
        let generation = h.term.prompt_generation();
        h.feed(state);
        for run in [true, false] {
            assert!(
                h.term
                    .send_recent_multiline(generation, "one\ntwo", run)
                    .is_err(),
                "{state:?}"
            );
        }
        h.expect(&[]);
    }
}

#[test]
fn paste_uses_live_parser_mode_and_enqueues_one_indivisible_write() {
    let h = Harness::new(3);
    let t = &h.term;
    assert!(!t.bracketed_paste());
    h.feed(b"\x1b[?2004h");
    assert!(t.bracketed_paste());
    t.paste("a\r\nb\n\x1b[201~z").unwrap();
    t.paste_checked("a\nb", true, Some(true)).unwrap();
    h.expect(&["\x1b[200~a\rb\r␛[201~z\x1b[201~".as_bytes(), b"a\rb"]);
    t.paste_checked("cancel", false, Some(true)).unwrap();
    h.feed(b"\x1b[?2004l");
    assert!(h.writes.try_recv().unwrap().into_bytes().is_none());
    assert!(t.paste_checked("a\nb", false, Some(true)).is_err());
    for _ in 0..3 {
        t.paste("plain\n").unwrap();
    }
    assert!(t.paste("full").is_err());
    h.expect(&[b"plain\r".as_slice(); 3]);
    t.shared.exited.store(true, Ordering::Release);
    assert!(t.paste("late").is_err());
    h.expect(&[]);
}

fn event(button: Button, action: Action) -> MouseEvent {
    MouseEvent {
        button,
        action,
        column: 7,
        row: 3,
        modifiers: Modifiers::default(),
    }
}

#[test]
fn fragmented_protocol_changes_and_terminal_replies_share_the_writer_in_order() {
    let h = Harness::new(12);
    let t = &h.term;
    let down = event(Button::Left, Action::Down);
    let drag = event(Button::Left, Action::Move);
    let motion = event(Button::None, Action::Move);
    assert!(!t.mouse(h.feed(b"\x1b[?10"), down).unwrap());
    let click = h.feed(b"00h");
    assert!(click.mode.contains(TermMode::MOUSE_REPORT_CLICK));
    assert!(t.mouse(click, down).unwrap());
    assert!(!t.mouse(click, drag).unwrap());
    assert!(!t.mouse(click, motion).unwrap());
    let dragging = h.feed(b"\x1b[5n\x1b[?1002;1006h");
    assert!(
        dragging
            .mode
            .contains(TermMode::MOUSE_DRAG | TermMode::SGR_MOUSE)
    );
    assert!(!t.mouse(click, down).unwrap());
    assert!(t.mouse(dragging, drag).unwrap());
    assert!(!t.mouse(dragging, motion).unwrap());
    let moving = h.feed(b"\x1b[?1003h");
    assert!(t.mouse(moving, motion).unwrap());
    assert!(t.mouse(moving, event(Button::Right, Action::Up)).unwrap());
    assert!(!h.feed(b"\x1b[?1003l").reporting());
    assert!(!t.mouse(moving, motion).unwrap());
    h.expect(&[
        b"\x1b[M ($",
        b"\x1b[0n",
        b"\x1b[<32;8;4M",
        b"\x1b[<35;8;4M",
        b"\x1b[<2;8;4m",
    ]);
}

#[test]
fn changing_the_coordinate_protocol_does_not_reinterpret_a_queued_press() {
    let h = Harness::new(4);
    h.term.resize(6, 240);
    h.apply_control();
    let click = MouseEvent {
        column: 223,
        ..event(Button::Left, Action::Down)
    };
    let legacy = h.feed(b"\x1b[?1000h");
    assert!(!h.term.mouse(legacy, click).unwrap());
    let utf8 = h.feed(b"\x1b[?1005h");
    assert!(h.term.mouse(utf8, click).unwrap());
    let sgr = h.feed(b"\x1b[?1006h");
    assert!(!h.term.mouse(utf8, click).unwrap());
    assert!(h.term.mouse(sgr, click).unwrap());
    h.expect(&[b"\x1b[M \xc4\x80$", b"\x1b[<0;224;4M"]);
}

#[test]
fn output_keeps_a_drag_but_reopening_the_same_protocol_invalidates_old_events() {
    let h = Harness::new(8);
    let down = event(Button::Left, Action::Down);
    let report = h.feed(b"\x1b[?1002;1006h");
    assert!(h.term.mouse(report, down).unwrap());
    let painted = h.feed(b"\x1b[?25l\x1b[3;7H\x1b[32mprogress\x1b[0m\x1b[?25h");
    assert_eq!(painted, report);
    assert!(
        h.term
            .mouse(report, event(Button::Left, Action::Move))
            .unwrap()
    );
    // The disabled state can be entirely between UI paints, even entirely
    // within one read. A release there must not reach the replacement client.
    let reopened = h.feed(b"\x1b[?1002l\x1b[?1002h");
    assert_eq!(report.mode, reopened.mode);
    let up = event(Button::Left, Action::Up);
    assert!(!h.term.mouse(report, up).unwrap());
    assert!(!h.term.wheel(report, 7, 3, 1, Default::default()).unwrap());
    assert!(h.term.mouse(reopened, down).unwrap());
    h.feed(b"\x1b[?1006l\x1b[?10");
    let again = h.feed(b"06h");
    assert_eq!(again.mode, reopened.mode);
    assert!(!h.term.mouse(reopened, up).unwrap());
    assert!(h.term.mouse(again, down).unwrap());
    // A synchronized paint can buffer both mode transitions until its end.
    let synced = h.feed(b"\x1b[?2026h\x1b[?1002l\x1b[?1002h\x1b[?2026l");
    assert_eq!(synced.mode, again.mode);
    assert!(!h.term.mouse(again, up).unwrap());
    h.expect(&[
        b"\x1b[<0;8;4M",
        b"\x1b[<32;8;4M",
        b"\x1b[<0;8;4M",
        b"\x1b[<0;8;4M",
    ]);
}

#[test]
fn identical_split_sessions_never_accept_each_others_capture_or_share_backpressure() {
    let left = Harness::new(1);
    let right = Harness::new(1);
    let a = left.feed(b"\x1b[?1000;1006h");
    let b = right.feed(b"\x1b[?1000;1006h");
    assert_eq!((a.mode, a.cols, a.rows), (b.mode, b.cols, b.rows));
    let click = event(Button::Middle, Action::Down);
    assert!(!right.term.mouse(a, click).unwrap());
    assert!(!left.term.wheel(b, 7, 3, 1, Default::default()).unwrap());
    assert!(left.term.mouse(a, click).unwrap());
    assert!(left.term.wheel(a, 7, 3, 2, Default::default()).is_err());
    assert!(right.term.wheel(b, 7, 3, -2, Default::default()).unwrap());
    left.expect(&[b"\x1b[<1;8;4M"]);
    right.expect(&[b"\x1b[<65;8;4M\x1b[<65;8;4M"]);
    left.term.shared.exited.store(true, Ordering::Release);
    assert!(!left.term.mouse(a, click).unwrap());
    assert!(!left.term.wheel(a, 7, 3, 1, Default::default()).unwrap());
    left.expect(&[]);
    assert!(right.term.mouse(b, click).unwrap());
    right.expect(&[b"\x1b[<1;8;4M"]);
}

#[test]
fn scrollback_and_resize_round_trips_do_not_revive_a_drag() {
    let h = Harness::new(8);
    let t = &h.term;
    let live = h.feed(b"0\r\n1\r\n2\r\n3\r\n4\r\n5\r\n6\r\n7\r\n8\x1b[?1002;1006h");
    let drag = event(Button::Left, Action::Move);
    // Simulate a painted frame. Scrolls change the grid synchronously,
    // but the worker should only receive one wakeup for both changes.
    t.shared.source.0.lock().unwrap().dirty = false;
    t.scroll(2);
    let back = t.mouse_state();
    assert_eq!(back.offset, 2);
    assert!(!t.mouse(live, drag).unwrap());
    assert!(!t.mouse(back, drag).unwrap());
    assert!(!t.wheel(back, 7, 3, 1, Default::default()).unwrap());
    assert!(matches!(h.controls.try_recv(), Ok(Control::Paint)));
    t.scroll(-2);
    let bottom = t.mouse_state();
    assert!(matches!(
        h.controls.try_recv(),
        Err(mpsc::TryRecvError::Empty)
    ));
    assert_eq!(bottom.offset, 0);
    assert!(!t.mouse(live, drag).unwrap());
    assert!(t.mouse(bottom, drag).unwrap());
    t.resize(6, 120);
    let wide = h.apply_control();
    assert_eq!((wide.rows, wide.cols), (6, 120));
    assert!(!t.mouse(bottom, drag).unwrap());
    assert!(
        t.mouse(
            wide,
            MouseEvent {
                column: 119,
                ..drag
            }
        )
        .unwrap()
    );
    assert!(
        !t.mouse(
            wide,
            MouseEvent {
                column: 120,
                ..drag
            }
        )
        .unwrap()
    );
    t.resize(6, 80);
    let restored = h.apply_control();
    assert_eq!((restored.rows, restored.cols), (6, 80));
    assert!(!t.mouse(bottom, drag).unwrap());
    assert!(t.mouse(restored, drag).unwrap());
    h.expect(&[b"\x1b[<32;8;4M", b"\x1b[<32;120;4M", b"\x1b[<32;8;4M"]);
}

#[test]
fn alternate_screen_wheel_tracks_live_cursor_mode_and_prefers_mouse_reports() {
    let h = Harness::new(8);
    let wheel = |state, lines| {
        h.term
            .wheel(state, 7, 3, lines, Modifiers::default())
            .unwrap()
    };
    let primary = h.feed(b"\x1b[?1007h");
    assert!(!wheel(primary, 1));
    let alternate = h.feed(b"\x1b[?1049h\x1b[?1007l");
    assert!(alternate.mode.contains(TermMode::ALT_SCREEN));
    assert!(!wheel(alternate, 1));
    let arrows = h.feed(b"\x1b[?1007h");
    assert!(wheel(arrows, 2));
    let application = h.feed(b"\x1b[?1h");
    assert!(!wheel(arrows, 1));
    assert!(wheel(application, -1));
    let reporting = h.feed(b"\x1b[?1000;1006h");
    assert!(
        h.term
            .wheel(
                reporting,
                7,
                3,
                1,
                Modifiers {
                    control: true,
                    ..Default::default()
                }
            )
            .unwrap()
    );
    let resumed = h.feed(b"\x1b[?1000l");
    assert!(wheel(resumed, 1));
    let ordinary = h.feed(b"\x1b[?1l");
    assert!(wheel(ordinary, -1));
    let main = h.feed(b"\x1b[?1049l");
    assert!(!main.mode.contains(TermMode::ALT_SCREEN));
    assert!(!wheel(ordinary, 1));
    assert!(!wheel(main, 1));
    h.expect(&[
        b"\x1b[A\x1b[A",
        b"\x1bOB",
        b"\x1b[<80;8;4M",
        b"\x1bOA",
        b"\x1b[B",
    ]);
}

// ConPTY may consume DECSET sequences itself. Use a Unix PTY for a
// deterministic end-to-end check of bytes received by a raw-mode program.
#[cfg(all(unix, any(feature = "pty-portable", feature = "pty-alacritty")))]
#[test]
#[ignore = "starts /bin/sh with a private PTY, stty and dd"]
fn unix_raw_tty_program_receives_the_complete_sgr_click() {
    let tmp = tempfile::tempdir().unwrap();
    let root = tmp.path();
    std::fs::write(
        root.join("capture.sh"),
        b"set -e\nstty raw -echo min 0 time 80\nprintf '\\033[?1000;1006h'\ndd of=reply.bin bs=1 count=9 2>/dev/null\nprintf '\\033[?1000;1006l'\n",
    ).unwrap();
    {
        #[cfg(feature = "pty-portable")]
        let driver = Driver::Portable;
        #[cfg(not(feature = "pty-portable"))]
        let driver = Driver::Alacritty;
        let spec = LaunchSpec {
            cwd: root.to_owned(),
            program: "/bin/sh".into(),
            args: Vec::new(),
            env: Default::default(),
            geometry: Geometry::new(80, 6, 8., 20.),
        };
        let term = runtime::launch(
            spec,
            driver,
            SpawnOptions {
                fixture: true,
                ..Default::default()
            },
            |_| {},
            true,
            None,
            |_| {},
        )
        .unwrap();
        let deadline = Instant::now() + Duration::from_secs(20);
        let wait = |condition: &dyn Fn() -> bool| {
            while !condition() {
                assert!(Instant::now() < deadline, "PTY timeout: {:?}", term.frame());
                thread::sleep(Duration::from_millis(10));
            }
        };
        assert!(term.started());
        term.write(b"exec /bin/sh ./capture.sh\r").unwrap();
        wait(&|| term.mouse_state().reporting() || term.exited());
        let state = term.mouse_state();
        assert!(
            state
                .mode
                .contains(TermMode::MOUSE_REPORT_CLICK | TermMode::SGR_MOUSE)
        );
        assert!(
            term.mouse(state, event(Button::Left, Action::Down))
                .unwrap()
        );
        wait(&|| term.exited());
        assert_eq!(term.end_reason(), Some(ExitReason::Exited(Some(0))));
        assert!(!term.mouse_state().reporting());
    }
    assert_eq!(
        std::fs::read(root.join("reply.bin")).unwrap(),
        b"\x1b[<0;8;4M"
    );
}
