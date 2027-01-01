use super::*;
use crate::{Control, Display, size};
use std::sync::{Arc, Mutex, mpsc};

fn source(rows: u16, cols: u16, history: usize) -> BufferSource {
    BufferSource(Arc::new(Mutex::new(Display::new(
        rows,
        cols,
        history,
        mpsc::sync_channel(1).0,
    ))))
}

fn feed(source: &BufferSource, bytes: &str) -> View {
    let mut d = source.0.lock().unwrap();
    for chunk in bytes.as_bytes().chunks(3) {
        d.process(chunk);
    }
    View::from(&d.frame())
}

fn reveal(source: &BufferSource, top: usize) -> View {
    let mut d = source.0.lock().unwrap();
    let revision = d.revision;
    d.update(Control::Reveal(top, revision));
    let view = View::from(&d.frame());
    assert_eq!(view.top, top);
    view
}

fn text(line: &[Span]) -> String {
    line.iter().map(|s| s.text.as_str()).collect()
}

fn output(count: usize) -> String {
    "out\r\n".repeat(count)
}

#[test]
fn active_prompt_keeps_styles_and_excludes_same_line_output() {
    let s = source(10, 40, 80);
    let view = feed(
        &s,
        &format!(
            "\x1b]633;A\x07\x1b[1;38;2;1;2;3;48;5;196m$ \x1b]633;B\x07ls\x1b]633;C\x07OUTPUT\x1b[0m\r\n{}",
            output(30)
        ),
    );
    let before = s.0.lock().unwrap().frame();
    let overlay = s.sticky_scroll(view, 5, &[]).unwrap();
    assert_eq!(overlay.view, view);
    assert_eq!(overlay.reveal, (0, 0));
    assert!(!overlay.truncated);
    assert_eq!(overlay.lines.len(), 1);
    assert_eq!(text(&overlay.lines[0]), "$ ls");
    let style = &overlay.lines[0][0];
    assert!(style.bold);
    assert_eq!(style.color, "#010203");
    assert_eq!(style.background, "#FF0000");
    assert_eq!(s.0.lock().unwrap().frame(), before);
    assert!(s.sticky_scroll(view, 0, &[]).is_none());
    assert!(s.sticky_scroll(reveal(&s, 0), 5, &[]).is_none());
    assert!(s.sticky_scroll(view, 5, &[]).is_none());
}

#[test]
fn outgoing_prompt_shifts_away_without_changing_its_reveal_bounds() {
    let s = source(10, 40, 100);
    let prompt = "\x1b]633;A\x07\r\nuser@host\r\nmore\r\n$ \x1b]633;B\x07";
    feed(
        &s,
        &format!(
            "{prompt}ls\r\n\x1b]633;C\x07{}\x1b]633;D;0\x07{prompt}x\r\n\x1b]633;C\x07{}",
            output(30),
            output(10)
        ),
    );
    let view = reveal(&s, 10);
    let full = s.sticky_scroll(view, 5, &[]).unwrap();
    assert_eq!(full.reveal, (1, 3));
    assert_eq!(
        full.lines.iter().map(|row| text(row)).collect::<Vec<_>>(),
        ["user@host", "more", "$ ls"]
    );
    let clipped = s.sticky_scroll(view, 2, &[]).unwrap();
    assert!(clipped.truncated);
    assert_eq!(clipped.lines.len(), 2);
    assert_eq!(text(&clipped.lines[1]), "more …");
    assert_eq!(clipped.reveal, full.reveal);
    let outgoing = s.sticky_scroll(reveal(&s, 33), 5, &[]).unwrap();
    assert_eq!(outgoing.reveal, full.reveal);
    assert!(!outgoing.truncated);
    assert_eq!(outgoing.lines, full.lines[2..]);
    assert!(s.sticky_scroll(reveal(&s, 34), 5, &[]).is_none());
    assert!(s.sticky_scroll(reveal(&s, 35), 5, &[]).is_none());
    assert_eq!(
        s.sticky_scroll(reveal(&s, 36), 5, &[]).unwrap().reveal,
        (35, 37)
    );
}

#[test]
fn pager_suppression_only_applies_to_the_running_live_screen() {
    let s = source(6, 20, 100);
    let colon = feed(
        &s,
        &format!("\x1b]133;B\x07less\r\n\x1b]133;C\x07{}:", output(12)),
    );
    assert!(s.sticky_scroll(colon, 4, &[]).is_none());
    let end = feed(&s, "\r(END)");
    assert!(s.sticky_scroll(end, 4, &[]).is_none());
    assert!(s.sticky_scroll(reveal(&s, end.top - 1), 4, &[]).is_some());
    reveal(&s, end.top);
    let after = feed(&s, "x");
    assert!(s.sticky_scroll(after, 4, &[]).is_some());
    let alt = feed(&s, "\x1b[?1049h");
    assert!(alt.alternate);
    assert!(s.sticky_scroll(alt, 4, &[]).is_none());
    assert!(s.sticky_scroll(after, 4, &[]).is_none());
    let primary = feed(&s, "\x1b[?1049l");
    assert!(s.sticky_scroll(primary, 4, &[]).is_some());
}

#[test]
fn ignore_full_visible_command_including_wraps_without_trusting_osc_payloads() {
    let s = source(8, 9, 90);
    let view = feed(
        &s,
        &format!(
            "\x1b]633;A\x07$ \x1b]633;B\x07  Écho words  \x1b]633;E;fake\x07\r\n\x1b]633;C\x07{}",
            output(15)
        ),
    );
    assert!(
        s.sticky_scroll(view, 5, &["fake".into(), "écho".into()])
            .is_some()
    );
    assert!(s.sticky_scroll(view, 5, &["éCHO WORDS".into()]).is_none());
    let hidden = feed(
        &s,
        &format!(
            "\x1b]633;A\x07$ \x1b]633;B\x07ok\x1b[8msecret\x1b[28m\r\n\x1b]633;C\x07{}",
            output(15)
        ),
    );
    assert!(s.sticky_scroll(hidden, 5, &[]).is_none());
}

#[test]
fn cap_and_ellipsis_respect_wide_and_combining_glyph_boundaries() {
    let s = source(5, 8, 70);
    let view = feed(
        &s,
        &format!(
            "\x1b]633;A\x07$ \x1b]633;B\x07abc\u{301}界X123456789\r\n\x1b]633;C\x07{}",
            output(12)
        ),
    );
    let cap = s.sticky_scroll(view, usize::MAX, &[]).unwrap();
    assert_eq!(cap.lines.len(), 2);
    assert_eq!(cap.reveal, (0, 2));
    assert!(cap.truncated);
    assert_eq!(text(&cap.lines[1]), "123456 …");
    let single = s.sticky_scroll(view, 1, &[]).unwrap();
    assert_eq!(text(&single.lines[0]), "$ abc\u{301} …");
    assert_eq!(single.lines[0].last().unwrap().col, 5);
    let tiny = source(2, 8, 20);
    let v = feed(
        &tiny,
        &format!("\x1b]133;B\x07ls\x1b]133;C\x07\r\n{}", output(5)),
    );
    assert!(tiny.sticky_scroll(v, 9, &[]).is_none());
}

#[test]
fn view_must_be_current_and_resize_translates_wrapped_marker_positions() {
    let s = source(10, 24, 80);
    let old = feed(
        &s,
        &format!(
            "\x1b]133;A\x07$ \x1b]133;B\x07abcdefghijklmno\x1b]133;C\x07\r\n{}",
            output(25)
        ),
    );
    assert_eq!(s.sticky_scroll(old, 9, &[]).unwrap().reveal, (0, 0));
    for invalid in [
        View {
            cols: old.cols + 1,
            ..old
        },
        View {
            revision: old.revision + 1,
            ..old
        },
        View {
            rows: old.rows + 1,
            ..old
        },
        View {
            base: old.base + 1,
            ..old
        },
        View {
            top: old.top + 1,
            ..old
        },
    ] {
        assert!(s.sticky_scroll(invalid, 9, &[]).is_none());
    }
    for (width, last) in [(8, 2), (24, 0)] {
        let view = {
            let mut d = s.0.lock().unwrap();
            d.update(Control::Resize(size(10, width)));
            View::from(&d.frame())
        };
        assert!(s.sticky_scroll(old, 9, &[]).is_none());
        let current = s.sticky_scroll(view, 9, &[]).unwrap();
        assert_eq!(current.reveal, (0, last));
        assert_eq!(
            current
                .lines
                .iter()
                .map(|line| text(line))
                .collect::<String>(),
            "$ abcdefghijklmno"
        );
    }
}

#[test]
fn eviction_and_new_unsubmitted_prompts_never_reuse_a_previous_command() {
    let s = source(5, 20, 7);
    let v = feed(
        &s,
        &format!(
            "{}\x1b]633;A\x07> \x1b]633;B\x07run\r\n\x1b]633;C\x07{}",
            output(15),
            output(8)
        ),
    );
    assert!(v.base > 0);
    assert_eq!(s.sticky_scroll(v, 5, &[]).unwrap().reveal, (15, 15));
    let expired = feed(&s, &output(6));
    assert!(expired.base > 15);
    assert!(s.sticky_scroll(expired, 5, &[]).is_none());
    let waiting = feed(
        &s,
        "\x1b]633;A\x07$ \x1b]633;B\x07editing\r\n\r\n\r\n\r\n\r\n",
    );
    assert!(s.sticky_scroll(waiting, 5, &[]).is_none());
    s.0.lock().unwrap().update(Control::Clear);
    assert!(s.sticky_scroll(waiting, 5, &[]).is_none());
}
