//! One cancellable indexer per active search. Positions stay absolute while
//! the PTY scrolls. The UI only merges the portion that was still mutable.
use super::{Listener, Search, Session};
use crate::Display;
use alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    term::search::{RegexIter, RegexSearch},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

const LIMIT: usize = 1_000_000;
// Lexicographic row/column coordinates remain ordered at every supported
// width, including hits crossing the right edge of a 600-column display.
type Position = (usize, usize);
type Hit = (Position, Position);

fn origin(t: &Display) -> usize {
    t.base() + t.history_size()
}
fn key(origin: usize, p: Point) -> Position {
    (origin.saturating_add_signed(p.line.0 as isize), p.column.0)
}
fn point(origin: usize, (row, column): Position) -> Point {
    Point::new(Line((row as i64 - origin as i64) as i32), Column(column))
}

struct Batch {
    epoch: u64,
    revision: u64,
    start: usize,
    hits: Vec<Hit>,
    tail: usize,
    limited: bool,
}

fn scan(
    model: &Mutex<Display>,
    regex: &mut RegexSearch,
    previous: Option<(u64, usize)>,
    stop: &AtomicBool,
) -> Option<Batch> {
    let (mut batch, end) = {
        let t = model.lock().unwrap();
        let epoch = t.scrollback_epoch;
        let origin = origin(&t);
        let first = t.base();
        let start = previous
            .filter(|&(e, _)| e == epoch)
            .map_or(first, |(_, s)| s.max(first));
        // A logical line beginning in history can still wrap into the live screen.
        let tail = key(origin, t.line_search_left(Point::new(Line(0), Column(0)))).0;
        (
            Batch {
                epoch,
                revision: t.revision,
                start,
                hits: vec![],
                tail,
                limited: false,
            },
            origin + t.screen_lines() - 1,
        )
    };
    let mut row = batch.start;
    while row <= end {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        let t = model.lock().unwrap();
        if t.scrollback_epoch != batch.epoch {
            return None;
        }
        let origin = origin(&t);
        row = row.max(t.base());
        if row > end {
            break;
        }
        let start = point(origin, (row, 0));
        let finish = point(origin, ((row + 63).min(end), t.last_column().0));
        let finish = t.line_search_right(finish);
        for range in RegexIter::new(start, finish, Direction::Right, &t.term, regex) {
            if stop.load(Ordering::Relaxed) {
                return None;
            }
            if batch.hits.len() == LIMIT {
                batch.limited = true;
                return Some(batch);
            }
            batch
                .hits
                .push((key(origin, *range.start()), key(origin, *range.end())));
        }
        row = key(origin, finish).0 + 1;
    }
    Some(batch)
}

pub(super) struct Live {
    pattern: String,
    cancel: Arc<AtomicBool>,
    work: mpsc::SyncSender<()>,
    results: mpsc::Receiver<Option<Batch>>,
    revision: u64,
    epoch: u64,
    stable_until: usize,
    hits: VecDeque<Hit>,
    selected: Option<Hit>,
    initial: Option<bool>,
    invalid: bool,
    limited: bool,
}
impl Drop for Live {
    fn drop(&mut self) {
        self.cancel.store(true, Ordering::Release);
    }
}
impl Live {
    fn start(
        model: Arc<Mutex<Display>>,
        listener: Listener,
        pattern: String,
        backward: bool,
    ) -> Self {
        let (work, rx) = mpsc::sync_channel(1);
        let (tx, results) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let query = pattern.clone();
        let revision = model.lock().unwrap().revision;
        std::thread::spawn(move || {
            let Ok(mut regex) = RegexSearch::new(&query) else {
                let _ = tx.send(None);
                listener.notify();
                return;
            };
            let mut previous = None;
            while !stop.load(Ordering::Acquire) {
                let Some(batch) = scan(&model, &mut regex, previous, &stop) else {
                    previous = None;
                    continue;
                };
                previous = Some((batch.epoch, batch.tail));
                if tx.send(Some(batch)).is_err() {
                    break;
                }
                listener.notify();
                if rx.recv().is_err() {
                    break;
                }
            }
        });
        Self {
            pattern,
            cancel,
            work,
            results,
            revision,
            epoch: 0,
            stable_until: 0,
            hits: VecDeque::new(),
            selected: None,
            initial: Some(backward),
            invalid: false,
            limited: false,
        }
    }
    fn navigate(&mut self, t: &mut Display, backward: bool) {
        if self.epoch != t.scrollback_epoch || self.hits.is_empty() {
            return;
        }
        let i = self.selected.and_then(|h| self.hits.binary_search(&h).ok());
        let n = self.hits.len();
        let i = if backward {
            (i.unwrap_or(0) + n - 1) % n
        } else {
            i.map_or(0, |v| (v + 1) % n)
        };
        self.select(t, self.hits[i], true);
    }
    fn select(&mut self, t: &mut Display, hit: Hit, jump: bool) {
        let origin = origin(t);
        if self.epoch != t.scrollback_epoch
            || (self.revision != t.revision && hit.1.0 >= self.stable_until)
            || hit.0 < (t.base(), 0)
            || hit.1 >= (origin + t.screen_lines(), 0)
        {
            return;
        }
        let a = point(origin, hit.0);
        let b = point(origin, hit.1);
        let mut selection = Selection::new(SelectionType::Simple, a, Side::Left);
        selection.update(b, Side::Right);
        t.selection = Some(selection);
        if jump {
            t.scroll_to_point(b);
            t.scroll_to_point(a);
        }
        self.selected = Some(hit);
    }
    pub fn poll(&mut self, t: &mut Display) {
        if self.epoch != t.scrollback_epoch {
            self.epoch = t.scrollback_epoch;
            self.stable_until = t.base();
            self.hits.clear();
            if self.selected.take().is_some() {
                self.initial = Some(true);
            }
            self.limited = false;
        }
        if self.revision != t.revision && !self.limited {
            // Repainting the live grid can invalidate an old hit without
            // moving the viewport. Keep only the immutable history prefix.
            let keep = self
                .hits
                .partition_point(|&(_, (row, _))| row < self.stable_until);
            self.hits.truncate(keep);
            self.revision = t.revision;
            let _ = self.work.try_send(());
        }
        let first = (t.base(), 0);
        let skip = self.hits.partition_point(|h| h.0 < first);
        self.hits.drain(..skip);
        if let Ok(result) = self.results.try_recv() {
            let Some(batch) = result else {
                self.invalid = true;
                self.initial = None;
                return;
            };
            if batch.epoch != self.epoch {
                return;
            }
            let current = batch.revision == t.revision;
            self.stable_until = batch.tail;
            let keep = self.hits.partition_point(|h| h.0 < (batch.start, 0));
            self.hits.truncate(keep);
            self.limited = batch.limited || self.hits.len() + batch.hits.len() > LIMIT;
            self.hits.extend(
                batch
                    .hits
                    .into_iter()
                    .filter(|&(start, (end_row, _))| {
                        start >= first && (current || end_row < batch.tail)
                    })
                    .take(LIMIT - keep),
            );
            if !current && self.hits.is_empty() {
                // The already queued rescan will make the initial choice.
                return;
            }
            if let Some(backward) = self.initial.take() {
                self.navigate(t, backward);
            } else if let Some(hit) = self.selected
                && t.selection.is_none()
                && self.hits.binary_search(&hit).is_ok()
            {
                // ConPTY may clear and repaint the screen after a resize.
                // Restore only a revalidated hit and don't steal the viewport.
                self.select(t, hit, false);
            }
        }
    }
    fn label(&self) -> String {
        if self.invalid {
            return "Invalid pattern".into();
        }
        if self.initial.is_some() {
            return "Searching…".into();
        }
        let i = self
            .selected
            .and_then(|h| self.hits.binary_search(&h).ok())
            .map_or(0, |i| i + 1);
        format!(
            "{i} / {}{}",
            self.hits.len(),
            if self.limited { "+" } else { "" }
        )
    }
    pub fn highlights(&self, t: &Display) -> impl FnMut(Point) -> bool + '_ {
        let origin = origin(t);
        let first = (origin - t.grid().display_offset(), 0);
        let mut i = self.hits.partition_point(|h| h.1 < first);
        let valid = self.epoch == t.scrollback_epoch;
        let current = self.revision == t.revision;
        move |p| {
            let k = key(origin, p);
            while self.hits.get(i).is_some_and(|h| h.1 < k) {
                i += 1;
            }
            valid
                && self.hits.get(i).is_some_and(|&(start, (end_row, _))| {
                    start <= k && (current || end_row < self.stable_until)
                })
        }
    }
}

impl Session {
    pub fn search(&mut self, q: Search<'_>) {
        let Some(pattern) = q.pattern() else {
            self.cancel_search();
            return;
        };
        self.invalidate();
        if q.repeat
            && let Some(search) = &mut self.live
            && search.pattern == pattern
        {
            let mut t = self.terminal.shared.source.0.lock().unwrap();
            search.navigate(&mut t, q.backward);
            self.terminal.shared.replace_frame(&t);
            return;
        }
        {
            let mut t = self.terminal.shared.source.0.lock().unwrap();
            t.selection = None;
            t.navigated = None;
        }
        self.live = Some(Live::start(
            self.terminal.shared.source.0.clone(),
            self.listener.clone(),
            pattern,
            q.backward,
        ));
    }
    pub fn search_label(&self) -> String {
        self.live.as_ref().map(Live::label).unwrap_or_default()
    }
    pub fn cancel_search(&mut self) {
        if self.live.take().is_some() {
            self.invalidate();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::client::fixture;
    use std::time::{Duration, Instant};
    fn search(model: &Arc<Mutex<Display>>, query: &str) -> Live {
        let listener = Listener::new(|| {});
        Live::start(model.clone(), listener, query.to_owned(), true)
    }
    fn wait(model: &Mutex<Display>, s: &mut Live, label: &str) {
        let now = Instant::now();
        loop {
            s.poll(&mut model.lock().unwrap());
            if s.label() == label {
                return;
            }
            assert!(
                now.elapsed() < Duration::from_secs(12),
                "expected {label}, got {}",
                s.label()
            );
            std::thread::sleep(Duration::from_millis(1));
        }
    }
    #[test]
    fn capped_history_100k_while_output_continues() {
        let model = Arc::new(Mutex::new(fixture(100_000)));
        let block = b"payload\r\n".repeat(1000);
        for i in 0..100 {
            if i == 30 || i == 90 {
                model
                    .lock()
                    .unwrap()
                    .process(format!("hit-{i}\r\n").as_bytes());
            }
            model.lock().unwrap().process(&block);
        }
        assert_eq!(model.lock().unwrap().history_size(), 100_000);
        let cancelled = search(&model, "payload");
        let token = cancelled.cancel.clone();
        drop(cancelled);
        assert!(token.load(Ordering::Acquire));
        let mut live = search(&model, "hit-[0-9]+");
        let start = Instant::now();
        let mut writes = 0;
        while live.initial.is_some() || writes < 30 {
            let mut t = model.lock().unwrap();
            t.process(b"extra\r\n");
            live.poll(&mut t);
            writes += 1;
            drop(t);
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(live.label(), "2 / 2");
        {
            let mut t = model.lock().unwrap();
            assert_eq!(t.selection_to_string().as_deref(), Some("hit-90"));
            live.navigate(&mut t, true);
            assert_eq!(t.selection_to_string().as_deref(), Some("hit-30"));
            assert!(t.grid().display_offset() > 69_000);
            t.process(b"hit-101\r\n");
        }
        wait(&model, &mut live, "1 / 3");
        live.navigate(&mut model.lock().unwrap(), true);
        assert_eq!(
            model.lock().unwrap().selection_to_string().as_deref(),
            Some("hit-101")
        );
        for _ in 0..32 {
            model.lock().unwrap().process(&block);
        }
        wait(&model, &mut live, "2 / 2");
        live.navigate(&mut model.lock().unwrap(), true);
        assert_eq!(
            model.lock().unwrap().selection_to_string().as_deref(),
            Some("hit-90")
        );
    }
    #[test]
    fn all_wide_and_wrapped_hits_are_highlighted() {
        let model = Arc::new(Mutex::new(fixture(100)));
        model
            .lock()
            .unwrap()
            .process("中a中a\r\n0123456789012345678901中a".as_bytes());
        let mut live = search(&model, "中a");
        wait(&model, &mut live, "3 / 3");
        let t = model.lock().unwrap();
        assert_eq!(t.selection_to_string().as_deref(), Some("中a"));
        let mut visible = live.highlights(&t);
        for (r, c, yes) in [
            (0, 0, true),
            (0, 2, true),
            (0, 3, true),
            (0, 6, false),
            (1, 22, true),
            (2, 0, true),
        ] {
            assert_eq!(visible(Point::new(Line(r), Column(c))), yes);
        }
        drop(t);
        wait(&model, &mut search(&model, "["), "Invalid pattern");
        wait(&model, &mut search(&model, "missing"), "0 / 0");
    }

    #[test]
    fn right_edge_and_next_row_have_distinct_ordered_selections() {
        for width in [500, 512, 513, 600] {
            let mut display = Display::new(3, width, 10, mpsc::sync_channel(4).0);
            let last = usize::from(width) - 1;
            display.process(format!("{}x\r\ny", ".".repeat(last)).as_bytes());
            let model = Arc::new(Mutex::new(display));
            let mut live = search(&model, "[xy]");
            wait(&model, &mut live, "2 / 2");
            let mut t = model.lock().unwrap();
            assert_eq!(live.hits[0], ((0, last), (0, last)));
            assert_eq!(live.hits[1], ((1, 0), (1, 0)));
            assert_eq!(t.selection_to_string().as_deref(), Some("y"));
            live.navigate(&mut t, true);
            assert_eq!(t.selection_to_string().as_deref(), Some("x"));
        }
    }

    #[test]
    fn stale_results_cannot_select_or_highlight_a_repainted_grid() {
        let mut display = fixture(30);
        display.process(b"hit");
        let model = Arc::new(Mutex::new(display));
        let mut live = search(&model, "hit");
        wait(&model, &mut live, "1 / 1");
        {
            let mut display = model.lock().unwrap();
            display.process(b"\rnew");
            assert!(!live.highlights(&display)(Point::new(Line(0), Column(0))));
            display.process(b"\x1b[2J\x1b[Hnew");
            display.selection = None;
            live.navigate(&mut display, false);
            assert!(display.selection.is_none());
        }
        wait(&model, &mut live, "0 / 0");
    }

    #[test]
    fn no_column_aliases_beyond_512_and_reflow_restarts_the_scan() {
        let mut display = Display::new(3, 600, 40, mpsc::sync_channel(4).0);
        display
            .process(format!("{}hit\r\nhit\r\n{}hit", "a".repeat(512), "b".repeat(598)).as_bytes());
        assert_eq!(display.columns(), 600);
        let model = Arc::new(Mutex::new(display));
        let mut live = search(&model, "hit");
        wait(&model, &mut live, "3 / 3");
        {
            let mut t = model.lock().unwrap();
            assert_eq!(live.hits[0].0, (0, 512));
            assert_eq!(live.hits[1].0, (1, 0));
            assert_eq!(live.hits[2], ((2, 598), (3, 0)));
            assert_eq!(t.selection_to_string().as_deref(), Some("hit"));
            live.navigate(&mut t, true);
            assert_eq!(live.selected, Some(live.hits[1]));
            t.update(crate::Control::Resize(crate::size(4, 300)));
            live.poll(&mut t);
        }
        wait(&model, &mut live, "3 / 3");
        let t = model.lock().unwrap();
        assert_eq!(t.selection_to_string().as_deref(), Some("hit"));
        assert!(live.hits.iter().all(|&(_, (_, col))| col < 300));
    }
}
