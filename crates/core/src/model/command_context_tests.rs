use super::*;
use crate::{BufferSource, Control, Display, Shared};
use std::sync::{Arc, Mutex, mpsc};

fn transcript(command: &str, output: &str, code: i32) -> String {
    let output = output.replace('\n', "\r\n");
    format!(
        "\x1b]633;A\x07$ \x1b]633;B\x07{command}\r\n\x1b]633;C\x07{output}\x1b]633;D;{code}\x07"
    )
}

#[test]
fn live_view_and_frozen_snapshot_resolve_the_same_prompt_without_scrolling() {
    let (input, _rx) = mpsc::sync_channel(4);
    let (commands, _) = mpsc::channel();
    let mut d = Display::new(3, 13, 100, input.clone());
    d.process(transcript("echo x", "first\nhello\n", 0).as_bytes());
    let view = View::from(&d.frame());
    let frozen = d.capture();
    let term = Terminal {
        title: "test".into(),
        shared: Arc::new(Shared {
            source: BufferSource(Arc::new(Mutex::new(d))),
            frame: Default::default(),
            title: Default::default(),
            directory: Default::default(),
            notify: Box::new(|_| {}),
            pending: Default::default(),
            closing: Default::default(),
            exited: Default::default(),
            application_cursor: Default::default(),
        }),
        input,
        commands,
        finished: None,
    };
    let expected = frozen.command_context(0).unwrap();
    assert_eq!(expected.command, "echo x");
    assert_eq!(expected.tail, ["", "hello", "first"]);
    assert!(expected.success);
    assert_eq!(term.command_context(view, 0), Some(expected.clone()));
    assert_eq!(term.command_context(view, 1), None);
    let scrolled = {
        let mut d = term.shared.source.0.lock().unwrap();
        d.update(Control::Scroll(1));
        View::from(&d.frame())
    };
    assert_eq!(term.command_context(view, 0), None);
    assert_eq!(term.command_context(scrolled, 0), Some(expected.clone()));
    let alt = {
        let mut d = term.shared.source.0.lock().unwrap();
        d.process(b"\x1b[?1049h");
        assert!(d.capture().command_context(0).is_none());
        View::from(&d.frame())
    };
    assert_eq!(term.command_context(scrolled, 0), None);
    assert_eq!(term.command_context(alt, 0), None);
    assert_eq!(frozen.command_context(0), Some(expected));
}

#[test]
fn output_is_limited_to_visible_cells_between_marks_and_joins_soft_wraps() {
    let data = transcript("run", "界面abcdef\n\x1b[8msecret\x1b[28m\nlast", 2) + "prompt";
    let snapshot = Buffer::from_ansi(4, 7, 100, data.as_bytes(), 30, 1);
    let ctx = snapshot.command_context(30).unwrap();
    assert_eq!(ctx.command, "run");
    assert!(!ctx.success);
    assert_eq!(ctx.tail, ["last", "", "界面abcdef"]);
    assert_eq!(snapshot.command_context(31), None);

    let data = transcript("run", &format!("{}\nlast", "x".repeat(LINE_BYTES + 1)), 0);
    let snapshot = Buffer::from_ansi(4, 80, 200, data.as_bytes(), 10, 2);
    assert_eq!(snapshot.command_context(10).unwrap().tail, ["last"]);
}
