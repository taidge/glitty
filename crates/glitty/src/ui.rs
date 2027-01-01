use crate::desktop::{Action, Message};
use crate::layout::{Axis, Rect};
use glitty_core::{Run, view::viewport_shared};
use glory::{prelude::*, wry::shell::WindowApp};
use tao::event_loop::EventLoopProxy;

/// Glitty mark, rasterized at window-icon size.
pub fn icon() -> tao::window::Icon {
    let mut rgba = Vec::with_capacity(64 * 64 * 4);
    for y in 0..64 {
        for x in 0..64 {
            let dx = (x as f32 - 31.5).abs();
            let dy = (y as f32 - 31.5).abs();
            let corner = (dx - 18.).max(0.).hypot((dy - 18.).max(0.));
            let edge = (dx / 24.).sqrt() + (dy / 27.).sqrt();
            let mix = ((1.04 - edge) * 18.).clamp(0., 1.);
            for (a, b) in [(20., 114.), (26., 237.), (39., 194.)] {
                rgba.push((a + (b - a) * mix) as u8);
            }
            rgba.push(((14. - corner) * 255.).clamp(0., 255.) as u8);
        }
    }
    tao::window::Icon::from_rgba(rgba, 64, 64).expect("64x64 RGBA icon")
}

#[derive(Clone, PartialEq)]
pub struct Tab {
    pub id: u64,
    pub label: String,
    pub active: bool,
    pub count: usize,
    pub locked: bool,
    pub exited: bool,
    pub powershell: bool,
}

#[derive(Clone, PartialEq)]
pub struct PaneView {
    pub id: u64,
    pub rect: Rect,
    pub focused: bool,
    pub multiple: bool,
    pub report_all: bool,
    pub runs: std::sync::Arc<Vec<Run>>,
    pub suggestion: Option<glitty_core::suggestions::Suggestion>,
}

impl PaneView {
    pub(crate) fn style(&self) -> Style {
        let r = self.rect;
        Style::new()
            .position(Position::Absolute)
            .left(Length::Px(r.x as f64))
            .top(Length::Px(r.y as f64))
            .width(Length::Px(r.w as f64))
            .height(Length::Px(r.h as f64))
    }
    pub(crate) fn class(&self) -> String {
        format!(
            "pane pane-{}{}{}{}",
            self.id,
            if self.focused { " focused" } else { "" },
            if self.multiple { " split" } else { "" },
            if self.report_all { " report-keys" } else { "" }
        )
    }
}
pub struct Ui {
    pub panes: Cage<Vec<PaneView>>,
    pub dividers: Cage<Vec<(u64, Axis, Rect)>>,
    pub find: Cage<bool>,
    pub matches: Cage<String>,
    pub warning: Cage<String>,
    pub tabs: Cage<Vec<Tab>>,
    pub state: Cage<String>,
    pub size: Cage<String>,
    pub position: Cage<String>,
    pub title: Cage<String>,
    pub title_class: Cage<String>,
}

fn control(
    proxy: &EventLoopProxy<Message>,
    action: Action,
    label: &str,
    name: &str,
    class: &str,
) -> impl Widget {
    let proxy = proxy.clone();
    button()
        .class(class.to_owned())
        .label(label.to_owned())
        .name(name.to_owned())
        .on(activate, move |_| {
            let _ = proxy.send_event(Message::Action(action.clone()));
        })
}

pub fn state(app: &glory::App) -> Ui {
    let scope = app.scope();
    Ui {
        panes: scope.cage(vec![]),
        dividers: scope.cage(vec![]),
        find: scope.cage(false),
        matches: scope.cage(String::new()),
        warning: scope.cage(String::new()),
        tabs: scope.cage(vec![]),
        state: scope.cage(String::new()),
        size: scope.cage(String::new()),
        position: scope.cage(String::new()),
        title: scope.cage(String::new()),
        title_class: scope.cage("title".into()),
    }
}

pub fn mount(app: &WindowApp, proxy: EventLoopProxy<Message>) -> crate::Result<Ui> {
    let ui = state(app.app());
    let list_proxy = proxy.clone();
    let tabs = each(ui.tabs)
        .key(|tab| tab.id)
        .partial_eq()
        .children(move |entry| {
            let value = entry.value;
            let id = value.with(|tab| tab.id);
            let proxy = list_proxy.clone();
            view()
                .class(value.map(|tab| {
                    let mut class = format!("tab tab-{}", tab.id);
                    if tab.active {
                        class.push_str(" active");
                    }
                    if tab.powershell {
                        class.push_str(" powershell");
                    }
                    if tab.locked {
                        class.push_str(" locked");
                    }
                    if tab.exited {
                        class.push_str(" exited");
                    }
                    class
                }))
                .fill((
                    button()
                        .class("tabname")
                        .label(value.map(|tab| tab.label.clone()))
                        .on(activate, move |_| {
                            let _ = proxy.send_event(Message::Action(Action::Switch(id)));
                        }),
                    text().class("pane-count").content(value.map(|t| {
                        if t.count > 1 {
                            t.count.to_string()
                        } else {
                            String::new()
                        }
                    })),
                    control(
                        &list_proxy,
                        Action::Close(id),
                        "Close",
                        "Close tab",
                        "close",
                    ),
                ))
        });
    let panes = each(ui.panes).key(|p| p.id).partial_eq().children(|entry| {
        let pane = entry.value;
        view()
            .class(pane.map(PaneView::class))
            .style(pane.map(PaneView::style))
            .fill(viewport_shared(pane, |pane| &pane.runs))
    });
    let dividers = each(ui.dividers)
        .key(|d| d.0)
        .partial_eq()
        .children(|entry| {
            let d = entry.value;
            view()
                .class(d.map(|(id, axis, _)| {
                    format!(
                        "divider handle-{id} {}",
                        if *axis == Axis::Columns {
                            "columns"
                        } else {
                            "rows"
                        }
                    )
                }))
                .style(d.map(|(_, _, r)| {
                    Style::new()
                        .position(Position::Absolute)
                        .left(Length::Px(r.x as f64))
                        .top(Length::Px(r.y as f64))
                        .width(Length::Px(r.w as f64))
                        .height(Length::Px(r.h as f64))
                }))
        });
    let find = view()
        .class(
            ui.find
                .map(|show| if *show { "findbar" } else { "findbar hidden" }.to_string()),
        )
        .fill((
            input().class("query").name("Search scrollback"),
            text().class("count").content(ui.matches),
            button().class("sensitive").name("Match case").label("Aa"),
            button()
                .class("regex")
                .name("Regular expression")
                .label(".*"),
            button().class("older").name("Previous match").label("↑"),
            button().class("newer").name("Next match").label("↓"),
            control(&proxy, Action::EndFind, "×", "End search", "end-find"),
        ));
    let warning = view()
        .class(ui.warning.map(|s| {
            if s.is_empty() {
                "warning hidden"
            } else {
                "warning"
            }
            .to_string()
        }))
        .fill((
            text().class("preview").content(ui.warning),
            control(&proxy, Action::Cancel, "Cancel", "Cancel", "cancel"),
            control(&proxy, Action::Confirm, "Confirm", "Confirm", "confirm"),
        ));
    app.mount(
        view().class("workspace").fill((
            view().class("toolbar").fill((
                button()
                    .class("brand palette")
                    .label("Glitty")
                    .name("Glitty commands"),
                view().class("tabs").fill(tabs),
                view().class("create").fill((
                    control(&proxy, Action::New, "New", "New tab", "new"),
                    button().class("tab-list").label("Tabs").name("List tabs"),
                )),
                view().class("drag-space"),
                view().class("actions").fill((
                    control(
                        &proxy,
                        Action::Split(Axis::Columns),
                        "Split right",
                        "Split right",
                        "split-right",
                    ),
                    control(
                        &proxy,
                        Action::Split(Axis::Rows),
                        "Split down",
                        "Split down",
                        "split-down",
                    ),
                    control(&proxy, Action::Find, "Find", "Search scrollback", "find"),
                    button().class("more").label("More").name("More actions"),
                )),
                view().class("caption").fill((
                    button()
                        .class("minimize")
                        .label("Minimize")
                        .name("Minimize"),
                    button()
                        .class("maximize")
                        .label("Maximize")
                        .name("Maximize"),
                    control(&proxy, Action::Quit, "Close window", "Close window", "quit"),
                )),
            )),
            view().class("surface").fill((panes, dividers)),
            view().class("status").fill((
                text().class("state").content(ui.state),
                text().class(ui.title_class).content(ui.title),
                text().class("position").content(ui.position),
                text().class("size").content(ui.size),
            )),
            find,
            warning,
        )),
    )?;
    Ok(ui)
}
