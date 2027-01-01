//! Command decorations projected from immutable Alacritty frames.
use super::{Frame, marks::Mark};

use std::ops::Range;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Settings {
    pub gutter: bool,
    pub ruler: bool,
    pub guide: bool,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            gutter: true,
            ruler: true,
            guide: true,
        }
    }
}

impl Settings {
    pub fn visibility(self) -> &'static str {
        match (self.gutter, self.ruler) {
            (true, true) => "both",
            (true, false) => "gutter",
            (false, true) => "overviewRuler",
            (false, false) => "never",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Status {
    Prompt,
    Running,
    Success,
    Failure,
}

impl Status {
    fn of(mark: &Mark) -> Self {
        match mark.exit {
            Some(0) => Self::Success,
            Some(_) => Self::Failure,
            None if mark.executed.is_some() && mark.end.is_none() => Self::Running,
            None => Self::Prompt,
        }
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct Projection {
    /// Sorted, relative viewport rows.
    pub gutter: Vec<(usize, Status)>,
    /// Visible command ranges, relative to the viewport, exclusive end.
    pub guides: Vec<Range<usize>>,
    /// Ruler coordinates in logical pixels from the first grid row.
    pub height: usize,
    pub tick_height: usize,
    pub ticks: Vec<(usize, Status)>,
    pub navigation: Option<usize>,
}

impl Projection {
    pub fn guide_at(&self, row: usize) -> Option<Range<usize>> {
        let end = self.guides.partition_point(|guide| guide.start <= row);
        let guide = self.guides.get(end.checked_sub(1)?)?;
        guide.contains(&row).then(|| guide.clone())
    }
}

impl Frame {
    pub fn decorations(
        &self,
        settings: Settings,
        row_height: f64,
        navigation: Option<usize>,
    ) -> Projection {
        let mut result = Projection::default();
        let rows = self.lines.len();
        if self.alternate || rows == 0 {
            return result;
        }
        let top = self.top.max(self.base);
        if settings.gutter || settings.guide {
            // Only the preceding prompt can own output crossing the top.
            // Avoid traversing older commands when the ruler is disabled.
            let first = self.marks.partition_point(|mark| mark.row < top);
            let first = first.saturating_sub(usize::from(settings.guide));
            for mark in &self.marks[first..] {
                let start = mark.row.saturating_sub(top);
                if start >= rows {
                    break;
                }
                if settings.gutter && mark.row >= top {
                    result.gutter.push((start, Status::of(mark)));
                }
                if settings.guide
                    && mark.row >= self.base
                    && let (Some(executed), Some(end)) = (mark.executed, mark.end)
                    && (mark.row..=end).contains(&executed)
                    && end - mark.row <= 200
                {
                    let stop = end.saturating_sub(top).min(rows);
                    if start < stop {
                        result.guides.push(start..stop);
                    }
                }
            }
        }

        let pixels = (row_height * rows as f64).round();
        if !settings.ruler || !pixels.is_finite() || pixels < 1. {
            return result;
        }
        // The scrollback offset counts rows below this viewport. Together
        // with the retained history above it this yields a stable scale.
        let total = (top - self.base)
            .saturating_add(rows)
            .saturating_add(self.scrollback);
        let height = pixels as usize;
        let tick = ((pixels / total as f64).clamp(6., 12.).round() as usize).min(height);
        result.height = height;
        result.tick_height = tick;
        let y = |row: usize| {
            let line = row.checked_sub(self.base)?;
            if line >= total {
                return None;
            }
            let center = (height - 1) as f64 * line as f64 / total as f64;
            Some(((center - tick as f64 / 2.).round() as usize).min(height - tick))
        };
        result.navigation = navigation.and_then(y);

        // One lane for failures and one for the remaining statuses. Visit
        // newest first so a live prompt wins over overlapping older ticks.
        let mut next = [height; 2];
        for mark in self.marks.iter().rev() {
            let Some(start) = y(mark.row) else { continue };
            let status = Status::of(mark);
            let lane = usize::from(status == Status::Failure);
            if start + tick <= next[lane] {
                result.ticks.push((start, status));
                next[lane] = start;
            }
        }
        result.ticks.reverse();
        result
    }
}

#[cfg(test)]
#[path = "decorations_tests.rs"]
mod tests;
