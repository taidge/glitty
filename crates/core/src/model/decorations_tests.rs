use super::*;
use crate::{Control, Display, size};
use Status::*;

fn frame(base: usize, top: usize, rows: usize, scrollback: usize) -> Frame {
    Frame {
        base,
        top,
        lines: vec![vec![]; rows],
        scrollback,
        ..Frame::default()
    }
}

fn finished(row: usize, end: usize, code: i32) -> Mark {
    Mark {
        row,
        executed: Some(row),
        end: Some(end),
        exit: Some(code),
        ..Mark::default()
    }
}

#[test]
fn ruler_uses_all_retained_rows_independent_of_the_scroll_offset() {
    let mut frame = frame(100, 105, 4, 11);
    frame.marks = vec![
        finished(99, 100, 1),
        finished(100, 105, 0),
        finished(105, 107, 1),
        finished(107, 112, 0),
        Mark {
            row: 119,
            executed: Some(119),
            ..Mark::default()
        },
        Mark {
            row: 120,
            ..Mark::default()
        },
    ];
    let p = frame.decorations(Settings::default(), 20., Some(105));
    assert_eq!(p.gutter, [(0, Failure), (2, Success)]);
    assert_eq!(p.guides, [0..2, 2..4]);
    assert_eq!((p.height, p.tick_height, p.navigation), (80, 6, Some(17)));
    assert_eq!(
        p.ticks,
        [(0, Success), (17, Failure), (25, Success), (72, Running)]
    );
    frame.top = 116;
    frame.scrollback = 0;
    let live = frame.decorations(Settings::default(), 20., Some(105));
    assert_eq!(live.gutter, [(3, Running)]);
    assert!(live.guides.is_empty());
    assert_eq!(live.ticks, p.ticks);
    assert_eq!(live.navigation, p.navigation);
    for row in [99, 120] {
        assert_eq!(
            frame
                .decorations(Settings::default(), 20., Some(row))
                .navigation,
            None
        );
    }
}

#[test]
fn guides_require_execution_and_completion_and_use_unclipped_length() {
    let mut frame = frame(10, 208, 12, 250);
    frame.marks = vec![
        finished(10, 210, 0),
        Mark {
            row: 210,
            end: Some(211),
            exit: Some(0),
            ..Mark::default()
        },
        Mark {
            row: 211,
            executed: Some(212),
            end: Some(214),
            ..Mark::default()
        },
        finished(214, 214, -1),
        finished(215, 416, 1),
    ];
    let p = frame.decorations(Settings::default(), 16., None);
    assert_eq!(
        p.gutter,
        [(2, Success), (3, Prompt), (6, Failure), (7, Failure)]
    );
    assert_eq!(p.guides, [0..2, 3..6]);
    for row in 0..=12 {
        let expected = match row {
            0..=1 => Some(0..2),
            3..=5 => Some(3..6),
            _ => None,
        };
        assert_eq!(p.guide_at(row), expected);
    }
    frame.top = 400;
    frame.scrollback = 58;
    assert!(
        frame
            .decorations(Settings::default(), 16., None)
            .guides
            .is_empty()
    );
}

#[test]
fn same_pixel_failures_keep_their_own_lane_even_in_dense_history() {
    let mut frame = frame(0, 99_990, 10, 0);
    frame.marks = (0..99_999)
        .map(|i| finished(i, i + 1, (i % 2) as i32))
        .collect();
    frame.marks.push(Mark {
        row: 99_999,
        ..Mark::default()
    });
    let p = frame.decorations(Settings::default(), 18., Some(99_999));
    assert_eq!(p.gutter.len(), 10);
    assert_eq!(p.guides.len(), 9);
    assert_eq!(p.navigation, Some(174));
    assert!(p.ticks.contains(&(174, Prompt)));
    assert!(p.ticks.contains(&(174, Failure)));
    assert!(p.ticks.len() <= 2 * (p.height / p.tick_height));
    let mut bottom = [0; 2];
    for (y, status) in p.ticks {
        let lane = usize::from(status == Failure);
        assert!(y >= bottom[lane]);
        bottom[lane] = y + p.tick_height;
        assert!(bottom[lane] <= p.height);
    }
}

#[test]
fn invalid_metrics_only_suppress_the_ruler_and_alternate_screen_hides_everything() {
    let mut f = frame(usize::MAX - 2, usize::MAX - 1, 2, 0);
    f.marks = vec![finished(usize::MAX - 1, usize::MAX, 0)];
    for height in [0., -1., f64::NAN, f64::INFINITY, f64::MAX] {
        let p = f.decorations(Settings::default(), height, Some(usize::MAX));
        assert_eq!(p.height, 0);
        assert_eq!(p.gutter, [(0, Success)]);
        assert_eq!(p.guide_at(0), Some(0..1));
    }
    let tiny = f.decorations(Settings::default(), 1.5, Some(usize::MAX));
    assert_eq!(
        (tiny.height, tiny.tick_height, tiny.navigation),
        (3, 3, Some(0))
    );
    f.alternate = true;
    assert_eq!(
        f.decorations(Settings::default(), 16., Some(0)),
        Projection::default()
    );
    f.alternate = false;
    f.lines.clear();
    assert_eq!(
        f.decorations(Settings::default(), 16., Some(0)),
        Projection::default()
    );
}

#[test]
fn alacritty_reflow_and_clear_move_or_remove_real_osc_guides() {
    let (tx, _) = std::sync::mpsc::sync_channel(4);
    let mut d = Display::new(5, 24, 64, tx);
    let transcript = concat!(
        "\x1b]633;A\x07PS> \x1b]633;B\x07text界1234\x1b]633;C\x07\r\n",
        "abc123456789\r\n\x1b]633;D;0\x07",
        "\x1b]633;A\x07>\x1b]633;B\x07"
    );
    d.process(transcript.as_bytes());
    for (cols, end) in [(24, 2), (9, 4), (20, 2)] {
        d.update(Control::Resize(size(5, cols)));
        // Native ConPTY and Unix reflow may anchor opposite screen edges.
        d.update(Control::Scroll(isize::MAX));
        let p = d.frame().decorations(Settings::default(), 16., None);
        assert_eq!(p.gutter, [(0, Success), (end, Prompt)]);
        assert_eq!(p.guide_at(end - 1), Some(0..end));
        assert_eq!(p.guide_at(end), None);
    }
    d.update(Control::Clear);
    let p = d.frame().decorations(Settings::default(), 16., None);
    assert!(p.guides.is_empty() && p.ticks.is_empty() && p.gutter.is_empty());
}
