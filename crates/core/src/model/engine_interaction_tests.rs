use super::*;
use crate::selection::{Anchor, Kind};

fn display(cols: u16) -> Display {
    Display::new(3, cols, 8, mpsc::sync_channel(4).0)
}

fn options(shape: CursorShape, separators: &str) -> Interaction {
    Interaction {
        cursor: CursorStyle {
            shape,
            blinking: true,
            inactive: CursorShape::Hidden,
            width: 3,
        },
        word_separators: Arc::from(separators),
    }
}

fn word(buffer: &mut Buffer, point: Point) -> String {
    let anchor = Anchor {
        point,
        right: false,
    };
    let range = buffer.select_range(Kind::Semantic, anchor, anchor).unwrap();
    buffer.selection_text(range)
}

#[test]
fn decscusr_overrides_active_shape_and_blinking_only_until_reset() {
    let mut d = display(20);
    let initial = options(CursorShape::Line, "/");
    assert!(d.set_interaction(initial.clone()));
    assert_eq!(d.frame().cursor_style, initial.cursor);
    for (code, shape) in [
        (1, CursorShape::Block),
        (2, CursorShape::Block),
        (3, CursorShape::Underline),
        (4, CursorShape::Underline),
        (5, CursorShape::Line),
        (6, CursorShape::Line),
    ] {
        d.process(format!("\x1b[{code} ").as_bytes());
        d.process(b"q");
        let expected = CursorStyle {
            shape,
            blinking: code % 2 == 1,
            ..initial.cursor
        };
        assert_eq!(d.frame().cursor_style, expected);
        assert_eq!(d.capture().frame(0).cursor_style, expected);
    }
    let mut changed = options(CursorShape::Underline, ":");
    changed.cursor.width = 2;
    changed.cursor.inactive = CursorShape::Outline;
    assert!(d.set_interaction(changed.clone()));
    assert_eq!(
        d.frame().cursor_style,
        CursorStyle {
            shape: CursorShape::Line,
            blinking: false,
            ..changed.cursor
        }
    );
    d.process(b"\x1b[0 q");
    assert_eq!(d.frame().cursor_style, changed.cursor);
    d.process(b"\x1b[2 q\x1bc");
    assert_eq!(d.frame().cursor_style, changed.cursor);
}

#[test]
fn cursor_covers_both_wide_cells_and_stays_hidden_in_scrollback() {
    let mut d = display(12);
    d.process("a界b\r\x1b[C".as_bytes());
    for _ in 0..2 {
        let frame = d.frame();
        assert_eq!((frame.cursor, frame.cursor_cells), (Some((0, 1)), 2));
        d.process(b"\x1b[C");
    }
    assert_eq!(
        (d.frame().cursor, d.frame().cursor_cells),
        (Some((0, 3)), 1)
    );
    d.process(b"\x1b[?25l\x1b[5 q");
    assert_eq!(d.frame().cursor, None);
    assert_eq!(d.capture().frame(0).cursor, None);
    d.process(b"\x1b[?25h\r\n1\r\n2\r\n3");
    assert_eq!(d.frame().cursor_style.shape, CursorShape::Line);
    assert!(d.frame().cursor_style.blinking);
    d.process(b"\x1b[?12l");
    assert!(!d.frame().cursor_style.blinking);
    assert!(d.frame().cursor.is_some());
    d.update(Control::Scroll(1));
    assert!(d.frame().cursor.is_none());
    let mut frozen = d.capture();
    assert!(frozen.frame(0).cursor.is_none());
    assert!(frozen.frame(1).cursor.is_some());
    d.update(Control::Scroll(-1));
    assert!(d.frame().cursor.is_some());
}

#[test]
fn changing_defaults_preserves_pending_output_history_and_selection_snapshots() {
    let mut d = display(6);
    d.process(b"\x1b]2;hello\x07A/B-C XYZ\r\nnext");
    let mut old = d.capture();
    let before = d.frame();
    let epoch = d.scrollback_epoch;
    let mouse = d.mouse_state();
    let settings = options(CursorShape::Line, "/");
    assert!(d.set_interaction(settings.clone()));
    assert!(!d.set_interaction(settings.clone()));
    assert_eq!(d.revision, before.revision);
    assert_eq!(d.frame().lines, before.lines);
    assert_eq!(d.scrollback_epoch, epoch);
    assert_eq!(d.mouse_state(), mouse);
    assert_eq!(d.title.as_deref(), Some("hello"));
    assert!(d.replies.0.lock().unwrap().events.is_empty());
    assert!(d.take_bell().is_none());
    assert_eq!(d.term.semantic_escape_chars(), "/");
    let mut updated = d.capture();
    assert_eq!(word(&mut old, (0, 2)), "A/B-C");
    assert_eq!(word(&mut updated, (0, 2)), "B-C XYZ");
    assert_eq!(old.frame(0).cursor_style, CursorStyle::default());
    assert_eq!(updated.frame(0).cursor_style, settings.cursor);
    d.process(b"\x1b[?2026h!");
    let revision = d.revision;
    assert!(d.set_interaction(Interaction::default()));
    assert!(d.synchronizing());
    assert_eq!(d.revision, revision);
    d.flush_sync();
    assert_eq!(d.frame().lines[2][0].text, "next!");
    assert_eq!(word(&mut updated, (1, 0)), "B-C XYZ");
}

#[test]
fn changing_options_in_the_alternate_screen_keeps_the_primary_limit() {
    let mut d = display(16);
    d.process(&b"x\r\n".repeat(15));
    let primary_top = d.frame().top;
    d.process(b"\x1b[?1049h\x1b[Htui");
    let alt = d.frame();
    let settings = options(CursorShape::Underline, "|");
    d.set_interaction(settings.clone());
    d.set_scrollback(2);
    d.set_scrollback(10);
    assert_eq!(d.frame().lines, alt.lines);
    assert_eq!(d.frame().cursor_style, settings.cursor);
    assert_eq!(d.term.semantic_escape_chars(), "|");
    d.process(b"\x1b[?1049l");
    assert_eq!((d.frame().top, d.term.history_size()), (primary_top, 2));
    assert_eq!(d.frame().cursor_style, settings.cursor);
    d.set_interaction(Interaction::default());
    d.process(&b"y\r\n".repeat(2 * BATCH));
    assert_eq!(d.term.history_size(), 10);
    assert_eq!(d.frame().top, primary_top + 2 * BATCH);
}

#[test]
fn empty_and_unicode_separators_allow_soft_wraps_and_do_not_affect_whole_word_search() {
    let mut a = display(7);
    let mut b = display(7);
    for d in [&mut a, &mut b] {
        d.process("aa界ab/c d\r\nq(r s)t".as_bytes());
    }
    a.set_interaction(options(CursorShape::Block, ""));
    b.set_interaction(options(CursorShape::Outline, "界/"));
    let mut first = a.capture();
    let mut second = b.capture();
    assert_eq!(word(&mut first, (1, 0)), "aa界ab/c d");
    assert_eq!(word(&mut first, (2, 1)), "(r s)");
    assert_eq!(word(&mut second, (0, 4)), "ab");
    assert_eq!(word(&mut second, (1, 0)), "c d");
    let search = search::SearchOptions {
        whole_word: true,
        ..Default::default()
    };
    let hit = search::find_matches(&mut first, "c", search).unwrap();
    assert_eq!(hit.len(), 1);
    assert_eq!(search::find_matches(&mut second, "c", search).unwrap(), hit);
}
