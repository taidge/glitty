use super::*;
use crate::{Frame, Geometry, GridCursorShape, theme::Palette, visible_text};
use glory::render::Rect;

fn parse(text: &str) -> Frame {
    let mut display = crate::client::fixture(100);
    display.process(text.as_bytes());
    display.frame()
}

#[test]
fn wide_combining_ansi_and_unpainted_margins_project_to_cell_coordinates() {
    let frame = parse("中e\u{301}X\r\n\x1b[31mRED\x1b[0m   Y\x1b[?25l");
    let g = Geometry::new(24, 3, 9., 17.);
    let mut palette = Palette::default();
    palette.ansi[1] = [34, 56, 78];
    let runs = project_with(&frame, g, palette, true, |_, _| {});
    assert_eq!(visible_text(&runs), "中e\u{301}X\nRED   Y");
    assert_eq!((runs[0].cells, runs[1].col, runs[2].col), (2, 2, 3));
    assert_eq!(runs[1].text, "e\u{301}");
    assert_eq!(runs[3].foreground(), palette.ansi[1]);
    assert!(runs.iter().all(|run| !run.is_cursor()));
    assert_eq!(
        visible_text(&project(&frame, Geometry::new(3, 1, 9., 17.))),
        "中e\u{301}"
    );
}

#[test]
fn custom_highlights_cover_whitespace_without_modifying_the_snapshot() {
    let mut frame = parse("foo bar\x1b[?25l");
    frame.top = 257;
    let g = Geometry::new(24, 3, 8., 16.);
    let runs = project_with(&frame, g, Palette::default(), true, |(row, col), paint| {
        if row == 257 && (3..6).contains(&col) {
            paint.background = Some([4, 5, 6]);
            paint.bold = true;
        }
        if row == 258 && col == 23 {
            paint.background = Some([8, 9, 10]);
        }
    });
    assert_eq!(runs[1].text, " ba");
    assert_eq!(runs[1].background(), Some([4, 5, 6]));
    assert!(runs[1].grid_colors().is_none());
    let blank = runs.last().unwrap();
    assert_eq!((blank.row, blank.col, blank.cells), (1, 23, 1));
    assert_eq!(visible_text(&project(&frame, g)), "foo bar");
}

#[test]
fn widget_tracks_focus_resizes_and_local_ime_geometry_without_a_window() {
    let host = App::memory();
    let pane = TerminalView::read_only();
    let mut frame = parse("abc\r\n中\r");
    frame.cursor_style.shape = GridCursorShape::Line;
    frame.cursor_style.inactive = GridCursorShape::Outline;
    pane.present(&frame);
    host.mount(pane.widget(host.scope())).unwrap();
    let node = pane.node().unwrap();
    assert!(host.dispatch(node, Event::FocusChanged(true)).unwrap());
    let bounds = Rect {
        width: 195.,
        height: 68.,
        ..Rect::default()
    };
    assert!(
        host.dispatch(
            node,
            Event::Resize {
                size: bounds,
                viewport: bounds
            }
        )
        .unwrap()
    );
    assert_eq!(pane.geometry().size(), (24, 3));
    assert_eq!(pane.cell_at(191.9, 59.9), Some((23, 2)));
    assert_eq!(pane.cell_at(192., 59.), None);
    assert_eq!(pane.cell_at(-0.1, 1.), None);
    assert_eq!(pane.cell_at(f64::NAN, 1.), None);
    assert_eq!(
        pane.ime_anchor(),
        Some(Rect {
            x: 0.,
            y: 20.,
            width: 16.,
            height: 20.
        })
    );
    pane.measure(0., 0.).unwrap();
    assert_eq!(pane.geometry().size(), (24, 3));
    pane.set_geometry(Geometry::new(24, 3, 9.5, 22.)).unwrap();
    pane.present_runs(project(&frame, pane.geometry()));
    host.settle(16).unwrap();
    assert_eq!(
        pane.ime_anchor(),
        Some(Rect {
            x: 0.,
            y: 22.,
            width: 19.,
            height: 22.
        })
    );
    pane.present(&parse("\x1b[?25l"));
    host.settle(16).unwrap();
    assert!(pane.ime_anchor().is_none());
    assert!(pane.take_error().is_none());
    assert!(pane.commit("no PTY").is_err());
}

#[test]
fn changing_the_host_arc_keeps_the_existing_viewport_mountable() {
    let host = App::memory();
    let g = Geometry::new(24, 3, 9., 18.);
    let runs = host.scope().cage(Arc::new(project(&parse("old"), g)));
    host.mount(viewport_shared(runs, |r| r)).unwrap();
    runs.revise(|r| *r = Arc::new(project(&parse("新"), g)));
    host.settle(16).unwrap();
    assert_eq!(visible_text(&runs.get_untracked()).trim_end(), "新");
}

#[test]
fn persistent_decorator_ime_preedit_and_key_interceptor_cooperate_across_refreshes() {
    use crate::mouse::Modifiers;
    use std::cell::Cell;
    use std::rc::Rc;

    let host = App::memory();
    let pane = TerminalView::read_only();
    pane.set_geometry(Geometry::new(8, 3, 8., 16.)).unwrap();
    let mut frame = parse("ab");
    frame.cursor_style.shape = GridCursorShape::Line;
    pane.present(&frame);
    host.mount(pane.widget(host.scope())).unwrap();
    host.settle(16).unwrap();

    // Persistent decorator survives focus and geometry refreshes.
    let decorated_visits = Rc::new(Cell::new(0usize));
    let counter = decorated_visits.clone();
    pane.set_decorator(move |(row, col), paint| {
        if row == 0 && col == 0 {
            counter.set(counter.get() + 1);
            paint.background = Some([11, 22, 33]);
        }
    });
    let after_install = decorated_visits.get();
    assert!(after_install > 0);
    pane.focus(true).unwrap();
    pane.set_geometry(Geometry::new(6, 3, 8., 16.)).unwrap();
    assert!(decorated_visits.get() > after_install);
    pane.clear_decorator();

    // Active IME preedit clamps to remaining columns and blocks raw key forwarding.
    pane.set_preedit("你好世界");
    assert_eq!(pane.preedit(), "你好世界");
    host.settle(16).unwrap();
    // Read-only pane would return NotConnected if key() were not suppressed by preedit.
    assert!(pane.key("a", Modifiers::default(), 1).is_ok());

    // Committing clears preedit before touching the controller.
    assert!(pane.commit("你").is_err());
    assert!(pane.preedit().is_empty());

    // Host shortcut interceptor consumes matching chords and lets others pass through.
    let intercepted = Rc::new(Cell::new(0usize));
    let seen = intercepted.clone();
    pane.set_key_interceptor(move |input| {
        if input.modifiers.control && input.modifiers.shift && input.key == "C" {
            seen.set(seen.get() + 1);
            true
        } else {
            false
        }
    });
    let ctrl_shift = Modifiers {
        control: true,
        shift: true,
        alt: false,
    };
    assert!(pane.key("C", ctrl_shift, 1).is_ok());
    assert_eq!(intercepted.get(), 1);
    assert!(pane.key("x", Modifiers::default(), 1).is_err());
    pane.clear_key_interceptor();
    assert!(pane.key("C", ctrl_shift, 1).is_err());

    // Re-entrantly clearing or mutating hooks inside a callback never panics.
    let reentrant = pane.clone();
    pane.set_key_interceptor(move |input| {
        if input.key == "Escape" {
            reentrant.clear_key_interceptor();
            reentrant.set_preedit("");
            return true;
        }
        false
    });
    assert!(pane.key("Escape", Modifiers::default(), 1).is_ok());
    assert!(pane.key("Escape", Modifiers::default(), 1).is_err());
}

#[test]
fn read_only_present_with_preserves_one_shot_highlights_across_focus_and_resize() {
    let host = App::memory();
    let pane = TerminalView::read_only();
    pane.set_geometry(Geometry::new(12, 2, 8., 16.)).unwrap();
    let frame = parse("hello");
    pane.present_with(&frame, |(row, col), paint| {
        if row == 0 && col < 2 {
            paint.background = Some([77, 88, 99]);
        }
    });
    assert!(!pane.has_retained_frame());
    host.mount(pane.widget(host.scope())).unwrap();
    host.settle(16).unwrap();

    pane.focus(true).unwrap();
    pane.set_geometry(Geometry::new(10, 2, 9., 18.)).unwrap();
    host.settle(16).unwrap();

    let runs = pane.rendered_runs();
    assert_eq!(runs[0].text, "he");
    assert_eq!(runs[0].background(), Some([77, 88, 99]));
    assert_eq!(runs[0].geometry, Geometry::new(10, 2, 9., 18.));
}
