use super::*;
use crate::{
    Display,
    colors::Settings,
    selection::{Kind, Range},
};
use std::sync::mpsc;

fn palette() -> Palette {
    let mut p = Palette {
        foreground: [0x22; 3],
        background: [0x33; 3],
        cursor: [0x44; 3],
        ..Default::default()
    };
    p.ansi[1] = [0x11; 3];
    p.ansi[9] = [0x99; 3];
    p
}
const RAW: Settings = Settings {
    minimum_contrast_ratio: 1.,
    draw_bold_text_in_bright_colors: true,
};

#[test]
fn queries_observe_each_change_in_order_with_both_terminators_and_on_the_alt_screen() {
    let input = concat!(
        "\x1b]4;1;?\x07\x1b]4;1;#aabbcc\x07\x1b]4;1;?\x07\x1b]104;1\x07\x1b]4;1;?\x07",
        "\x1b[?1049h\x1b]10;?\x1b\\\x1b]10;#bbccdd\x1b\\\x1b]10;?\x1b\\\x1b]110\x07\x1b]10;?\x07",
        "\x1b]11;?\x07\x1b]11;#ccddee\x07\x1b]11;?\x07\x1b]111\x07\x1b]11;?\x07",
        "\x1b]12;?\x07\x1b]12;#ddeeff\x07\x1b]12;?\x07\x1b]112\x07\x1b]12;?\x07\x1b[?1049l"
    );
    for size in [input.len(), 1, 5, 31] {
        let (tx, rx) = mpsc::sync_channel(20);
        let mut d = Display::new(4, 30, 10, tx);
        d.palette = palette();
        for chunk in input.as_bytes().chunks(size) {
            d.process(chunk);
        }
        let replies: Vec<_> = rx
            .try_iter()
            .map(|x| String::from_utf8(x.into_bytes().unwrap()).unwrap())
            .collect();
        assert_eq!(replies.len(), 12, "chunk {size}: {replies:?}");
        for (i, expected) in [
            "1111/1111/1111",
            "aaaa/bbbb/cccc",
            "1111/1111/1111",
            "2222/2222/2222",
            "bbbb/cccc/dddd",
            "2222/2222/2222",
            "3333/3333/3333",
            "cccc/dddd/eeee",
            "3333/3333/3333",
            "4444/4444/4444",
            "dddd/eeee/ffff",
            "4444/4444/4444",
        ]
        .iter()
        .enumerate()
        {
            let prefix = ["4;1", "10", "11", "12"][i / 3];
            let termination = if matches!(i, 3 | 4) { "\x1b\\" } else { "\x07" };
            assert_eq!(
                replies[i],
                format!("\x1b]{prefix};rgb:{expected}{termination}"),
                "chunk {size}"
            );
        }
    }
}

#[test]
fn theme_changes_keep_slots_distinct_from_rgb_and_from_equal_osc_overrides() {
    let (tx, _) = mpsc::sync_channel(4);
    let mut d = Display::new(3, 60, 12, tx);
    d.palette = palette();
    d.process(b"\x1b]4;9;#999999\x07\x1b[31ma\x1b[38;2;238;120;132mb\x1b[1;31mc\x1b[0;41md\x1b[48;2;238;120;132me\x1b[0m");
    let mut saved = d.capture();
    let mut p = palette();
    p.ansi[1] = [0x55; 3];
    p.ansi[9] = [0x88; 3];
    d.palette = p;
    d.process(b"\x1b]104;9\x07");
    let mut f = saved.frame(0);
    RAW.paint_with(&mut f, p);
    let line = &f.lines[0];
    assert_eq!(line[0].color, "#555555");
    assert_eq!(line[1].color, "#EE7884");
    assert_eq!(line[2].color, "#999999");
    assert_eq!(line[3].background, "#555555");
    assert_eq!(line[4].background, "#EE7884");
    let mut live = d.frame();
    RAW.paint_with(&mut live, p);
    assert_eq!(live.lines[0][2].color, "#888888");
    let range = Range {
        kind: Kind::Simple,
        start: (0, 0),
        end: (0, 1),
    };
    let html = saved.selection_html(range).unwrap();
    assert!(
        html.contains("#111111") && html.contains("#222222") && html.contains("#333333"),
        "{html}"
    );
    assert!(
        d.capture()
            .selection_html(range)
            .unwrap()
            .contains("#555555")
    );
}

#[test]
fn default_colors_and_cursor_in_frozen_frames_are_independent_of_reset() {
    let (tx, _) = mpsc::sync_channel(4);
    let mut d = Display::new(3, 24, 10, tx);
    let p = palette();
    d.palette = p;
    d.process(b"\x1b]10;#101010\x07\x1b]11;#202020\x07\x1b]12;#303030\x07x");
    let mut saved = d.capture();
    d.process(b"\x1b]110\x07\x1b]111\x07\x1b]112\x07");
    let mut f = saved.frame(0);
    let frozen = f.overrides.apply(p);
    assert_eq!(frozen.foreground, [16; 3]);
    assert_eq!(frozen.background, [32; 3]);
    assert_eq!(frozen.cursor, [48; 3]);
    RAW.paint_with(&mut f, p);
    assert_eq!(f.lines[0][0].color, "#101010");
    assert_eq!(f.lines[0][0].background, "#202020");
    let mut live = d.frame();
    assert_eq!(live.overrides.apply(p), p);
    RAW.paint_with(&mut live, p);
    assert_eq!(live.lines[0][0].color, "#222222");
    assert!(live.lines[0][0].background.is_empty());
}
