//! Per-terminal defaults. Applications may override the active cursor with DECSCUSR.
use super::Terminal;

use std::sync::Arc;

#[derive(Clone, Copy, Debug, Default, Hash, Eq, PartialEq)]
pub enum CursorShape {
    #[default]
    Block,
    Line,
    Underline,
    Outline,
    Hidden,
}

#[derive(Clone, Copy, Debug, Hash, Eq, PartialEq)]
pub struct CursorStyle {
    pub shape: CursorShape,
    pub inactive: CursorShape,
    pub width: u16,
    pub blinking: bool,
}

impl Default for CursorStyle {
    fn default() -> Self {
        Self {
            shape: CursorShape::Block,
            inactive: CursorShape::Outline,
            width: 1,
            blinking: false,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub struct Interaction {
    pub cursor: CursorStyle,
    pub word_separators: Arc<str>,
}

impl Default for Interaction {
    fn default() -> Self {
        Self {
            cursor: CursorStyle::default(),
            word_separators: Arc::from(" ()[]{}',\"\x60─‘’“”|"),
        }
    }
}

impl Terminal {
    pub fn interaction(&self) -> Interaction {
        self.shared.source.0.lock().unwrap().interaction.clone()
    }

    pub fn set_interaction(&self, interaction: Interaction) -> bool {
        let mut display = self.shared.source.0.lock().unwrap();
        if !display.set_interaction(interaction) {
            return false;
        }
        self.shared.replace_frame(&display);
        true
    }
}
