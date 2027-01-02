//! Absolute directory transitions for retained shell output. This index is
//! not tied to prompts: shells may send only OSC 7 and nothing else.
use crate::{Directory, buffer::row_at, cwd::ReportedDirectory, marks::Reflow};
use alacritty_terminal::{Grid, grid::Dimensions, term::cell::Cell};
use std::collections::VecDeque;

trait Track: Clone + Eq + 'static {
    fn launch() -> &'static Self;
    fn unavailable() -> Self;
}

impl Track for Directory {
    fn launch() -> &'static Self {
        static LAUNCH: Directory = Directory::Launch;
        &LAUNCH
    }
    fn unavailable() -> Self {
        Directory::Unavailable
    }
}

impl Track for ReportedDirectory {
    fn launch() -> &'static Self {
        static LAUNCH: ReportedDirectory = ReportedDirectory::Launch;
        &LAUNCH
    }
    fn unavailable() -> Self {
        ReportedDirectory::Unavailable
    }
}

#[derive(Clone)]
struct Runs<T> {
    // Inclusive starts. The last run also covers future output. At most one
    // entry per retained row, plus one immediately after the cursor line.
    runs: VecDeque<(usize, T)>,
}

impl<T> Default for Runs<T> {
    fn default() -> Self {
        Self {
            runs: VecDeque::new(),
        }
    }
}

impl<T: Track> Runs<T> {
    fn current(&self) -> &T {
        self.runs.back().map_or(T::launch(), |(_, dir)| dir)
    }

    fn at(&self, row: usize) -> T {
        let end = self.runs.partition_point(|(start, _)| *start <= row);
        if end == 0 {
            T::launch().clone()
        } else {
            self.runs[end - 1].1.clone()
        }
    }

    fn append(&mut self, row: usize, dir: T) {
        if *self.current() != dir {
            self.runs.push_back((row, dir));
        }
    }

    fn clear(&mut self, base: usize) {
        let dir = self.current().clone();
        self.runs.clear();
        self.append(base, dir);
    }

    /// Keep the directory in effect at the new first row, even if its
    /// original OSC announcement just fell off the back of the terminal.
    fn trim(&mut self, base: usize) {
        while self.runs.get(1).is_some_and(|(row, _)| *row <= base) {
            self.runs.pop_front();
        }
        if let Some((start, _)) = self.runs.front_mut() {
            *start = (*start).max(base);
        }
    }

    fn mixed(&self, base: usize) -> bool {
        self.runs.len() > 1 || self.runs.front().is_some_and(|(start, _)| *start > base)
    }

    fn observe(&mut self, grid: &Grid<Cell>, base: usize, dir: T) {
        let row = base + grid.history_size() + grid.cursor.point.line.0 as usize;
        if self.runs.back().is_none_or(|(last, _)| *last <= row) && *self.current() == dir {
            return;
        }
        // A notification after printed text must not retarget that text.
        // A cursor moved backwards can also leave real rows below it. Keep
        // the provenance of those rows and bind empty rows to the new cwd.
        let end = base + grid.total_lines();
        let mut retained = Vec::new();
        for r in row..end {
            if !row_at(grid, base, r).is_clear() {
                retained.push((r, self.at(r)));
            }
        }
        self.runs
            .truncate(self.runs.partition_point(|(start, _)| *start < row));
        let mut next = row;
        for (r, old) in retained {
            if next < r {
                self.append(next, dir.clone());
            }
            self.append(r, old);
            next = r + 1;
        }
        self.append(next, dir);
    }

    /// A shorter grid may discard rows below the cursor, including the
    /// final transition. Never let a later scroll resurrect that metadata.
    fn truncate(&mut self, end: usize) {
        if self.runs.back().is_some_and(|(start, _)| *start > end) {
            let current = self.current().clone();
            self.runs
                .truncate(self.runs.partition_point(|(row, _)| *row < end));
            self.append(end, current);
        }
    }

    fn reflow(&mut self, grid: &Grid<Cell>, base: usize, old: &Reflow, new: &Reflow) {
        let mut mapped = Self::default();
        let end = base + grid.total_lines();
        for row in base..end {
            // Map backwards so newly wrapped rows inherit the correct hard
            // line's directory. Unmatched nonempty rows may be fragments of
            // evicted lines. Do not guess a newer shell directory for them.
            let dir = match new.translate(old, row, 0) {
                Some((original, _)) => self.at(original),
                None if row_at(grid, base, row).is_clear() => self.current().clone(),
                None => T::unavailable(),
            };
            mapped.append(row, dir);
        }
        mapped.append(end, self.current().clone());
        *self = mapped;
    }
}

#[derive(Clone, Default)]
pub(super) struct Directories {
    local: Runs<Directory>,
    reported: Runs<ReportedDirectory>,
}

impl Directories {
    pub(super) fn current(&self) -> &Directory {
        self.local.current()
    }

    pub(super) fn current_reported(&self) -> &ReportedDirectory {
        self.reported.current()
    }

    pub(super) fn at(&self, row: usize) -> Directory {
        self.local.at(row)
    }

    pub(super) fn reported_at(&self, row: usize) -> ReportedDirectory {
        self.reported.at(row)
    }

    pub(super) fn clear(&mut self, base: usize) {
        self.local.clear(base);
        self.reported.clear(base);
    }

    pub(super) fn trim(&mut self, base: usize) {
        self.local.trim(base);
        self.reported.trim(base);
    }

    pub(super) fn mixed(&self, base: usize) -> bool {
        self.local.mixed(base) || self.reported.mixed(base)
    }

    pub(super) fn observe(
        &mut self,
        grid: &Grid<Cell>,
        base: usize,
        dir: Directory,
        reported: ReportedDirectory,
    ) {
        self.local.observe(grid, base, dir);
        self.reported.observe(grid, base, reported);
    }

    pub(super) fn truncate(&mut self, end: usize) {
        self.local.truncate(end);
        self.reported.truncate(end);
    }

    pub(super) fn reflow(&mut self, grid: &Grid<Cell>, base: usize, old: &Reflow, new: &Reflow) {
        self.local.reflow(grid, base, old, new);
        self.reported.reflow(grid, base, old, new);
    }
}

#[cfg(test)]
#[path = "directory_tests.rs"]
mod tests;
