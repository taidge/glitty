//! Tab-local binary split tree. Sessions are stored separately by leaf ID so
//! splitting, swapping or migrating a pane never clones a PTY or scrollback.
use crate::Geometry;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    Columns,
    Rows,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Deserialize, Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    pub fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Columns,
            Self::Up | Self::Down => Axis::Rows,
        }
    }

    pub fn is_positive(self) -> bool {
        matches!(self, Self::Right | Self::Down)
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash, Deserialize, Serialize)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}

fn normalize_cell(cell: (f64, f64)) -> (f64, f64) {
    let cw = if cell.0.is_finite() {
        cell.0.clamp(1., 100.)
    } else {
        1.
    };
    let ch = if cell.1.is_finite() {
        cell.1.clamp(1., 160.)
    } else {
        1.
    };
    (cw, ch)
}

impl Rect {
    pub fn window(w: u32, h: u32) -> Self {
        Self { x: 0, y: 0, w, h }
    }

    /// Compute terminal grid dimensions after subtracting symmetric horizontal
    /// and vertical edge padding (`inset_x` on left/right, `inset_y` on top/bottom).
    pub fn geometry_inset(self, cell: (f64, f64), inset_x: u32, inset_y: u32) -> Geometry {
        let (cw, ch) = normalize_cell(cell);
        let pad_w = inset_x.saturating_mul(2);
        let pad_h = inset_y.saturating_mul(2);
        Geometry::new(
            (self.w.saturating_sub(pad_w) as f64 / cw) as u16,
            (self.h.saturating_sub(pad_h) as f64 / ch) as u16,
            cw,
            ch,
        )
    }

    /// Compute terminal grid dimensions using the standard 10px pane edge padding.
    pub fn geometry(self, cell: (f64, f64)) -> Geometry {
        self.geometry_inset(cell, 10, 10)
    }

    fn divide(self, axis: Axis, percent: u32) -> [Self; 2] {
        let pct = u64::from(percent.clamp(10, 90));
        match axis {
            Axis::Columns => {
                let w = (u64::from(self.w) * pct / 100) as u32;
                [
                    Self { w, ..self },
                    Self {
                        x: self.x.saturating_add(w),
                        w: self.w - w,
                        ..self
                    },
                ]
            }
            Axis::Rows => {
                let h = (u64::from(self.h) * pct / 100) as u32;
                [
                    Self { h, ..self },
                    Self {
                        y: self.y.saturating_add(h),
                        h: self.h - h,
                        ..self
                    },
                ]
            }
        }
    }

    fn spans(self, axis: Axis) -> (u32, u32, u32, u32) {
        match axis {
            Axis::Columns => (
                self.x,
                self.x.saturating_add(self.w),
                self.y,
                self.y.saturating_add(self.h),
            ),
            Axis::Rows => (
                self.y,
                self.y.saturating_add(self.h),
                self.x,
                self.x.saturating_add(self.w),
            ),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub enum Layout {
    Leaf(u64),
    Split {
        axis: Axis,
        percent: u32,
        children: Box<[Layout; 2]>,
    },
}

impl Layout {
    pub fn place(&self, area: Rect) -> Vec<(u64, Rect)> {
        let mut out = Vec::new();
        self.visit(area, &mut out);
        out
    }

    fn visit(&self, area: Rect, out: &mut Vec<(u64, Rect)>) {
        match self {
            Self::Leaf(id) => out.push((*id, area)),
            Self::Split {
                axis,
                percent,
                children,
            } => {
                let halves = area.divide(*axis, *percent);
                children[0].visit(halves[0], out);
                children[1].visit(halves[1], out);
            }
        }
    }

    /// Collect all leaf IDs in visual traversal order.
    pub fn pane_ids(&self) -> Vec<u64> {
        let mut ids = Vec::new();
        self.collect_ids(&mut ids);
        ids
    }

    fn collect_ids(&self, out: &mut Vec<u64>) {
        match self {
            Self::Leaf(id) => out.push(*id),
            Self::Split { children, .. } => {
                children[0].collect_ids(out);
                children[1].collect_ids(out);
            }
        }
    }

    /// Nesting depth of the split tree (`0` for a single leaf).
    pub fn depth(&self) -> usize {
        match self {
            Self::Leaf(_) => 0,
            Self::Split { children, .. } => children[0]
                .depth()
                .max(children[1].depth())
                .saturating_add(1),
        }
    }

    /// Check whether every leaf placed inside `area` meets `(min_cols, min_rows)`
    /// without relying on `Geometry::new`'s minimum `(2, 1)` clamping.
    pub fn fits_with_inset(
        &self,
        area: Rect,
        cell: (f64, f64),
        inset: (u32, u32),
        min_cols: u16,
        min_rows: u16,
    ) -> bool {
        let (cw, ch) = normalize_cell(cell);
        let pad_w = inset.0.saturating_mul(2);
        let pad_h = inset.1.saturating_mul(2);
        self.place(area).into_iter().all(|(_, rect)| {
            let cols = (rect.w.saturating_sub(pad_w) as f64 / cw) as usize;
            let rows = (rect.h.saturating_sub(pad_h) as f64 / ch) as usize;
            cols >= usize::from(min_cols) && rows >= usize::from(min_rows)
        })
    }

    /// Validate nesting depth (`<= max_depth`), divider percentages (`10..=90`),
    /// and unique leaf IDs, returning the set of leaf IDs on success.
    pub fn validate(&self, max_depth: usize) -> Result<BTreeSet<u64>, &'static str> {
        fn walk(
            node: &Layout,
            ids: &mut BTreeSet<u64>,
            depth: usize,
            max_depth: usize,
        ) -> Result<(), &'static str> {
            if depth > max_depth {
                return Err("Layout nesting exceeds maximum depth");
            }
            match node {
                Layout::Leaf(id) if ids.insert(*id) => Ok(()),
                Layout::Split {
                    percent, children, ..
                } if (10..=90).contains(percent) => {
                    walk(&children[0], ids, depth.saturating_add(1), max_depth)?;
                    walk(&children[1], ids, depth.saturating_add(1), max_depth)
                }
                _ => Err("Invalid divider or duplicate pane"),
            }
        }
        let mut ids = BTreeSet::new();
        walk(self, &mut ids, 0, max_depth)?;
        Ok(ids)
    }

    /// Every internal node is uniquely identified by the first leaf of its second subtree.
    pub fn dividers(&self, area: Rect, out: &mut Vec<(u64, Axis, Rect)>) {
        if let Self::Split {
            axis,
            percent,
            children,
        } = self
        {
            let [left, right] = area.divide(*axis, *percent);
            let rect = match axis {
                Axis::Columns => Rect {
                    x: right.x.saturating_sub(4),
                    w: 8,
                    ..area
                },
                Axis::Rows => Rect {
                    y: right.y.saturating_sub(4),
                    h: 8,
                    ..area
                },
            };
            out.push((children[1].first(), *axis, rect));
            children[0].dividers(left, out);
            children[1].dividers(right, out);
        }
    }

    pub fn drag(&mut self, id: u64, area: Rect, x: u32, y: u32) -> bool {
        if !self.contains(id) {
            return false;
        }
        self.drag_inner(id, area, x, y)
    }

    fn drag_inner(&mut self, id: u64, area: Rect, x: u32, y: u32) -> bool {
        let Self::Split {
            axis,
            percent,
            children,
        } = self
        else {
            return false;
        };
        if children[1].first() == id {
            let (start, end, _, _) = area.spans(*axis);
            let pos = if *axis == Axis::Columns { x } else { y };
            let total = u64::from(end.saturating_sub(start).max(1));
            let offset = u64::from(pos.clamp(start, end) - start);
            let desired = ((offset * 100 + total / 2) / total) as u32;
            let next = desired.clamp(10, 90);
            return std::mem::replace(percent, next) != next;
        }
        let [a, b] = area.divide(*axis, *percent);
        children[0].drag_inner(id, a, x, y) || children[1].drag_inner(id, b, x, y)
    }

    /// Split leaf `id` into `[id, new_id]` along `axis`. Rejects duplicate `new_id`.
    pub fn split(&mut self, id: u64, new_id: u64, axis: Axis) -> bool {
        if self.contains(new_id) {
            return false;
        }
        self.split_inner(id, new_id, axis)
    }

    fn split_inner(&mut self, id: u64, new_id: u64, axis: Axis) -> bool {
        match self {
            Self::Leaf(i) if *i == id => {
                *self = Self::Split {
                    axis,
                    percent: 50,
                    children: Box::new([Self::Leaf(id), Self::Leaf(new_id)]),
                };
                true
            }
            Self::Leaf(_) => false,
            Self::Split { children, .. } => {
                children.iter_mut().any(|c| c.split_inner(id, new_id, axis))
            }
        }
    }

    pub fn swap(&mut self, a: u64, b: u64) {
        if a == b || !self.contains(a) || !self.contains(b) {
            return;
        }
        self.swap_inner(a, b);
    }

    fn swap_inner(&mut self, a: u64, b: u64) {
        match self {
            Self::Leaf(id) if *id == a => *id = b,
            Self::Leaf(id) if *id == b => *id = a,
            Self::Leaf(_) => (),
            Self::Split { children, .. } => {
                children.iter_mut().for_each(|child| child.swap_inner(a, b))
            }
        }
    }

    fn first(&self) -> u64 {
        match self {
            Self::Leaf(id) => *id,
            Self::Split { children, .. } => children[0].first(),
        }
    }

    /// Collapse the immediate split containing leaf `id` and return the first
    /// surviving leaf of its sibling subtree.
    pub fn remove(&mut self, id: u64) -> Option<u64> {
        let Self::Split { children, .. } = self else {
            return None;
        };
        for i in 0..2 {
            if matches!(children[i], Self::Leaf(n) if n == id) {
                *self = std::mem::replace(&mut children[1 - i], Self::Leaf(0));
                return Some(self.first());
            }
        }
        children.iter_mut().find_map(|c| c.remove(id))
    }

    pub fn neighbor(&self, id: u64, d: Direction, area: Rect) -> Option<u64> {
        let panes = self.place(area);
        let (_, origin) = panes.iter().find(|(n, _)| *n == id)?;
        let (start, end, lo, hi) = origin.spans(d.axis());
        panes
            .iter()
            .filter_map(|(n, rect)| {
                let (a, b, c, e) = rect.spans(d.axis());
                let touches = if d.is_positive() {
                    a == end
                } else {
                    b == start
                };
                let overlap = hi.min(e).saturating_sub(lo.max(c));
                (touches && overlap > 0 && id != *n).then_some((overlap, *n))
            })
            .max()
            .map(|(_, n)| n)
    }

    pub fn contains(&self, id: u64) -> bool {
        match self {
            Self::Leaf(i) => *i == id,
            Self::Split { children, .. } => children.iter().any(|c| c.contains(id)),
        }
    }

    /// Move the closest matching divider on the focus path by 5 percentage points.
    pub fn adjust(&mut self, id: u64, d: Direction) -> bool {
        let Self::Split {
            axis,
            percent,
            children,
        } = self
        else {
            return false;
        };
        let Some(child) = children.iter_mut().find(|c| c.contains(id)) else {
            return false;
        };
        if child.adjust(id, d) {
            return true;
        }
        if *axis != d.axis() {
            return false;
        }
        let next = if d.is_positive() {
            percent.saturating_add(5).clamp(10, 90)
        } else {
            percent.saturating_sub(5).clamp(10, 90)
        };
        std::mem::replace(percent, next) != next
    }

    pub fn balance(&mut self) {
        if let Self::Split {
            percent, children, ..
        } = self
        {
            *percent = 50;
            for child in children.iter_mut() {
                child.balance();
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn nested_splits_preserve_pixels_focus_and_invariants() {
        let mut tree = Layout::Leaf(1);
        let area = Rect::window(901, 605);
        assert!(!tree.split(1, 1, Axis::Columns));
        assert!(tree.split(1, 2, Axis::Columns));
        assert!(!tree.split(2, 1, Axis::Rows));
        assert!(tree.split(2, 3, Axis::Rows));
        assert_eq!(tree.depth(), 2);
        assert_eq!(tree.pane_ids(), vec![1, 2, 3]);
        assert_eq!(tree.validate(16).unwrap().len(), 3);
        assert!(tree.validate(1).is_err());

        // Swapping with a missing ID must leave the tree untouched instead of corrupting a leaf.
        let before = tree.clone();
        tree.swap(1, 999);
        assert_eq!(tree, before);

        assert_eq!(
            tree.place(area).iter().map(|(_, r)| r.w * r.h).sum::<u32>(),
            901 * 605
        );
        assert_eq!(tree.neighbor(3, Direction::Left, area), Some(1));
        assert_eq!(tree.neighbor(2, Direction::Down, area), Some(3));
        assert_eq!(tree.neighbor(2, Direction::Right, area), None);
        assert!(tree.adjust(3, Direction::Right));
        assert_eq!(tree.place(area)[0].1.w, 495);
        tree.balance();
        assert_eq!(tree.place(area)[0].1.w, 450);
        assert_eq!(tree.remove(2), Some(3));
        assert_eq!(tree.remove(3), Some(1));
        assert_eq!(tree.place(area), vec![(1, area)]);
    }

    #[test]
    fn nested_drag_handles_large_coordinates_without_overflow() {
        let mut tree = Layout::Leaf(1);
        let area = Rect::window(1000, 600);
        tree.split(1, 2, Axis::Columns);
        tree.split(2, 3, Axis::Rows);
        tree.split(3, 4, Axis::Columns);
        let mut handles = Vec::new();
        tree.dividers(area, &mut handles);
        assert_eq!(handles.len(), 3);
        assert!(tree.drag(4, area, 800, 400));
        let panes = tree.place(area);
        assert_eq!(panes[0].1.w, 500);
        assert_eq!(panes[2].1.w, 300);
        assert_eq!(panes[3].1.w, 200);
        assert!(!tree.drag(99, area, 0, 0));

        // Large u32 coordinates (> u32::MAX / 100) must never overflow multiplication.
        let huge = Rect::window(100_000_000, 50_000_000);
        let mut pair = Layout::Leaf(10);
        pair.split(10, 20, Axis::Columns);
        assert!(pair.drag(20, huge, 75_000_000, 0));
        assert_eq!(pair.place(huge)[0].1.w, 75_000_000);
    }

    #[test]
    fn geometry_supports_custom_inset_and_fits_thresholds() {
        let area = Rect::window(820, 420);
        assert_eq!(area.geometry((10., 20.)).size(), (80, 20));
        assert_eq!(area.geometry_inset((10., 20.), 0, 0).size(), (82, 21));
        assert_eq!(Rect::window(2, 3).geometry((10., 20.)).size(), (2, 1));
        let mut tree = Layout::Leaf(1);
        tree.split(1, 2, Axis::Columns);
        assert!(tree.fits_with_inset(area, (10., 20.), (10, 10), 12, 3));
        assert!(!tree.fits_with_inset(Rect::window(200, 80), (10., 20.), (10, 10), 12, 3));
        assert_eq!(Rect::window(100, 100).geometry((0., 0.)).size(), (80, 80));
        assert!(!Layout::Leaf(1).fits_with_inset(Rect::window(25, 25), (0., 0.), (10, 10), 12, 3));
        assert!(!Layout::Leaf(1).fits_with_inset(Rect::window(0, 0), (10., 20.), (10, 10), 2, 1));

        // Unvalidated deserialized percentages never underflow or overflow in `adjust`.
        let mut low = Layout::Split {
            axis: Axis::Columns,
            percent: 3,
            children: Box::new([Layout::Leaf(1), Layout::Leaf(2)]),
        };
        assert!(low.adjust(1, Direction::Left));
        assert_eq!(low.validate(16).unwrap().len(), 2);
        let mut high = Layout::Split {
            axis: Axis::Columns,
            percent: u32::MAX,
            children: Box::new([Layout::Leaf(1), Layout::Leaf(2)]),
        };
        assert!(high.adjust(1, Direction::Right));
        assert_eq!(high.validate(16).unwrap().len(), 2);
    }
}
