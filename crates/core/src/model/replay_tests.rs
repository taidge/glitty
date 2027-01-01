use super::*;
#[cfg(any(feature = "pty-alacritty", feature = "pty-portable"))]
use crate::SpawnOptions;
use crate::mouse_tests::Harness;
use alacritty_terminal::index::Column;
#[cfg(any(feature = "pty-alacritty", feature = "pty-portable"))]
use std::time::{Duration, Instant};

fn contents(term: &Terminal) -> String {
    let mut buffer = term.source().capture();
    let frame = buffer.frame(buffer.base());
    buffer.text((buffer.base(), 0), (buffer.bottom(), frame.cols))
}

fn restore(h: &Harness, text: &str) {
    h.term.shared.source.0.lock().unwrap().restore_replay(text);
}

#[test]
fn snapshot_limits_count_physical_rows_and_keep_latest_complete_rows() {
    let h = Harness::new(1);
    for i in 0..10 {
        h.feed(format!("line{i}\r\n").as_bytes());
    }
    let latest = h.term.snapshot_replay(0, 1024);
    assert_eq!((latest.0, latest.1), (6, 80));
    assert_eq!(latest.2, "line5\r\nline6\r\nline7\r\nline8\r\nline9");
    h.term.shared.source.0.lock().unwrap().move_view(3);
    assert_eq!(h.term.snapshot_replay(0, 1024), latest);
    assert!(h.term.snapshot_replay(2, 1024).2.starts_with("line3\r\n"));
    assert_eq!(h.term.snapshot_replay(usize::MAX, 12).2, "line8\r\nline9");
    assert_eq!(h.term.snapshot_replay(usize::MAX, 5).2, "line9");
    assert_eq!(h.term.snapshot_replay(usize::MAX, 3).2, "ne9");
    assert!(h.term.snapshot_replay(usize::MAX, 0).2.is_empty());
    assert_eq!(h.term.mouse_state().offset, 3);
}

#[test]
fn tiny_budgets_keep_whole_clusters_and_never_expose_partial_sgr_bytes() {
    let h = Harness::new(1);
    h.feed("prefix界e\u{301}".as_bytes());
    assert_eq!(h.term.snapshot_replay(0, 6).2, "界e\u{301}");
    assert_eq!(h.term.snapshot_replay(0, 4).2, "e\u{301}");
    assert_eq!(h.term.snapshot_replay(0, 2).2, "");
    h.feed(b"\x1b[31mR");
    assert_eq!(h.term.snapshot_replay(0, 4).2, "");
}

#[test]
fn soft_wrap_wide_spacer_and_combining_marks_survive_conpty_initial_repaint() {
    let src = Harness::new(1);
    let logical = format!("{}界e\u{301}", "x".repeat(79));
    let content = format!("{logical}\r\n\r\nlast");
    src.feed(content.as_bytes());
    let (_, _, replay) = src.term.snapshot_replay(10, 4096);
    assert_eq!(replay, content);
    let h = Harness::new(1);
    restore(&h, &replay);
    h.feed(b"\x1b[2J\x1b[HNew prompt> ");
    let text = contents(&h.term);
    assert!(text.contains(&logical));
    assert!(text.contains("last\nHistory restored\nNew prompt>"));
    assert_eq!(h.term.mouse_state().offset, 0);
    h.expect(&[]);
}

#[test]
fn safe_styles_round_trip_and_hidden_text_is_not_saved() {
    let src = Harness::new(1);
    src.feed(
        concat!(
            "\x1b[1;2;3;4:3;7;9;31m\x1b[48;5;120m\x1b[58;2;1;2;3mA",
            "\x1b[0;38;2;9;8;7mB\x1b[0mC\x1b[8mSECRET\x1b[0mend"
        )
        .as_bytes(),
    );
    let (_, _, replay) = src.term.snapshot_replay(2, 4096);
    assert!(!replay.contains("SECRET"));
    let h = Harness::new(1);
    restore(&h, &replay);
    h.feed(b"clean");
    let src = src.term.shared.source.0.lock().unwrap();
    let dest = h.term.shared.source.0.lock().unwrap();
    let original = &src.term.grid()[Line(0)];
    let old = &dest.term.grid()[Line(-2)];
    for col in 0..3 {
        assert_eq!(old[Column(col)], original[Column(col)]);
    }
    assert_eq!(old[Column(9)].c, 'e');
    let clean = &dest.term.grid()[Line(0)][Column(0)];
    assert_eq!(clean.c, 'c');
    assert!(Style::read(clean) == Style::read(&Cell::default()));
}

#[test]
fn hostile_storage_cannot_signal_the_shell_or_change_terminal_modes() {
    let h = Harness::new(16);
    h.term.enable_notifications(true);
    let prior = h.term.mouse_state().mode;
    restore(
        &h,
        concat!(
            "safe\x07\x1b[6n\x1b[5n\x1b[?1049h\x1b[?1002h\x1b[?2004h",
            "\x1b]2;evil title\x07\x1b]52;c;?\x07\x1b]10;?\x07",
            "\x1b]99;i=d;malicious\x07\x1b]633;A\x07\x1b]633;B\x07",
            "\x1b[2J\x1b[3J\x1b[9999b\x1b[H\x1b[1mOK\x1b[0m\x1b["
        ),
    );
    h.feed(b"plain");
    assert_eq!(h.term.mouse_state().mode, prior);
    assert!(h.term.take_bell().is_none());
    assert!(h.term.take_notifications().unwrap().is_empty());
    let text = contents(&h.term);
    assert!(text.contains("safeOK\nHistory restored\nplain"));
    assert!(!text.contains("evil") && !text.contains("malicious"));
    let d = h.term.shared.source.0.lock().unwrap();
    assert!(d.title.is_none() && d.marks.is_empty());
    h.expect(&[]);
}

#[test]
fn empty_or_oversized_storage_is_ignored_and_replay_obeys_retention() {
    let h = Harness::new(1);
    restore(&h, "");
    restore(&h, &"x".repeat(MAX_BYTES + 1));
    assert_eq!(h.term.mouse_state().offset, 0);
    assert_eq!(h.term.snapshot_replay(10, 2048).2, "");
    let mut display = h.term.shared.source.0.lock().unwrap();
    display.set_scrollback(0);
    display.restore_replay("zero");
    assert_eq!(display.term.history_size(), 0);
    display.set_scrollback(3);
    display.restore_replay("one\ntwo\nthree\nfour");
    assert_eq!(display.term.history_size(), 3);
    drop(display);
    let text = contents(&h.term);
    assert!(text.contains("three\nfour\nHistory restored"));
    assert!(!text.contains("two"));
}

#[test]
#[cfg(any(feature = "pty-portable", feature = "pty-alacritty"))]
#[ignore = "starts PowerShell on ConPTY or /bin/sh on a Unix PTY"]
fn restored_output_survives_real_pty_start_without_feeding_stdin() {
    let root = tempfile::tempdir().unwrap();
    #[cfg(windows)]
    let (path, args) = (
        crate::shell(),
        vec![
            "-NoLogo".into(),
            "-NoProfile".into(),
            "-Command".into(),
            "[Console]::WriteLine('PTY_READY'); $s=[Console]::ReadLine(); [Console]::WriteLine('FIRST='+$s)".into(),
        ],
    );
    #[cfg(unix)]
    let (path, args) = (
        std::path::PathBuf::from("/bin/sh"),
        vec![
            "-c".into(),
            "echo PTY_READY; read -r line; echo FIRST=$line".into(),
        ],
    );
    let rules = crate::auto_replies::Rules::from_setting(Some(&serde_json::json!({
        "ARCHIVED": "unexpected\r"
    })))
    .unwrap();
    let terminal = Terminal::spawn_with_options(
        root.path(),
        8,
        80,
        |_| {},
        SpawnOptions {
            profile: Some(crate::profiles::Profile {
                name: "Replay fixture".into(),
                path,
                args,
                env: crate::fixture_env(),
                icon: None,
                color: None,
                override_name: false,
                configured: false,
            }),
            replay: Some("ARCHIVED\r\n\x1b[6n".into()),
            auto_replies: rules,
            shell_integration: false,
            fixture: true,
            ..Default::default()
        },
    )
    .unwrap();
    let deadline = Instant::now() + Duration::from_secs(25);
    for marker in ["PTY_READY", "FIRST=manual"] {
        while !contents(&terminal).contains(marker) {
            crate::check_fixture(&terminal);
            assert!(Instant::now() < deadline, "missing {marker}");
            std::thread::sleep(Duration::from_millis(20));
        }
        if marker == "PTY_READY" {
            terminal.write(b"manual\r").unwrap();
        }
    }
    let text = contents(&terminal);
    assert!(text.contains("ARCHIVED") && text.contains(HISTORY_LABEL));
    assert!(!text.contains("unexpected"));
    let _ = terminal.close().recv_timeout(Duration::from_secs(5));
}
