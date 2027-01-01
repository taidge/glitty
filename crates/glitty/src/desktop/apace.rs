//! Native terminal host. Glory maintains the keyed widgets. Apace lays them
//! out and paints directly to the terminal GPU pipeline or to a CPU fallback surface.
use super::*;
use crate::Result;
mod damage;
#[cfg(glitty_d3d11)]
mod direct;
mod grid;
mod input;
mod output;
mod rows;
use crate::settings::Binding;
use glory::{
    apace::Renderer,
    prelude::{each, text, view, *},
};
use std::sync::Arc;
use tao::{
    event::{ElementState, KeyEvent, MouseButton, MouseScrollDelta},
    keyboard::{Key, ModifiersState},
    window::Window,
};

const HEADER: u32 = 42;
const FOOTER: u32 = 26;

#[derive(Clone, PartialEq)]
struct Slot {
    x: u32,
    width: u32,
    label: String,
    class: &'static str,
    id: Option<u64>,
}
impl Slot {
    fn style(&self) -> Style {
        Style::new()
            .position(Position::Absolute)
            .left(Length::Px(self.x as f64))
            .width(Length::Px(self.width as f64))
    }
}
#[derive(PartialEq)]
enum Mode {
    Normal,
    Search,
    Commands,
    Rename,
    Read,
}
enum Drag {
    Divider(u64),
    Tab(u64, u32),
    Select(u64),
}

pub(super) struct Native {
    output: output::Output,
    pub(super) sleep_at: Option<Instant>,
    window: Arc<Window>,
    app: glory::App,
    renderer: rows::Document,
    slots: Cage<Vec<Slot>>,
    footer: Cage<String>,
    overlay: Cage<String>,
    size: (u32, u32, f64),
    theme: Option<Appearance>,
    commands: Vec<Binding>,
    modifiers: ModifiersState,
    mouse: (u32, u32),
    drag: Option<Drag>,
    mode: Mode,
    regex: bool,
    sensitive: bool,
    entry: String,
    index: usize,
    font_size: u8,
    last_click: Option<(Instant, u32, u32, u8)>,
    #[cfg(test)]
    test_stage: u8,
}

impl Native {
    pub(super) fn new(window: Arc<Window>, gpu: bool) -> Result<(Self, Ui)> {
        let output = output::Output::new(&window, gpu)?;
        let mut host = None;
        let app = glory::App::new(|id| {
            let renderer = Renderer::new(id);
            host = Some(renderer.clone());
            renderer
        });
        let renderer = host.unwrap();
        let ui = ui::state(&app);
        let slots = app.scope().cage(Vec::<Slot>::new());
        let footer = app.scope().cage(String::new());
        let overlay = app.scope().cage(String::new());
        let tools = each(slots).key(|s| s.x).partial_eq().children(|entry| {
            let item = entry.value;
            text()
                .class(item.map(|s| s.class.to_owned()))
                .style(item.map(Slot::style))
                .content(item.map(|s| s.label.clone()))
        });
        let visible = app.scope().cage(Vec::<ui::PaneView>::new());
        let panes = each(visible).key(|p| p.id).partial_eq().children(|entry| {
            let p = entry.value;
            view()
                .class(p.map(ui::PaneView::class))
                .style(p.map(ui::PaneView::style))
                .fill(glitty_core::view::viewport_shared(p, |pane| &pane.runs))
        });
        app.mount(
            view().class("desktop").fill((
                view().class("bar").fill(tools),
                view().class("grid").fill(panes),
                text().class("status").content(footer),
                text()
                    .class(
                        overlay.map(|s| if s.is_empty() { "hidden" } else { "panel" }.to_owned()),
                    )
                    .content(overlay),
                text().class("probe").content("0".repeat(100)),
            )),
        )?;
        Ok((
            Self {
                window,
                output,
                sleep_at: None,
                app,
                renderer: rows::Document::new(renderer, ui.panes, visible),
                slots,
                footer,
                overlay,
                size: (0, 0, 0.),
                theme: None,
                commands: vec![],
                modifiers: ModifiersState::empty(),
                mouse: (0, 0),
                drag: None,
                mode: Mode::Normal,
                regex: false,
                sensitive: false,
                entry: String::new(),
                index: 0,
                font_size: 0,
                last_click: None,
                #[cfg(test)]
                test_stage: 0,
            },
            ui,
        ))
    }

    fn stylesheet(&self, d: &Desktop) -> String {
        let (bg, bar, ink, muted, accent) = match d.appearance {
            Appearance::Light => ("fafbfd", "e6eaf0", "172334", "485a73", "087966"),
            Appearance::Forest => ("101d1b", "182925", "dcece3", "acbfb2", "b1df86"),
            Appearance::Dusk => ("1b1929", "242136", "e7e3fb", "b7b2cb", "c4afff"),
            _ => ("10131b", "1a1f2b", "e6edf8", "aab5ca", "72edc2"),
        };
        let family = d
            .settings
            .font_family
            .replace('\\', "\\\\")
            .replace('"', "\\\"");
        let font = self.font_size;
        let height = (f64::from(font) * d.settings.line_height).round();
        format!(
            r#"
        :root{{--font:{font}px;--line:{height}px;--mono:"{family}",Consolas,"DejaVu Sans Mono","Microsoft YaHei",monospace;--mint:#{accent}}}
        html,body,.desktop{{display:block;position:absolute;top:0;left:0;width:100%;height:100%;margin:0;background:#{bg};color:#{ink};font:14px "Segoe UI",sans-serif;overflow:hidden}}
        *{{box-sizing:border-box}}
        .bar,.grid,.status{{position:absolute;display:block;left:0;right:0;overflow:hidden}}
        .bar{{height:{HEADER}px;top:0;background:#{bar}}}
        .tool,.tab,.active,.brand,.close,.active-close{{top:6px;height:36px;font:14px/34px "Segoe UI",sans-serif;white-space:pre;overflow:hidden;color:#{muted};text-align:center}}
        .tab,.active{{text-align:left;padding-left:12px;border-radius:7px 0 0 0}}
        .close,.active-close{{border-radius:0 7px 0 0}}
        .active,.active-close{{background:#{bg};color:#{ink};border-top:2px solid #{accent}}}
        .brand{{color:#{accent};font-weight:600}}
        .grid{{top:{HEADER}px;bottom:{FOOTER}px}}
        .pane{{padding:10px;overflow:hidden}}
        .split{{padding:9px;border:1px solid #{bar}}}
        .split.focused{{border-color:#{accent}}}
        .status{{bottom:0;height:{FOOTER}px;background:#{bar};white-space:pre;color:#{muted};padding-left:12px;font:12px/26px "Segoe UI",sans-serif}}
        .panel{{position:absolute;left:10%;top:54px;width:80%;max-height:76%;background:#{bar};border:1px solid #{accent};color:#{ink};white-space:pre-wrap;overflow:hidden;padding:15px;border-radius:8px;font:14px/23px "Segoe UI",sans-serif}}
        .hidden{{display:none}}
        .probe{{position:absolute;left:0;top:-100px;width:max-content;font:var(--font)/var(--line) var(--mono);white-space:pre}}
        {}"#,
            glitty_core::VIEWPORT_CSS
        )
    }

    pub(super) fn update(&mut self, d: &mut Desktop) -> Result<bool> {
        let size = self.window.inner_size();
        let scale = self.window.scale_factor();
        if size.width == 0 || size.height == 0 || self.window.is_minimized() {
            if self.output.accelerated() {
                let now = Instant::now();
                let deadline = self
                    .sleep_at
                    .get_or_insert_with(|| now + Duration::from_secs(3));
                if now >= *deadline {
                    self.output = output::Output::Sleeping;
                    #[cfg(test)]
                    println!("GLITTY_GPU_RELEASED");
                    self.sleep_at = None;
                }
            }
            return Ok(false);
        }
        self.sleep_at = None;
        if matches!(self.output, output::Output::Sleeping) {
            self.output = output::Output::new(&self.window, true)?;
            d.dirty = true;
        }
        let w = (size.width as f64 / scale).round() as u32;
        let h = (size.height as f64 / scale).round() as u32;
        if self.font_size == 0 || d.font_changed {
            self.font_size = d.settings.font_size;
            self.commands = d.settings.commands()?;
            // Keep the command available in the palette if a custom shortcut wins.
            let key = if self.commands.iter().any(|b| b.2 == "Ctrl+Shift+N") {
                ""
            } else {
                "Ctrl+Shift+N"
            };
            self.commands.push((
                "new-window".into(),
                "New window".into(),
                key.into(),
                "new-window".into(),
            ));
            d.font_changed = false;
            self.theme = None;
        }
        if self.size != (size.width, size.height, scale) || self.theme != Some(d.appearance) {
            self.size = (size.width, size.height, scale);
            self.renderer
                .set_viewport(size.width, size.height, scale as f32)?;
            if self.theme != Some(d.appearance) {
                self.renderer.set_css(&self.stylesheet(d));
                self.theme = Some(d.appearance);
            }
            self.app.settle(glory::App::DEFAULT_SETTLE_PASSES)?;
            self.renderer.paint(&mut anyrender::Scene::new());
            let measured = self.renderer.inspect(|doc| {
                let node = doc.query_selector(".probe").ok()??;
                Some(doc.get_node(node)?.unrounded_layout().size.width as f64 / 100.)
            });
            let cw = measured
                .filter(|w| *w > 2. && *w < 60.)
                .unwrap_or(self.font_size as f64 * 0.6);
            let ch = (self.font_size as f64 * d.settings.line_height).round();
            d.action(Action::Resize(w, h.saturating_sub(HEADER + FOOTER), cw, ch));
        }
        if !d.dirty {
            return Ok(false);
        }
        #[cfg(test)]
        let started = Instant::now();
        d.paint();
        self.toolbar(d, w);
        set_changed(
            self.footer,
            format!(
                "{}     {}     {}     {}     Native · {}",
                d.ui.state.get(),
                d.ui.title.get(),
                d.ui.position.get(),
                d.ui.size.get(),
                self.output.label()
            ),
        );
        if let Some((image, body)) = d.inspection.take() {
            self.mode = Mode::Read;
            self.index = 0;
            self.entry = if image {
                "PNG preview requires Wry".to_string()
            } else {
                body
            };
        }
        if self.mode == Mode::Search && !d.ui.find.get() {
            self.mode = Mode::Normal;
        }
        let panel = if d.pending.is_some() {
            format!(
                "{}\n\nEnter to confirm     Esc to cancel",
                d.ui.warning.get()
            )
        } else {
            match self.mode {
                Mode::Normal => String::new(),
                Mode::Read => {
                    let count = self.entry.lines().count();
                    let page = self.page_lines();
                    self.index = self.index.min(count.saturating_sub(page));
                    let text = self
                        .entry
                        .lines()
                        .skip(self.index)
                        .take(page)
                        .collect::<Vec<_>>()
                        .join("\n");
                    format!(
                        "Lines {}–{} of {count}   ·   PgUp / PgDn   ·   Ctrl+Shift+C to copy   ·   Esc\n{text}",
                        (self.index + 1).min(count),
                        (self.index + page).min(count)
                    )
                }
                Mode::Search => format!(
                    "Find    {}▏     {}\nAlt+R  Regex {}    Alt+C  Match case {}    Enter / Shift+Enter    Esc",
                    self.entry,
                    d.ui.matches.get(),
                    if self.regex { "on" } else { "off" },
                    if self.sensitive { "on" } else { "off" }
                ),
                Mode::Rename => format!("Rename tab    {}▏     Enter to save    Esc", self.entry),
                Mode::Commands => {
                    let matches = self.matches();
                    let selected = self.index.min(matches.len().saturating_sub(1));
                    let mut lines = format!("Commands    {}▏\n", self.entry);
                    for (i, (_, label, key, _)) in matches
                        .into_iter()
                        .enumerate()
                        .skip(selected.saturating_sub(3))
                        .take(8)
                    {
                        lines.push_str(&format!(
                            "\n{}  {label}     {key}",
                            if selected == i { "›" } else { " " }
                        ));
                    }
                    lines
                }
            }
        };
        set_changed(self.overlay, panel);
        self.renderer.cell = d.cell;
        if let Some((x, y)) = d.ui.panes.with(|panes| {
            let pane = panes.iter().find(|p| p.focused)?;
            let cursor = pane.runs.iter().find(|r| r.is_cursor())?;
            Some((
                pane.rect.x as f64 + 10. + cursor.col as f64 * d.cell.0,
                (pane.rect.y + HEADER + 10) as f64 + (cursor.row + 1) as f64 * d.cell.1,
            ))
        }) {
            self.window
                .set_ime_position(tao::dpi::LogicalPosition::new(x, y));
        }
        if self.present()? {
            d.notify("GPU unavailable · switched to CPU");
            let _ = d.proxy.send_event(Message::Wake(d.id));
        }
        #[cfg(test)]
        if crate::bench::comparing() {
            let done = d
                .metrics
                .compare
                .observe(&d.ui, started, self.output.adapter());
            if done {
                let frames = self.output.frames();
                grid::report();
                println!("GLITTY_LAYOUTS {}", self.renderer.stats().layouts);
                println!("GLITTY_PAINTS {}", frames.paints);
                println!("GLITTY_GRID {}", frames.grid);
                println!("GLITTY_REUSE {} {}", frames.partial, frames.scrolls);
            }
            return Ok(done);
        }
        #[cfg(test)]
        return self.test_frame(d);
        #[cfg(not(test))]
        Ok(false)
    }
    pub(super) fn adapter(&self) -> &str {
        self.output.adapter()
    }
    pub(super) fn present(&mut self) -> Result<bool> {
        if self.size.0 == 0 || self.size.1 == 0 || self.window.is_minimized() {
            return Ok(false);
        }
        self.renderer
            .prepare(&self.app, self.output.accelerated())?;
        self.output.present(&self.window, &self.renderer)
    }
    fn page_lines(&self) -> usize {
        let height = self.size.1 as f64 / self.size.2.max(1.);
        ((height * 0.76 - 56.) / 23.).floor().max(1.) as usize
    }
    fn toolbar(&self, d: &Desktop, width: u32) {
        let tabs = d.ui.tabs.get();
        let mut out = Vec::new();
        let mut x = 0;
        let mut add = |width: u32, label: String, class, id| {
            out.push(Slot {
                x,
                width,
                label,
                class,
                id,
            });
            x += width;
        };
        add(50, "›_".into(), "brand", None);
        let free = width.saturating_sub(50 + 40 + 218);
        let count = tabs.len().min((free / 140).max(1) as usize);
        let start = d.active.saturating_sub(count / 2).min(tabs.len() - count);
        let tab_width = 188.min(free / count.max(1) as u32);
        for t in tabs.iter().skip(start).take(count) {
            let label = format!(
                "{}{}",
                if t.locked {
                    "◆ "
                } else if t.exited {
                    "× "
                } else {
                    ""
                },
                t.label
            );
            add(
                tab_width.saturating_sub(28),
                label,
                if t.active { "active" } else { "tab" },
                Some(t.id),
            );
            add(
                28,
                "×".into(),
                if t.active { "active-close" } else { "close" },
                Some(t.id),
            );
        }
        add(40, "＋".into(), "tool", None);
        let mut x = width.saturating_sub(218);
        for (width, label) in [(54, "Split"), (52, "Find"), (80, "Settings"), (32, "…")] {
            out.push(Slot {
                x,
                width,
                label: label.into(),
                class: "tool",
                id: None,
            });
            x += width;
        }
        set_changed(self.slots, out);
    }
    fn matches(&self) -> Vec<&Binding> {
        let words = self.entry.to_lowercase();
        self.commands
            .iter()
            .filter(|(id, label, key, _)| {
                id != "palette"
                    && words
                        .split_whitespace()
                        .all(|word| format!("{label} {key} {id}").to_lowercase().contains(word))
            })
            .collect()
    }
}

#[cfg(test)]
impl Native {
    pub(super) fn draws(&mut self) -> usize {
        self.output.frames().grid
    }
    pub(super) fn resource_id(&mut self) -> usize {
        assert!(self.output.frames().grid > 0);
        self.output.resource_id()
    }
    pub(super) fn test_rebuild(&mut self) -> Result<()> {
        let draws = self.output.frames().grid;
        self.output.simulate_full_atlas();
        assert!(!self.present()?);
        assert_eq!(draws + 1, self.output.frames().grid);
        Ok(())
    }
    fn test_frame(&mut self, d: &mut Desktop) -> Result<bool> {
        let ready = |p: &Pane| {
            p.session
                .frame()
                .iter()
                .any(|r| r.text.contains("GLITTY_RENDER_OK"))
        };
        if d.tabs.is_empty() || !d.tab().panes.values().all(ready) {
            return Ok(false);
        }
        if self.test_stage == 2 {
            return Ok(false);
        }
        if self.test_stage == 0 {
            if std::env::var_os("GLITTY_TEST_GPU_FAILOVER").is_some() {
                if pane_pid(d.pane()).is_none()
                    || !d.ui.panes.with(|v| {
                        v.iter()
                            .any(|p| p.runs.iter().any(|r| r.text.starts_with("pid-")))
                    })
                {
                    return Ok(false);
                }
                assert!(self.renderer.composed());
                let direct = self.output.pixels().to_vec();
                self.renderer.prepare(&self.app, false)?;
                self.output.present(&self.window, &self.renderer)?;
                assert_eq!(direct.len(), self.output.pixels().len());
                let diff = direct
                    .iter()
                    .zip(self.output.pixels())
                    .filter(|(a, b)| a != b)
                    .count();
                assert_eq!(diff, 0, "composed and shaped text disagree");
                assert!(!self.present()?);
            }
            self.test_stage = 1;
            d.action(Action::Split(Axis::Columns));
            assert_eq!(d.tab().panes.len(), 2);
            return Ok(false);
        }
        if d.ui.panes.with(Vec::len) != 2 {
            return Ok(false);
        }
        let (w, h, scale) = self.size;
        let check = |pixels: &[u8], save: bool| -> Result<()> {
            assert_eq!(pixels.len(), w as usize * h as usize * 4);
            if save && std::env::var_os("GLITTY_NATIVE_SNAPSHOT").is_some() {
                let path =
                    Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/glitty-native.png");
                let mut png = png::Encoder::new(std::fs::File::create(path)?, w, h);
                png.set_color(png::ColorType::Rgba);
                png.set_depth(png::BitDepth::Eight);
                png.write_header()?.write_image_data(pixels)?;
            }
            let bright = |left: u32| {
                (left..left + w / 3)
                    .flat_map(|x| {
                        ((54. * scale) as u32..(108. * scale) as u32)
                            .map(move |y| ((y * w + x) * 4) as usize)
                    })
                    .filter(|&i| pixels[i] > 100 && pixels[i + 1] > 100 && pixels[i + 2] > 100)
                    .count()
            };
            println!(
                "Native Apace {w}x{h}, cell {:?}, glyph pixels {} / {}",
                d.cell,
                bright(0),
                bright(w / 2)
            );
            assert!(bright(0) > 50 && bright(w / 2) > 50);
            Ok(())
        };
        check(self.output.pixels(), true)?;
        // A single changed terminal line must render the same pixels as a
        // fresh full repaint. Check the reverse transition to catch trails.
        let before = d.ui.panes.get();
        let mut next = before.clone();
        let run = Arc::make_mut(&mut next[0].runs)
            .iter_mut()
            .find(|r| r.text.contains("GLITTY_RENDER_OK"))
            .unwrap();
        run.text = run.text.replace("GLITTY_RENDER_OK", "GLITTY_123456_OK");
        for panes in [next, before] {
            let count = self.output.frames().partial;
            set_changed(d.ui.panes, panes);
            self.app.settle(glory::App::DEFAULT_SETTLE_PASSES)?;
            assert!(!self.present()?);
            assert_eq!(self.output.frames().partial, count + 1);
            let patch = self.output.pixels().to_vec();
            self.output.frames().invalidate();
            assert!(!self.present()?);
            let diff = patch
                .iter()
                .zip(self.output.pixels())
                .filter(|(a, b)| a != b)
                .count();
            assert_eq!(diff, 0, "partial and full repaint disagree");
        }
        if std::env::var_os("GLITTY_TEST_GPU_FAILOVER").is_some() {
            let draws = self.output.frames().grid;
            assert!(draws > 0);
            let original = self.output.pixels().to_vec();
            self.output.simulate_full_atlas();
            assert!(!self.present()?);
            assert_eq!(self.output.frames().grid, draws + 1, "expected a GPU retry");
            assert!(
                self.output.pixels() == original,
                "atlas recycling changed pixels"
            );
            println!("Testing GPU fallback from {}", self.adapter());
            self.output.simulate_loss();
            assert!(self.present()?);
            assert_eq!(self.adapter(), "CPU (GPU unavailable)");
            assert!(d.tab().panes.values().all(ready));
            check(self.output.pixels(), false)?;
        }
        self.check_search(d);
        self.test_stage = 2;
        d.proxy
            .send_event(Message::Action(Action::Settings))
            .unwrap();
        Ok(false)
    }
}
