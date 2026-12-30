//! One cancellable indexer per active search. Positions stay absolute while
//! the PTY scrolls. The UI only merges the portion that was still mutable.
use super::{Listener, Model, Search, Session};
use alacritty_terminal::{
    event::{Event, EventListener},
    grid::Dimensions,
    index::{Column, Direction, Line, Point, Side},
    selection::{Selection, SelectionType},
    sync::FairMutex,
    term::search::{RegexIter, RegexSearch},
};
use std::{
    collections::VecDeque,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
};

const LIMIT: usize = 1_000_000;
const STRIDE: i64 = 512; // Geometry caps columns at 500.
type Hit = (i64, i64);
fn key(origin: i64, p: Point) -> i64 {
    (origin + i64::from(p.line.0)) * STRIDE + p.column.0 as i64
}
fn point(origin: i64, k: i64) -> Point {
    Point::new(
        Line((k.div_euclid(STRIDE) - origin) as i32),
        Column(k.rem_euclid(STRIDE) as usize),
    )
}

struct Batch {
    epoch: u64,
    start: i64,
    hits: Vec<Hit>,
    tail: i64,
    limited: bool,
}

fn scan(
    model: &FairMutex<Model>,
    regex: &mut RegexSearch,
    previous: Option<(u64, i64)>,
    stop: &AtomicBool,
) -> Option<Batch> {
    let (mut batch, end) = {
        let t = model.lock();
        let epoch = t.shell.epoch;
        let origin = t.shell.origin;
        let first = origin + i64::from(t.topmost_line().0);
        let start = previous
            .filter(|&(e, _)| e == epoch)
            .map_or(first, |(_, s)| s.max(first));
        // A logical line beginning in history can still wrap into the live screen.
        let tail = origin + i64::from(t.line_search_left(Point::new(Line(0), Column(0))).line.0);
        (
            Batch {
                epoch,
                start,
                hits: vec![],
                tail,
                limited: false,
            },
            origin + i64::from(t.bottommost_line().0),
        )
    };
    let mut row = batch.start;
    while row <= end {
        if stop.load(Ordering::Acquire) {
            return None;
        }
        let t = model.lock();
        if t.shell.epoch != batch.epoch {
            return None;
        }
        let origin = t.shell.origin;
        row = row.max(origin + i64::from(t.topmost_line().0));
        if row > end {
            break;
        }
        let start = Point::new(Line((row - origin) as i32), Column(0));
        let finish = Point::new(Line(((row + 63).min(end) - origin) as i32), t.last_column());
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
        row = origin + i64::from(finish.line.0) + 1;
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
        model: Arc<FairMutex<Model>>,
        listener: Listener,
        pattern: String,
        backward: bool,
    ) -> Self {
        let (work, rx) = mpsc::sync_channel(1);
        let (tx, results) = mpsc::sync_channel(1);
        let cancel = Arc::new(AtomicBool::new(false));
        let stop = cancel.clone();
        let query = pattern.clone();
        let revision = model.lock().shell.revision;
        std::thread::spawn(move || {
            let Ok(mut regex) = RegexSearch::new(&query) else {
                let _ = tx.send(None);
                listener.send_event(Event::Wakeup);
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
                listener.send_event(Event::Wakeup);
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
            hits: VecDeque::new(),
            selected: None,
            initial: Some(backward),
            invalid: false,
            limited: false,
        }
    }
    fn navigate(&mut self, t: &mut Model, backward: bool) {
        if self.epoch != t.shell.epoch || self.hits.is_empty() {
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
    fn select(&mut self, t: &mut Model, hit: Hit, jump: bool) {
        let a = point(t.shell.origin, hit.0);
        let b = point(t.shell.origin, hit.1);
        if a.line < t.topmost_line() || b.line > t.bottommost_line() {
            return;
        }
        let mut selection = Selection::new(SelectionType::Simple, a, Side::Left);
        selection.update(b, Side::Right);
        t.selection = Some(selection);
        if jump {
            t.scroll_to_point(b);
            t.scroll_to_point(a);
        }
        self.selected = Some(hit);
    }
    pub fn poll(&mut self, t: &mut Model) {
        if self.epoch != t.shell.epoch {
            self.epoch = t.shell.epoch;
            self.hits.clear();
            if self.selected.take().is_some() {
                self.initial = Some(true);
            }
            self.limited = false;
        }
        if self.revision != t.shell.revision && !self.limited {
            self.revision = t.shell.revision;
            let _ = self.work.try_send(());
        }
        let first = STRIDE * (t.shell.origin + i64::from(t.topmost_line().0));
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
            let keep = self.hits.partition_point(|h| h.0 < batch.start * STRIDE);
            self.hits.truncate(keep);
            self.limited = batch.limited || self.hits.len() + batch.hits.len() > LIMIT;
            self.hits.extend(
                batch
                    .hits
                    .into_iter()
                    .filter(|h| h.0 >= first)
                    .take(LIMIT - keep),
            );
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
    pub fn highlights(&self, t: &Model) -> impl FnMut(Point) -> bool + '_ {
        let origin = t.shell.origin;
        let first = (origin - t.grid().display_offset() as i64) * STRIDE;
        let mut i = self.hits.partition_point(|h| h.1 < first);
        let valid = self.epoch == t.shell.epoch;
        move |p| {
            let k = key(origin, p);
            while self.hits.get(i).is_some_and(|h| h.1 < k) {
                i += 1;
            }
            valid && self.hits.get(i).is_some_and(|h| h.0 <= k)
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
            let mut t = self.term.lock();
            search.navigate(&mut t, q.backward);
            return;
        }
        {
            let mut t = self.term.lock();
            t.selection = None;
            t.shell.navigated = None;
        }
        self.live = Some(Live::start(
            self.term.clone(),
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
    use crate::{fixture, shell::Decoder};
    use std::time::{Duration, Instant};
    fn search(model: &Arc<FairMutex<Model>>, query: &str) -> Live {
        let listener = Listener {
            queued: Default::default(),
            wake: Arc::new(|| {}),
            events: mpsc::channel().0,
        };
        Live::start(model.clone(), listener, query.to_owned(), true)
    }
    fn wait(model: &FairMutex<Model>, s: &mut Live, label: &str) {
        let now = Instant::now();
        loop {
            s.poll(&mut model.lock());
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
        let model = Arc::new(FairMutex::new(fixture(100_000)));
        let mut d = Decoder::default();
        let block = b"payload\r\n".repeat(1000);
        for i in 0..100 {
            if i == 30 || i == 90 {
                d.push(&mut model.lock(), format!("hit-{i}\r\n").as_bytes());
            }
            d.push(&mut model.lock(), &block);
        }
        assert_eq!(model.lock().history_size(), 100_000);
        let cancelled = search(&model, "payload");
        let token = cancelled.cancel.clone();
        drop(cancelled);
        assert!(token.load(Ordering::Acquire));
        let mut live = search(&model, "hit-[0-9]+");
        let start = Instant::now();
        let mut writes = 0;
        while live.initial.is_some() || writes < 30 {
            let mut t = model.lock();
            d.push(&mut t, b"extra\r\n");
            live.poll(&mut t);
            writes += 1;
            drop(t);
            assert!(start.elapsed() < Duration::from_secs(10));
            std::thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(live.label(), "2 / 2");
        {
            let mut t = model.lock();
            assert_eq!(t.selection_to_string().as_deref(), Some("hit-90"));
            live.navigate(&mut t, true);
            assert_eq!(t.selection_to_string().as_deref(), Some("hit-30"));
            assert!(t.grid().display_offset() > 69_000);
            d.push(&mut t, b"hit-101\r\n");
        }
        wait(&model, &mut live, "1 / 3");
        live.navigate(&mut model.lock(), true);
        assert_eq!(
            model.lock().selection_to_string().as_deref(),
            Some("hit-101")
        );
        for _ in 0..32 {
            d.push(&mut model.lock(), &block);
        }
        wait(&model, &mut live, "2 / 2");
        live.navigate(&mut model.lock(), true);
        assert_eq!(
            model.lock().selection_to_string().as_deref(),
            Some("hit-90")
        );
    }
    #[test]
    fn all_wide_and_wrapped_hits_are_highlighted() {
        let model = Arc::new(FairMutex::new(fixture(100)));
        let mut d = Decoder::default();
        d.push(
            &mut model.lock(),
            "中a中a\r\n0123456789012345678901中a".as_bytes(),
        );
        let mut live = search(&model, "中a");
        wait(&model, &mut live, "3 / 3");
        let t = model.lock();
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
}
