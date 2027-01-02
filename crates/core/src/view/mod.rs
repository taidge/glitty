//! One borderless Glory grid. The enclosing application owns the terminal,
//! event loop, shortcuts, title, search and clipboard policy.
mod projection;
mod terminal;
pub use projection::{CellPaint, project, project_with};
pub use terminal::{KeyInput, TerminalView};

use crate::Run;
use glory::{
    prelude::*,
    render::NodeId,
    ui::{IntoChildren, View},
};
use std::{hash::Hash, sync::Arc};

/// A measured surface with no chrome. The children can include native
/// background, glyph, annotation, sticky row and scrollbar layers.
pub fn grid(
    node: Cage<Option<NodeId>>,
    class: &'static str,
    style: impl Into<Vary<Style>>,
    measured: impl Fn(f64, f64) + 'static,
    children: impl IntoChildren,
) -> View {
    view()
        .class(class)
        .style(style)
        .node_ref(node)
        .on(resize, move |event| {
            if let Event::Resize { size, .. } = event {
                measured(size.width, size.height);
            }
        })
        .fill(children)
}

/// Immutable row snapshots are their own keys. Reuse unchanged rows without
/// allocating a separate reactive cell for each visible glyph.
pub fn rows<T, W>(items: Cage<Vec<T>>, paint: impl FnMut(T) -> W + 'static) -> impl Widget
where
    T: Clone + Eq + Hash + 'static,
    W: Widget,
{
    each(items).key(Clone::clone).seed(paint)
}

/// The Wry and native fallback hosts keep their cached Arc and their own
/// measured font CSS. Only create owned rows at the Glory list boundary.
pub fn viewport_shared<T: 'static>(
    pane: Cage<T>,
    runs: impl Fn(&T) -> &Arc<Vec<Run>> + 'static,
) -> impl Widget {
    crate::viewport(pane.map(move |p| runs(p).as_ref().clone()))
}

pub(crate) fn run_layer(runs: Vary<Vec<Run>>, embedded: bool) -> impl Widget {
    each(runs)
        .key(|r| (r.row, r.col))
        .partial_eq()
        .children(move |entry| {
            let r = entry.value;
            text()
                .class(r.map(Run::class))
                .style(r.map(move |r| {
                    let style = r.style();
                    if embedded
                        && r.paint
                            .flags
                            .contains(alacritty_terminal::term::cell::Flags::BOLD)
                    {
                        style.font_weight(700.)
                    } else {
                        style
                    }
                }))
                .content(r.map(|r| r.text.clone()))
        })
}

#[cfg(test)]
mod tests;
