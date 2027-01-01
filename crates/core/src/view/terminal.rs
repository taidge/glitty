use super::{CellPaint, grid, project_with, rows, run_layer};
use crate::{
    Controller, CursorShape, Frame, Geometry, Point, Run, mouse,
    theme::{Palette, Rgb},
};
use alacritty_terminal::term::cell::Flags;
use glory::{
    prelude::*,
    render::{Action, EventKind, NodeId, PlotPointerPhase, Rect},
    ui::View,
};
use std::{
    cell::{Cell, RefCell},
    io,
    rc::Rc,
};

/// One UI-thread handle per pane. Clones refer to the same surface. Dropping
/// a pane never closes a session; the host retains sole ownership of its PTY.
#[derive(Clone)]
pub struct TerminalView(Rc<State>);

struct State {
    controller: Option<Controller>,
    geometry: Cell<Geometry>,
    focused: Cell<bool>,
    palette: Cell<Palette>,
    cursor: Cell<Option<(usize, usize, usize)>>,
    mounted: Cell<Option<Mounted>>,
    pending: RefCell<Option<Surface>>,
    error: RefCell<Option<io::Error>>,
}

#[derive(Clone, Copy)]
struct Mounted {
    node: Cage<Option<NodeId>>,
    canvas: Cage<(Geometry, Rgb)>,
    runs: Cage<Vec<Run>>,
    strokes: Cage<Vec<Stroke>>,
}

struct Surface {
    palette: Palette,
    runs: Vec<Run>,
}

fn color([r, g, b]: Rgb) -> Color {
    Color(r, g, b, 255)
}

fn canvas(&(geometry, background): &(Geometry, Rgb)) -> Style {
    let (_, height) = geometry.cell_size();
    Style::new()
        .position(Position::Relative)
        .width(Length::Percent(100.))
        .height(Length::Percent(100.))
        .overflow_x(Overflow::Hidden)
        .overflow_y(Overflow::Hidden)
        .font_family([Family::Mono])
        .font_size((height * 0.75).max(1.))
        .line_height(height)
        .white_space(WhiteSpace::Pre)
        .background(color(background))
}

// Keep cursor and rule geometry in CSS pixels. Standalone native hosts do
// not have to load a stylesheet or support box-shadow to draw the caret.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct Stroke([u64; 4], Rgb);

impl Stroke {
    fn widget(self) -> impl Widget {
        let [x, y, w, h] = self.0.map(f64::from_bits);
        view().style(
            Style::new()
                .position(Position::Absolute)
                .left(Length::Px(x))
                .top(Length::Px(y))
                .width(Length::Px(w))
                .height(Length::Px(h))
                .background(color(self.1)),
        )
    }
}

fn rules(runs: &[Run], cursor: Rgb) -> Vec<Stroke> {
    let mut strokes = Vec::new();
    for run in runs {
        let (cw, h) = run.geometry.cell_size();
        let x = run.col as f64 * cw;
        let y = run.row as f64 * h;
        let w = run.cells as f64 * cw;
        let mut stroke = |dx, dy, width, height, rgb| {
            strokes.push(Stroke(
                [x + dx, y + dy, width, height].map(f64::to_bits),
                rgb,
            ));
        };
        if run.paint.flags.intersects(Flags::ALL_UNDERLINES) {
            stroke(0., (h - 2.).max(0.), w, 1., run.foreground());
        }
        if run.paint.flags.contains(Flags::STRIKEOUT) {
            stroke(0., (h / 2.).floor(), w, 1., run.foreground());
        }
        match run.paint.cursor {
            CursorShape::Beam => stroke(0., 0., cw.min(2.), h, cursor),
            CursorShape::Underline => stroke(0., (h - 2.).max(0.), w, h.min(2.), cursor),
            CursorShape::HollowBlock => {
                stroke(0., 0., w, 1., cursor);
                stroke(0., h - 1., w, 1., cursor);
                stroke(0., 0., 1., h, cursor);
                stroke(w - 1., 0., 1., h, cursor);
            }
            _ => {}
        }
    }
    // Distinct keys even for coincident decorations in 1px cells.
    let mut seen = std::collections::HashSet::new();
    strokes.retain(|line| seen.insert(*line));
    strokes
}

impl TerminalView {
    pub fn new(controller: Controller) -> Self {
        let geometry = controller.geometry();
        let frame = controller.snapshot_frame();
        let view = Self::create(Some(controller));
        view.set_palette(crate::client::grid_palette(&crate::DARK));
        if let Some(geometry) = geometry {
            view.0.geometry.set(geometry);
        } else if let Some(frame) = &frame {
            view.0.geometry.set(Geometry::new(
                frame.cols as u16,
                frame.lines.len() as u16,
                8.,
                20.,
            ));
        }
        if let Some(frame) = frame {
            view.present(&frame);
        }
        view
    }

    /// A disconnected pane for captured frames, replay and tests.
    pub fn read_only() -> Self {
        Self::create(None)
    }

    fn create(controller: Option<Controller>) -> Self {
        Self(Rc::new(State {
            controller,
            geometry: Cell::new(Geometry::new(80, 24, 8., 20.)),
            focused: Cell::new(false),
            palette: Cell::new(Palette::default()),
            cursor: Cell::new(None),
            mounted: Cell::new(None),
            pending: RefCell::new(None),
            error: RefCell::new(None),
        }))
    }

    /// The host can append its own overlay widgets with `.fill(...)`.
    /// Route unconsumed native key, IME commit and wheel events to `key`,
    /// `commit` and `scroll` respectively. Glory focus and layout are automatic.
    pub fn widget(&self, scope: &Scope) -> View {
        let surface = self
            .0
            .pending
            .borrow_mut()
            .take()
            .unwrap_or_else(|| Surface {
                palette: self.0.palette.get(),
                runs: Vec::new(),
            });
        let mounted = Mounted {
            node: scope.cage(None),
            canvas: scope.cage((self.geometry(), surface.palette.background)),
            strokes: scope.cage(rules(&surface.runs, surface.palette.cursor)),
            runs: scope.cage(surface.runs),
        };
        self.0.mounted.set(Some(mounted));
        let measured = self.clone();
        let focused = self.clone();
        let widget = grid(
            mounted.node,
            "glitty-terminal",
            mounted.canvas.map(canvas),
            move |width, height| measured.record(measured.measure(width, height)),
            (
                run_layer(mounted.runs.into(), true),
                rows(mounted.strokes, Stroke::widget),
            ),
        )
        .name("Terminal")
        .focus(FocusMode::TabStop)
        .on(focus_changed, move |event| {
            if let Event::FocusChanged(active) = event {
                focused.record(focused.focus(active));
            }
        });
        if !scope.supports_plot_pointer().unwrap_or(false) {
            return widget;
        }
        let host = scope.downgrade();
        let pane = self.clone();
        let mut pressed = None;
        widget.on(EventKind::PlotPointer, move |event| {
            let Event::PlotPointer { pointer, .. } = event else {
                return;
            };
            if pressed.is_some_and(|id| id != pointer.pointer_id) {
                return;
            }
            let (button, action) = match pointer.phase {
                PlotPointerPhase::Down => {
                    pressed = Some(pointer.pointer_id);
                    if let (Some(scope), Some(id)) = (host.upgrade(), pane.node()) {
                        let _ = scope.action(Action::Focus(id));
                    }
                    (mouse::Button::Left, mouse::Action::Down)
                }
                PlotPointerPhase::Up | PlotPointerPhase::Cancel if pressed.take().is_some() => {
                    (mouse::Button::Left, mouse::Action::Up)
                }
                PlotPointerPhase::Move => {
                    let button = if pressed.is_some() {
                        mouse::Button::Left
                    } else {
                        mouse::Button::None
                    };
                    (button, mouse::Action::Move)
                }
                _ => return,
            };
            if pane.0.controller.is_some() {
                pane.record(pane.pointer(pointer.x, pointer.y, button, action, Default::default()));
            }
        })
    }

    pub fn node(&self) -> Option<NodeId> {
        self.0
            .mounted
            .get()?
            .node
            .try_with_untracked(|id| *id)
            .ok()
            .flatten()
    }

    /// Called on the UI thread after a coalesced wake. No scrollback copy.
    pub fn refresh(&self) -> bool {
        let Some(frame) = self
            .0
            .controller
            .as_ref()
            .and_then(Controller::snapshot_frame)
        else {
            return false;
        };
        self.present(&frame);
        true
    }

    /// Applied on the next presentation. Snapshot OSC overrides still win.
    pub fn set_palette(&self, palette: Palette) {
        self.0.palette.set(palette);
    }

    pub fn present(&self, frame: &Frame) {
        let palette = self.0.palette.get();
        let runs =
            super::projection::plain_runs(frame, self.geometry(), palette, self.0.focused.get());
        self.publish(Surface {
            palette: frame.overrides.apply(palette),
            runs,
        });
    }

    pub fn present_with(&self, frame: &Frame, decorate: impl FnMut(Point, &mut CellPaint)) {
        let palette = self.0.palette.get();
        let runs = project_with(
            frame,
            self.geometry(),
            palette,
            self.0.focused.get(),
            decorate,
        );
        self.publish(Surface {
            palette: frame.overrides.apply(palette),
            runs,
        });
    }

    pub fn present_runs(&self, mut runs: Vec<Run>) {
        for run in &mut runs {
            run.geometry = self.geometry();
        }
        self.publish(Surface {
            palette: self.0.palette.get(),
            runs,
        });
    }

    fn publish(&self, surface: Surface) {
        self.0.cursor.set(
            surface
                .runs
                .iter()
                .find(|run| run.is_cursor())
                .map(|run| (run.col, run.row, run.cells)),
        );
        let Some(mounted) = self
            .0
            .mounted
            .get()
            .filter(|m| m.runs.try_with_untracked(|_| ()).is_ok())
        else {
            self.0.pending.replace(Some(surface));
            return;
        };
        let canvas = (self.geometry(), surface.palette.background);
        if mounted.canvas.get_untracked() != canvas {
            mounted.canvas.revise(|value| *value = canvas);
        }
        let strokes = rules(&surface.runs, surface.palette.cursor);
        if mounted.strokes.with_untracked(|old| *old != strokes) {
            mounted.strokes.revise(|value| *value = strokes);
        }
        mounted.runs.revise(|value| *value = surface.runs);
    }

    pub fn geometry(&self) -> Geometry {
        self.0.geometry.get()
    }

    /// Ignore a transient hidden or zero-size layout instead of reflowing
    /// terminal history into the smallest supported grid.
    pub fn measure(&self, width: f64, height: f64) -> io::Result<()> {
        let (cw, ch) = self.geometry().cell_size();
        if !width.is_finite() || !height.is_finite() || width < 2. * cw || height < ch {
            return Ok(());
        }
        self.set_geometry(Geometry::new(
            (width / cw) as u16,
            (height / ch) as u16,
            cw,
            ch,
        ))
    }

    pub fn set_geometry(&self, geometry: Geometry) -> io::Result<()> {
        if self.geometry() == geometry {
            return Ok(());
        }
        if let Some(controller) = &self.0.controller {
            controller.resize(geometry)?;
        }
        self.0.geometry.set(geometry);
        if !self.refresh() {
            if let Some(mounted) = self.0.mounted.get() {
                let _ = mounted.canvas.try_revise(|value| value.0 = geometry);
                let _ = mounted.runs.try_revise(|runs| {
                    for r in runs.iter_mut() {
                        r.geometry = geometry;
                    }
                });
                if let Ok(lines) = mounted
                    .runs
                    .try_with_untracked(|runs| rules(runs, self.0.palette.get().cursor))
                {
                    let _ = mounted.strokes.try_revise(|v| *v = lines);
                }
            }
            if let Some(surface) = self.0.pending.borrow_mut().as_mut() {
                for r in &mut surface.runs {
                    r.geometry = geometry;
                }
            }
        }
        Ok(())
    }

    /// A local logical-pixel point maps to (column, visible row).
    pub fn cell_at(&self, x: f64, y: f64) -> Option<(usize, usize)> {
        if !x.is_finite() || !y.is_finite() || x < 0. || y < 0. {
            return None;
        }
        let (cw, ch) = self.geometry().cell_size();
        let (cols, rows) = self.geometry().size();
        let (col, row) = ((x / cw) as usize, (y / ch) as usize);
        (col < usize::from(cols) && row < usize::from(rows)).then_some((col, row))
    }

    /// Local logical pixels. Add the host's grid origin once before calling
    /// its window IME positioning API. No anchor is returned in scrollback.
    pub fn ime_anchor(&self) -> Option<Rect> {
        let (col, row, cells) = self.0.cursor.get()?;
        let (cw, height) = self.geometry().cell_size();
        let (cols, rows) = self.geometry().size();
        (col < usize::from(cols) && row < usize::from(rows)).then_some(Rect {
            x: col as f64 * cw,
            y: row as f64 * height,
            width: cells as f64 * cw,
            height,
        })
    }

    fn controller(&self) -> io::Result<&Controller> {
        self.0
            .controller
            .as_ref()
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotConnected, "read-only terminal"))
    }

    pub fn focus(&self, active: bool) -> io::Result<()> {
        if self.0.focused.get() == active {
            return Ok(());
        }
        if let Some(c) = &self.0.controller {
            c.focus(active)?;
        }
        self.0.focused.set(active);
        self.refresh();
        Ok(())
    }

    /// Forward an unconsumed logical key. Event kinds are press (1), repeat
    /// (2) and release (3). Do not also commit the same printable key.
    pub fn key(&self, key: &str, modifiers: mouse::Modifiers, event: u8) -> io::Result<()> {
        self.controller()?.key(
            key,
            modifiers.control,
            modifiers.alt,
            modifiers.shift,
            event,
        )
    }

    /// Send only committed text. Preedit remains owned by the host IME.
    pub fn commit(&self, text: &str) -> io::Result<()> {
        self.controller()?.write(text.as_bytes())
    }

    pub fn scroll(&self, lines: i32) -> io::Result<()> {
        self.controller()?.scroll(lines)?;
        self.refresh();
        Ok(())
    }

    pub fn pointer(
        &self,
        x: f64,
        y: f64,
        button: mouse::Button,
        action: mouse::Action,
        modifiers: mouse::Modifiers,
    ) -> io::Result<bool> {
        let Some((column, row)) = self.cell_at(x, y) else {
            return Ok(false);
        };
        self.controller()?.mouse(mouse::Event {
            column,
            row,
            button,
            action,
            modifiers,
        })
    }

    fn record<T>(&self, result: io::Result<T>) {
        if let Err(error) = result {
            self.0.error.replace(Some(error));
        }
    }

    /// Errors from asynchronous Glory focus, pointer or layout callbacks.
    pub fn take_error(&self) -> Option<io::Error> {
        self.0.error.take()
    }
}
