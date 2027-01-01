use super::*;
use crate::{
    Buffer, Display, Span,
    selection::{Kind, Range},
};
use std::sync::mpsc;

fn frame(text: &str) -> Frame {
    Buffer::from_ansi(2, 64, 8, text.as_bytes(), 0, 1).frame(0)
}

fn run(f: &Frame, ch: char) -> &Span {
    f.lines[0].iter().find(|run| run.text.contains(ch)).unwrap()
}

fn manual(bright: bool) -> Settings {
    Settings {
        minimum_contrast_ratio: 1.,
        draw_bold_text_in_bright_colors: bright,
    }
}

#[test]
fn ansi_named_indexed_and_rgb_keep_distinct_sources_when_their_raw_colors_match() {
    let mut f =
        frame("\x1b[1;31ma\x1b[38;5;1mb\x1b[38;2;238;120;132mc\x1b[91md\x1b[38;5;196me\x1b[0;31mf");
    assert_eq!(run(&f, 'a').text, "ab");
    assert_eq!(run(&f, 'c').color, run(&f, 'a').color);
    manual(true).paint(&mut f);
    assert_eq!(run(&f, 'a').color, "#FF93A0");
    assert_eq!(run(&f, 'b').color, "#FF93A0");
    assert_eq!(run(&f, 'c').color, "#EE7884");
    assert_eq!(run(&f, 'd').color, "#FF93A0");
    assert_eq!(run(&f, 'e').color, "#FF0000");
    assert_eq!(run(&f, 'f').color, "#EE7884");
    manual(false).paint(&mut f);
    assert_eq!(run(&f, 'a').color, "#EE7884");
    assert_eq!(run(&f, 'd').color, "#FF93A0");
}

#[test]
fn contrast_respects_box_and_powerline_boundaries_inside_one_sgr_run() {
    let mut f = frame("\x1b[38;2;36;114;200;48;2;30;30;30ma\u{301}─█\u{e0b0}界z");
    let original = f.clone();
    Settings::default().paint(&mut f);
    assert_eq!(run(&f, 'a').text, "a\u{301}");
    for ch in ['a', '界', 'z'] {
        assert_eq!(run(&f, ch).color, "#4E8ED3")
    }
    for ch in ['─', '█', '\u{e0b0}'] {
        assert_eq!(run(&f, ch).color, "#2472C8")
    }
    assert_eq!(run(&f, 'z').col, 6);
    assert_eq!(f.cursor, original.cursor);
    manual(false).paint(&mut f);
    assert_eq!(f, original);
}

#[test]
fn apply_bright_before_inverse_and_apply_contrast_to_displayed_foreground_only() {
    let mut f = frame("\x1b[1;7;31;42ma\x1b[0;7;38;2;30;30;30;48;2;36;114;200mb\x1b[0;2;7;31;42mc");
    Settings::default().paint(&mut f);
    assert_eq!(run(&f, 'a').background, "#FF93A0");
    assert_eq!(run(&f, 'b').color, "#4E8ED3");
    assert_eq!(run(&f, 'b').background, "#1E1E1E");
    manual(false).paint(&mut f);
    assert_eq!(run(&f, 'a').color, "#9CD38A");
    assert_eq!(run(&f, 'a').background, "#EE7884");
    assert_eq!(run(&f, 'c').background, "#EE7884");
    assert_eq!(run(&f, 'c').color, "#9CD38A");
    assert!(run(&f, 'c').ink.unwrap().is_dim());
}

#[test]
fn frozen_color_overrides_survive_palette_changes_and_pty_queries_return_original_values() {
    let (tx, rx) = mpsc::sync_channel(8);
    let mut d = Display::new(3, 36, 10, tx);
    d.process(b"\x1b]4;1;#123456\x07\x1b]4;9;#abcdef\x07\x1b]10;#202020\x07\x1b]11;#202020\x07\x1b[1;31ma\x1b[0mb");
    let mut saved = d.capture();
    let mut f = saved.frame(0);
    manual(true).paint(&mut f);
    assert_eq!(run(&f, 'a').color, "#ABCDEF");
    assert_eq!(run(&f, 'b').color, "#202020");
    Settings::default().paint(&mut f);
    assert_ne!(run(&f, 'b').color, "#202020");
    assert_eq!(run(&f, 'b').background, "#202020");
    let html = saved
        .selection_html(Range {
            kind: Kind::Simple,
            start: (0, 0),
            end: (0, 2),
        })
        .unwrap();
    assert!(
        html.contains("#123456") && !html.contains("#abcdef"),
        "{html}"
    );
    d.process(b"\x1b]4;1;?\x07\x1b]10;?\x07");
    let answer = || String::from_utf8(rx.try_recv().unwrap().into_bytes().unwrap()).unwrap();
    assert!(answer().contains("rgb:1212/3434/5656"));
    assert!(answer().contains("rgb:2020/2020/2020"));
    d.process(b"\x1b]4;9;#010203\x07");
    let mut changed = d.frame();
    manual(true).paint(&mut changed);
    assert_eq!(run(&changed, 'a').color, "#010203");
    let mut frozen = saved.frame(0);
    manual(true).paint(&mut frozen);
    assert_eq!(run(&frozen, 'a').color, "#ABCDEF");
}

#[test]
fn defaults_can_revert_to_inheritance_and_hover_uses_the_active_surface() {
    let mut f = frame("a\x1b[7mb");
    let mut sticky = StickyScroll {
        view: (&f).into(),
        lines: f.lines.clone(),
        truncated: false,
        reveal: (0, 0),
    };
    Settings {
        minimum_contrast_ratio: 21.,
        ..Settings::default()
    }
    .paint(&mut f);
    assert_eq!(run(&f, 'a').color, "#FFFFFF");
    Settings::default().paint(&mut f);
    assert!(run(&f, 'a').color.is_empty());
    assert_eq!(run(&f, 'b').color, "#13161B");
    manual(true).paint_sticky(&mut sticky, false);
    assert_eq!(sticky.lines[0][1].color, "#191E27");
    manual(true).paint_sticky(&mut sticky, true);
    assert_eq!(sticky.lines[0][1].color, "#243247");
}

#[test]
fn rendition_transitions_obey_vte_and_reset_without_decorating_hidden_cells() {
    use UnderlineStyle::*;
    let f = frame(concat!(
        "\x1b[1;3;4;9ma\x1b[21mb\x1b[4:2mc\x1b[4:3md\x1b[4:4me\x1b[4:5mf",
        "\x1b[23;29mg\x1b[24mh\x1b[3;4;9;8mi\x1b[0mj"
    ));
    for (ch, style) in [
        ('a', Single),
        ('b', Single),
        ('c', Double),
        ('d', Curly),
        ('e', Dotted),
        ('f', Dashed),
    ] {
        let span = run(&f, ch);
        assert_eq!(span.bold, ch == 'a');
        assert_eq!(
            span.rendition(),
            Rendition {
                italic: true,
                strikeout: true,
                underline: Some(style),
                underline_color: None
            }
        );
    }
    assert_eq!(
        run(&f, 'g').rendition(),
        Rendition {
            underline: Some(Dashed),
            ..Default::default()
        }
    );
    for c in ['h', 'j'] {
        assert_eq!(run(&f, c).rendition(), Rendition::default());
    }
    assert!(!f.lines[0].iter().any(|s| s.text.contains('i')));
}

#[test]
fn rendition_color_identity_survives_repaint_osc_and_frozen_capture() {
    let (tx, _) = mpsc::sync_channel(4);
    let mut d = Display::new(3, 60, 4, tx);
    for &b in "\x1b[4;58;5;1ma\x1b[58;2;1;2;3mb\x1b[59mc\x1b[0m".as_bytes() {
        d.process(&[b]);
    }
    let mut p = Palette::default();
    p.ansi[1] = [1, 2, 3];
    let mut f = d.frame();
    manual(true).paint_with(&mut f, p);
    let line = |f: &Frame, ch| run(f, ch).rendition().underline_color;
    assert_eq!(line(&f, 'a'), Some([1, 2, 3]));
    p.ansi[1] = [9, 8, 7];
    manual(true).paint_with(&mut f, p);
    assert_eq!(line(&f, 'a'), Some([9, 8, 7]));
    assert_eq!(line(&f, 'b'), Some([1, 2, 3]));
    assert_eq!(line(&f, 'c'), None);
    d.process(b"\x1b]4;1;#2468ac\x07");
    let mut frozen = d.capture();
    d.process(b"\x1b]104;1\x07");
    let mut live = d.frame();
    let mut old = frozen.frame(0);
    manual(true).paint_with(&mut live, p);
    manual(true).paint_with(&mut old, p);
    assert_eq!(line(&live, 'a'), Some([9, 8, 7]));
    assert_eq!(line(&old, 'a'), Some([0x24, 0x68, 0xac]));
    assert_eq!(line(&old, 'b'), Some([1, 2, 3]));
    let html = frozen
        .selection_html(Range {
            kind: Kind::Simple,
            start: (0, 0),
            end: (0, 3),
        })
        .unwrap();
    assert!(
        html.contains("#2468ac") && html.contains("#010203"),
        "{html}"
    );
}

#[test]
fn rendition_spaces_wide_cells_and_combining_marks_stay_in_their_runs() {
    let f = frame("\x1b[4mA  B\x1b[0m  \x1b[4m界e\u{301}\x1b[0m  \x1b[9m  \x1b[0mX");
    let spans = &f.lines[0];
    assert_eq!(
        spans
            .iter()
            .map(|s| (s.col, s.text.as_str()))
            .collect::<Vec<_>>(),
        [
            (0, "A  B"),
            (6, "界"),
            (8, "e\u{301}"),
            (11, "  "),
            (13, "X")
        ]
    );
    assert!(spans[3].rendition().strikeout);
    assert_eq!(spans[4].rendition(), Rendition::default());
}
