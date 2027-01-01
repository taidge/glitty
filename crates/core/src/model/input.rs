//! Serialize ordinary input, terminal protocol responses and optional workspace
//! replies on a single PTY writer, without making the output reader wait for it.
use super::{
    Terminal,
    auto_replies::{Rules, State},
};
use std::{
    sync::{Arc, Weak, atomic::Ordering, mpsc::SyncSender},
    time::Instant,
};

#[derive(Debug)]
pub(crate) enum Input {
    Direct(Vec<u8>),
    Paste(Vec<u8>, PasteGuard),
    Automatic(Vec<u8>, Weak<()>),
}

#[derive(Debug)]
pub(crate) struct PasteGuard(pub Weak<crate::runtime::Shared>, pub bool);
impl PasteGuard {
    pub(crate) fn valid(&self) -> bool {
        let Some(shared) = self.0.upgrade() else {
            return false;
        };
        let mode = shared
            .source
            .0
            .lock()
            .unwrap()
            .term
            .mode()
            .contains(crate::TermMode::BRACKETED_PASTE);
        if mode != self.1 {
            (shared.notify)(crate::Event::PasteCancelled);
            return false;
        }
        true
    }
}
impl Input {
    pub(crate) fn parts(self) -> Option<(Vec<u8>, Option<PasteGuard>)> {
        match self {
            Self::Direct(bytes) => Some((bytes, None)),
            Self::Automatic(bytes, permit) => permit.upgrade().map(|_| (bytes, None)),
            Self::Paste(bytes, guard) => Some((bytes, Some(guard))),
        }
    }
    pub(super) fn into_bytes(self) -> Option<Vec<u8>> {
        let (bytes, guard) = self.parts()?;
        guard.is_none_or(|g| g.valid()).then_some(bytes)
    }
}

#[derive(Default)]
pub(crate) struct LiveReplies {
    state: State,
    permit: Option<Arc<()>>,
}

impl LiveReplies {
    pub(super) fn replace(&mut self, rules: Rules) {
        if self.state.rules() == &rules {
            return;
        }
        self.permit = (!rules.is_empty()).then(|| Arc::new(()));
        self.state.replace(rules);
    }

    pub(crate) fn matches(&mut self, output: &[u8]) -> Vec<(usize, Vec<u8>)> {
        if self.permit.is_none() {
            return Vec::new();
        }
        self.state.matches(output, Instant::now())
    }
    #[cfg(test)]
    fn answer(&mut self, output: &[u8], writer: &SyncSender<Input>) -> bool {
        self.matches(output)
            .into_iter()
            .all(|(_, bytes)| self.send(bytes, writer))
    }
    /// Return false only on failure to enqueue. A delayed retry might be
    /// consumed at a different prompt, so stop instead of replaying it.
    pub(super) fn send(&mut self, bytes: Vec<u8>, writer: &SyncSender<Input>) -> bool {
        let Some(permit) = &self.permit else {
            return true;
        };

        if bytes.is_empty()
            || writer
                .try_send(Input::Automatic(bytes, Arc::downgrade(permit)))
                .is_ok()
        {
            return true;
        }
        self.replace(Rules::default());
        false
    }
}

impl Terminal {
    /// Return the effective rules for just this PTY, not pending settings.
    pub fn auto_replies(&self) -> Rules {
        self.shared
            .source
            .0
            .lock()
            .unwrap()
            .automatic
            .state
            .rules()
            .clone()
    }

    pub fn has_auto_replies(&self) -> bool {
        self.shared
            .source
            .0
            .lock()
            .unwrap()
            .automatic
            .permit
            .is_some()
    }

    /// A settings refresh may revoke rules, but cannot grant new ones.
    /// Reconcile under the lock so a queue failure cannot be undone by a
    /// concurrent reload using an older snapshot.
    pub fn retain_auto_replies(&self, current: &Rules) -> bool {
        let mut display = self.shared.source.0.lock().unwrap();
        let active = &mut display.automatic;
        if active.permit.is_none() || active.state.rules() == current {
            return false;
        }
        let retained = active.state.rules().retained(current);
        if &retained == active.state.rules() {
            return false;
        }
        active.replace(retained);
        true
    }

    /// Install only rules the caller has reviewed. Changing this snapshot
    /// neither replays old output nor shares match state with another pane.
    pub fn set_auto_replies(&self, rules: Rules) -> Result<(), String> {
        let mut display = self.shared.source.0.lock().unwrap();
        if self.shared.closing.load(Ordering::Acquire) || self.shared.exited.load(Ordering::Acquire)
        {
            return Err("Shell has exited".into());
        }
        display.automatic.replace(rules);
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;
    use std::sync::mpsc;

    fn approved() -> Rules {
        Rules::from_setting(Some(&json!({"foo": "first\r", "bar": "second\n"}))).unwrap()
    }

    #[test]
    fn revoke_queued_replies_without_removing_user_input() {
        let (tx, rx) = mpsc::sync_channel(3);
        let mut live = LiveReplies::default();
        assert!(live.answer(b"foo", &tx));
        assert!(rx.try_recv().is_err());
        live.replace(approved());
        tx.try_send(Input::Direct(b"manual".to_vec())).unwrap();
        assert!(live.answer(b"foo", &tx));
        live.replace(Rules::default());
        live.replace(approved());
        assert!(live.answer(b"bar", &tx));
        assert_eq!(rx.try_recv().unwrap().into_bytes().unwrap(), b"manual");
        assert!(rx.try_recv().unwrap().into_bytes().is_none());
        assert_eq!(rx.try_recv().unwrap().into_bytes().unwrap(), b"second\n");
        assert!(rx.try_recv().is_err());
    }

    #[test]
    fn same_approval_preserves_partial_matches_and_queued_input() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut live = LiveReplies::default();
        live.replace(approved());
        assert!(live.answer(b"fo", &tx));
        live.replace(approved());
        assert!(live.answer(b"o", &tx));
        live.replace(approved());
        assert_eq!(rx.try_recv().unwrap().into_bytes().unwrap(), b"first\r");
    }

    #[test]
    fn full_or_closed_writer_disarms_replies_without_blocking_or_retrying() {
        let (tx, rx) = mpsc::sync_channel(1);
        let mut live = LiveReplies::default();
        live.replace(approved());
        assert!(live.answer(b"foo", &tx));
        assert!(!live.answer(b"bar", &tx));
        assert!(live.state.rules().is_empty());
        assert!(rx.try_recv().unwrap().into_bytes().is_none());
        assert!(live.answer(b"foo", &tx));
        assert!(rx.try_recv().is_err());
        drop(rx);
        live.replace(approved());
        assert!(!live.answer(b"foo", &tx));
        assert!(live.state.rules().is_empty());
    }
}
