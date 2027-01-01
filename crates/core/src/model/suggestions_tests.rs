use super::*;
use crate::{Geometry, SessionOptions, TerminalModel};
fn terminal() -> TerminalModel {
    TerminalModel::new(Geometry::new(80, 8, 8., 16.), SessionOptions::default())
}
#[test]
fn newest_distinct_match_wins_before_catalog() {
    let mut history = History::default();
    assert_eq!(history.suffix("gi"), Some("t"));
    assert_eq!(history.suffix("g"), None);
    assert_eq!(history.suffix("git"), None);
    assert!(history.remember("git status"));
    assert!(history.remember("git log"));
    assert_eq!(history.suffix("gi"), Some("t log"));
    assert_eq!(history.suffix("git s"), Some("tatus"));
    assert!(history.remember("git status"));
    assert_eq!(history.recent.len(), 2);
    assert_eq!(history.suffix("git "), Some("status"));
    history.clear();
    assert_eq!(history.suffix("git "), None);
    for i in 0..CAPACITY + 1 {
        history.remember(&format!("echo test-{i}"));
    }
    assert_eq!(history.recent.len(), CAPACITY);
    assert_eq!(history.suffix("echo test-0"), None);
}

#[test]
fn reject_secrets_controls_and_private_lines() {
    let mut history = History::default();
    for line in [
        "",
        " hidden",
        "one\ntwo",
        "\x1b[31m",
        "line\u{202e}",
        "TOKEN=example",
        "demo --password example",
        "demo -pexample",
        "demo --api-key example",
        "demo login",
        "demo secret",
        "one; two",
        "one | two",
        &"x".repeat(1025),
    ] {
        assert!(!history.remember(line), "{line:?}");
    }
    assert!(history.recent.is_empty());
}

#[test]
fn only_visible_prompts_can_teach_or_offer_a_suffix() {
    let mut model = terminal();
    let mut history = History::default();
    model.feed(b"echo unsolicited\r\n$ echo hello");
    assert!(model.remember_command(&mut history));
    model.feed(b"\r\nhello\r\n$ echo h");
    assert_eq!(model.command_suggestion(&history).as_deref(), Some("ello"));
    model.feed(b"\x1b[D");
    assert!(model.command_suggestion(&history).is_none());
    model.feed(b"\r\nPassword: echo hello");
    assert!(model.command_suggestion(&history).is_none());
    assert!(!model.remember_command(&mut history));
    model.feed(b"\r\n$ echo \x1b[8mhidden");
    assert!(!model.remember_command(&mut history));
    model.feed(b"\x1b[0m\r\n$ echo h\x1b[?1049h$ echo h");
    assert!(model.command_suggestion(&history).is_none());
    model.feed(b"\x1b[?1049l\x1b[?25l");
    assert!(model.command_suggestion(&history).is_none());
    assert_eq!(history.recent.len(), 1);
}

#[test]
fn common_unintegrated_prompts_and_shell_owned_prediction() {
    for start in [
        "PS C:\\foo bar> ",
        "C:\\foo>",
        "joe@server:~$ ",
        "[root@server ~]# ",
        "$ ",
        "~ % ",
    ] {
        let mut model = terminal();
        model.feed(format!("{start}gi").as_bytes());
        assert_eq!(
            model.command_suggestion(&History::default()).as_deref(),
            Some("t"),
            "{start}"
        );
        model.feed(b"\x1b[2mt\x1b[0m\x1b[D");
        assert!(model.command_suggestion(&History::default()).is_none());
    }
}

#[test]
fn marked_command_output_never_uses_prompt_heuristic() {
    let mut model = terminal();
    let mut history = History::default();
    let prompt = "\x1b]133;A\x07>> \x1b]133;B\x07";
    model.feed(format!("{prompt}echo 中文").as_bytes());
    assert!(model.remember_command(&mut history));
    model.feed(b"\x1b]133;C\x07\r\n$ echo ");
    assert!(model.command_suggestion(&history).is_none());
    model.feed(format!("\x1b]133;D;0\x07\r\n{prompt}echo 中").as_bytes());
    assert_eq!(model.command_suggestion(&history).as_deref(), Some("文"));
}

#[test]
fn scrollback_and_synchronized_redraw_are_ineligible() {
    let mut model = terminal();
    let mut history = History::default();
    model.feed(b"\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n\r\n$ gi");
    model.scroll(1);
    assert!(!model.remember_command(&mut history));
    assert!(model.command_suggestion(&history).is_none());
    model.scroll(-1);
    assert_eq!(model.command_suggestion(&history).as_deref(), Some("t"));
    model.feed(b"\x1b[?2026h");
    assert!(model.command_suggestion(&history).is_none());
}

#[cfg(feature = "glory-view")]
#[test]
fn hint_is_paint_only_and_accepts_once_without_enter() {
    use crate::{Session, client::Listener, mouse_tests::Harness};
    use std::sync::Arc;
    let mut h = Harness::new(3);
    h.feed(b"$ gi");
    let terminal = std::mem::replace(&mut h.term, Harness::new(1).term);
    let mut s = Session::attach(
        Arc::new(terminal),
        Geometry::new(80, 6, 8., 16.),
        SessionOptions::default(),
        Listener::new(|| {}),
    );
    let history = History::default();
    let (runs, shown) = s.suggested_frame(&history).unwrap();
    assert_eq!(
        runs.iter()
            .filter(|r| r.grid_hint_caret().is_some())
            .count(),
        1
    );
    assert!(
        runs.iter()
            .all(|r| r.grid_colors().is_some() || r.grid_hint_caret().is_some())
    );
    assert!(Arc::ptr_eq(&runs, &s.suggested_frame(&history).unwrap().0));
    s.set_palette(&crate::LIGHT);
    let (light, _) = s.suggested_frame(&history).unwrap();
    assert!(!Arc::ptr_eq(&runs, &light));
    assert!(crate::visible_text(&runs).contains("$ git"));
    assert!(!crate::visible_text(&s.frame()).contains("$ git"));
    assert!(s.accept_suggestion(&history, &shown));
    assert!(!s.accept_suggestion(&history, &shown));
    h.expect(&[b"t"]);
}

#[test]
fn private_space_survives_prompt_detection() {
    for prefix in [
        r"C:\work>",
        r"PS C:\work> ",
        "PS /tmp> ",
        "$ ",
        "\x1b]133;A\x07>> \x1b]133;B\x07",
    ] {
        for (space, remember) in [("", true), (" ", false)] {
            let mut model = terminal();
            model.feed(format!("{prefix}{space}echo demo").as_bytes());
            assert_eq!(
                model.remember_command(&mut History::default()),
                remember,
                "{prefix:?} {space:?}"
            );
        }
    }
}

#[test]
fn full_queue_reports_rejections_without_recording_or_reordering() {
    use crate::{Session, client::Listener, mouse_tests::Harness};
    let mut h = Harness::new(1);
    h.feed(b"$ echo demo");
    let terminal = std::mem::replace(&mut h.term, Harness::new(1).term);
    let session = Session::attach(
        terminal.into(),
        Geometry::new(80, 6, 8., 16.),
        SessionOptions::default(),
        Listener::new(|| {}),
    );
    let mut history = History::default();
    session.try_input("first".into()).unwrap();
    assert!(session.try_input("text".into()).is_err());
    assert!(session.try_key("Enter", false, false, false).is_err());
    assert!(session.try_paste("text").is_err());
    assert!(session.try_submit_command(&mut history).is_err());
    assert!(history.recent.is_empty());
    h.expect(&[b"first"]);
    session.try_submit_command(&mut history).unwrap();
    h.expect(&[b"\r"]);
    assert_eq!(history.suffix("echo "), Some("demo"));
}
