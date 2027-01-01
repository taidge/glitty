//! Optional host process observation. The worker retains the monitor
//! only for the lifetime of its child and serializes reports with exit.
use crate::{Control, Sender};

#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Foreground {
    pub name: Option<String>,
    pub pid: Option<u32>,
    pub has_children: bool,
}

#[derive(Clone)]
pub struct Publisher(pub(crate) Sender<Control>);

impl Publisher {
    pub fn publish(&self, state: Foreground) {
        let _ = self.0.send(Control::Process(state));
    }
}

pub trait Monitor: Send {
    /// The foreground process group is available on Unix PTYs.
    fn group(&mut self, group: Option<u32>);
}

pub type Start = fn(u32, Publisher) -> Option<Box<dyn Monitor>>;
