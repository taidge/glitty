//! Tab-local split tree. PTYs are stored separately so moving a leaf never
//! clones a process or resets its scrollback.
use glitty_core::Geometry;
use serde::Deserialize;

#[derive(Debug, Clone, Copy, PartialEq, Deserialize, serde::Serialize)]
#[serde(rename_all = "lowercase")]
pub enum Axis {
    Columns,
    Rows,
}

#[derive(Debug, Clone, Copy, PartialEq, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Direction {
    Left,
    Right,
    Up,
    Down,
}

impl Direction {
    fn axis(self) -> Axis {
        match self {
            Self::Left | Self::Right => Axis::Columns,
            _ => Axis::Rows,
        }
    }
    fn positive(self) -> bool {
        matches!(self, Self::Right | Self::Down)
    }
}

#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub w: u32,
    pub h: u32,
}
impl Rect {
    pub fn window(w: u32, h: u32) -> Self {
        Self { x: 0, y: 0, w, h }
    }
    pub fn geometry(self, cell: (f64, f64)) -> Geometry {
        // Both axes have 10px of padding at each edge in style.css.
        Geometry::new(
            (self.w.saturating_sub(20) as f64 / cell.0) as u16,
            (self.h.saturating_sub(20) as f64 / cell.1) as u16,
            cell.0,
            cell.1,
        )
    }
    fn divide(self, axis: Axis, percent: u32) -> [Self; 2] {
        match axis {
            Axis::Columns => {
                let w = self.w * percent / 100;
                [
                    Self { w, ..self },
                    Self {
                        x: self.x + w,
                        w: self.w - w,
                        ..self
                    },
                ]
            }
            Axis::Rows => {
                let h = self.h * percent / 100;
                [
                    Self { h, ..self },
                    Self {
                        y: self.y + h,
                        h: self.h - h,
                        ..self
                    },
                ]
            }
        }
    }
    fn spans(self, axis: Axis) -> (u32, u32, u32, u32) {
        match axis {
            Axis::Columns => (self.x, self.x + self.w, self.y, self.y + self.h),
            Axis::Rows => (self.y, self.y + self.h, self.x, self.x + self.w),
        }
    }
}

#[derive(Clone, Debug, Deserialize, serde::Serialize)]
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
        let mut out = vec![];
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
                for i in 0..2 {
                    children[i].visit(halves[i], out);
                }
            }
        }
    }
    // Every internal node has a unique first leaf of its second subtree.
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
            let total = (end - start).max(1);
            let desired = ((pos.clamp(start, end) - start) * 100 + total / 2) / total;
            let next = desired.clamp(10, 90);
            return std::mem::replace(percent, next) != next;
        }
        let [a, b] = area.divide(*axis, *percent);
        children[0].drag(id, a, x, y) || children[1].drag(id, b, x, y)
    }
    pub fn split(&mut self, id: u64, new_id: u64, axis: Axis) -> bool {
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
            Self::Split { children, .. } => children.iter_mut().any(|c| c.split(id, new_id, axis)),
        }
    }
    pub fn swap(&mut self, a: u64, b: u64) {
        match self {
            Self::Leaf(id) if *id == a => *id = b,
            Self::Leaf(id) if *id == b => *id = a,
            Self::Leaf(_) => (),
            Self::Split { children, .. } => children.iter_mut().for_each(|child| child.swap(a, b)),
        }
    }
    fn first(&self) -> u64 {
        match self {
            Self::Leaf(id) => *id,
            Self::Split { children, .. } => children[0].first(),
        }
    }
    /// Collapse the immediate split and focus its surviving sibling.
    pub fn remove(&mut self, id: u64) -> Option<u64> {
        let Self::Split { children, .. } = self else {
            return None;
        };
        for i in 0..2 {
            if matches!(children[i],Self::Leaf(n) if n==id) {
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
                let touches = if d.positive() { a == end } else { b == start };
                let overlap = hi.min(e).saturating_sub(lo.max(c));
                (touches && overlap > 0 && id != *n).then_some((overlap, *n))
            })
            .max()
            .map(|(_, n)| n)
    }
    fn contains(&self, id: u64) -> bool {
        match self {
            Self::Leaf(i) => *i == id,
            Self::Split { children, .. } => children.iter().any(|c| c.contains(id)),
        }
    }
    /// Move the closest matching divider on the focus path.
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
        *percent = if d.positive() {
            (*percent + 5).min(90)
        } else {
            (*percent - 5).max(10)
        };
        true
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
    fn nested_splits_preserve_pixels_and_focus() {
        let mut tree = Layout::Leaf(1);
        let area = Rect::window(901, 605);
        assert!(tree.split(1, 2, Axis::Columns));
        assert!(tree.split(2, 3, Axis::Rows));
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
    fn nested_drag_only_changes_the_target_split() {
        let mut tree = Layout::Leaf(1);
        let area = Rect::window(1000, 600);
        tree.split(1, 2, Axis::Columns);
        tree.split(2, 3, Axis::Rows);
        tree.split(3, 4, Axis::Columns);
        let mut handles = vec![];
        tree.dividers(area, &mut handles);
        assert_eq!(handles.len(), 3);
        assert!(tree.drag(4, area, 800, 400));
        let panes = tree.place(area);
        assert_eq!(panes[0].1.w, 500);
        assert_eq!(panes[2].1.w, 300);
        assert_eq!(panes[3].1.w, 200);
        assert!(!tree.drag(99, area, 0, 0));
    }
    #[test]
    fn geometry_accounts_for_padding_and_zoom() {
        let area = Rect::window(820, 420);
        assert_eq!(area.geometry((10., 20.)).size(), (80, 20));
        assert_eq!(area.geometry((20., 40.)).size(), (40, 10));
        assert_eq!(Rect::window(2, 3).geometry((10., 20.)).size(), (2, 1));
    }
}
