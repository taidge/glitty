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
