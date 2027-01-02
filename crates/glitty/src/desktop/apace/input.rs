//! Tao input mapped to the same actions and PTY protocol used by the WebView.
use super::*;
use crate::Result;

impl Native {
    pub(in crate::desktop) fn input(
        &mut self,
        d: &mut Desktop,
        event: WindowEvent<'_>,
        settings_open: bool,
    ) -> Result<bool> {
        match event {
            WindowEvent::Focused(f) => {
                if !f {
                    self.modifiers = ModifiersState::empty();
                    self.drag = None;
                }
                return Ok(d.action(Action::Focus(f)));
            }
            WindowEvent::ModifiersChanged(m) => self.modifiers = m,
            WindowEvent::KeyboardInput { event, .. } => return self.key(d, event, settings_open),
            WindowEvent::ReceivedImeText(text) if d.pending.is_none() && !d.tabs.is_empty() => {
                if self.mode == Mode::Normal {
                    d.action(Action::Text(text));
                } else if self.mode != Mode::Read {
                    self.insert_text(d, &text);
                }
            }
            WindowEvent::CursorMoved { position, .. } => {
                let p = position.to_logical::<f64>(self.window.scale_factor());
                self.mouse = (p.x as u32, p.y as u32);
                if d.pending.is_some() || d.tabs.is_empty() {
                    return Ok(false);
                }
                let (x, y) = self.mouse;
                match self.drag {
                    Some(Drag::Divider(id)) => {
                        d.action(Action::Drag(id, x, y.saturating_sub(HEADER)));
                    }
                    Some(Drag::Select(id)) => {
                        self.pointer(d, id, 32, false, 0, 0);
                    }
                    _ => (),
                }
            }
            WindowEvent::MouseWheel { delta, .. }
                if !d.tabs.is_empty()
                    && d.pending.is_none()
                    && matches!(self.mode, Mode::Normal | Mode::Read) =>
            {
                let delta = match delta {
                    MouseScrollDelta::LineDelta(_, y) => 3. * y,
                    MouseScrollDelta::PixelDelta(p) => p.y as f32 / 18.,
                    _ => 0.,
                };
                if delta != 0. {
                    if self.mode == Mode::Read {
                        self.index = self.index.saturating_add_signed(
                            (-delta.signum() * delta.abs().max(1.)) as isize,
                        );
                        d.dirty = true;
                    } else if self.mouse.1 < HEADER {
                        d.action(if delta < 0. {
                            Action::Next
                        } else {
                            Action::Prev
                        });
                    } else if let Some(id) = self.hit(d) {
                        self.pointer(
                            d,
                            id,
                            0,
                            false,
                            0,
                            (delta.signum() * delta.abs().max(1.)) as i32,
                        );
                    }
                }
            }
            WindowEvent::MouseInput { state, button, .. } => {
                return Ok(self.click(d, button, state == ElementState::Pressed));
            }
            _ => (),
        }
        Ok(false)
    }
    fn edit(&mut self, d: &mut Desktop, mode: Mode) {
        if self.mode == Mode::Search {
            d.action(Action::EndFind);
        }
        self.overlay.revise(|text| text.clear());
        self.mode = mode;
        self.index = 0;
        self.entry.clear();
        if self.mode == Mode::Rename && !d.tabs.is_empty() {
            self.entry = d.tab().name.clone().unwrap_or_default();
        }
        if self.mode == Mode::Search {
            d.action(Action::Find);
        }
        d.dirty = true;
    }
    fn insert_text(&mut self, d: &mut Desktop, text: &str) {
        // Paste and IME commits stay in the active single-line editor.
        let remaining = 1024usize.saturating_sub(self.entry.chars().count());
        self.entry.extend(
            text.lines()
                .next()
                .unwrap_or_default()
                .chars()
                .filter(|c| !c.is_control())
                .take(remaining),
        );
        self.edited(d);
    }
    fn edited(&mut self, d: &mut Desktop) {
        self.index = 0;
        d.dirty = true;
        if self.mode == Mode::Search {
            if self.entry.is_empty() {
                d.action(Action::ClearFind);
            } else {
                d.action(self.search(false));
            }
        }
    }
    fn search(&self, repeat: bool) -> Action {
        Action::Search {
            text: self.entry.clone(),
            backward: !self.modifiers.shift_key(),
            repeat,
            regex: self.regex,
            sensitive: self.sensitive,
        }
    }
    #[cfg(test)]
    pub(super) fn check_search(&mut self, d: &mut Desktop) {
        self.edit(d, Mode::Search);
        self.regex = true;
        self.sensitive = true;
        self.insert_text(d, "GLITTY_.*\r\nignore");
        assert!(matches!(self.search(true), Action::Search {
            text, regex:true, sensitive:true, repeat:true, ..
        } if text=="GLITTY_.*"));
        assert!(!d.current().search_label().is_empty());
        self.edit(d, Mode::Normal);
        assert!(d.current().search_label().is_empty());
        assert!(!d.ui.find.get());
    }

    #[cfg(test)]
    pub(in crate::desktop) fn test_window_command(&mut self, d: &mut Desktop) -> Result<()> {
        let command = self
            .commands
            .iter()
            .find(|b| b.2 == "Ctrl+Shift+N")
            .unwrap()
            .3
            .clone();
        assert!(!self.execute(d, command, false)?);
        assert!(d.new_window);
        Ok(())
    }
    fn execute(
        &mut self,
        d: &mut Desktop,
        command: serde_json::Value,
        settings_open: bool,
    ) -> Result<bool> {
        match command.as_str() {
            Some("new-window") => d.new_window = true,
            Some("palette") => self.edit(d, Mode::Commands),
            Some("rename-tab") => self.edit(d, Mode::Rename),
            Some("find") => self.edit(d, Mode::Search),
            Some("reload" | "toggletheme") if settings_open => {
                d.action(Action::Settings);
            }
            _ => return Ok(d.action(serde_json::from_value(command)?)),
        }
        Ok(false)
    }
    fn key(&mut self, d: &mut Desktop, e: KeyEvent, settings_open: bool) -> Result<bool> {
        let down = e.state == ElementState::Pressed;
        let ctrl = self.modifiers.control_key();
        let shift = self.modifiers.shift_key();
        let alt = self.modifiers.alt_key();
        let physical = format!("{:?}", e.physical_key);
        let code = physical.strip_prefix("Key").unwrap_or(&physical);
        let key = match e.logical_key {
            Key::Character(s) => s.to_owned(),
            Key::Space => " ".to_owned(),
            Key::Unidentified(_) => return Ok(false),
            Key::Shift | Key::Alt | Key::Control => physical.clone(),
            ref other => format!("{other:?}"),
        };
        if down && key == "Escape" && self.drag.is_some() {
            self.drag = None;
            return Ok(false);
        }
        if d.pending.is_some() {
            return Ok(down
                && !e.repeat
                && match key.as_str() {
                    "Escape" => d.action(Action::Cancel),
                    "Enter" => d.action(Action::Confirm),
                    _ => false,
                });
        }
        if self.mode != Mode::Normal {
            if !down {
                return Ok(false);
            }
            if self.mode == Mode::Search && alt && !ctrl && matches!(code, "R" | "C") {
                if !e.repeat {
                    if code == "R" {
                        self.regex = !self.regex;
                    } else {
                        self.sensitive = !self.sensitive;
                    }
                    self.edited(d);
                }
                return Ok(false);
            }
            if self.mode != Mode::Read && ctrl && !alt && code == "V" {
                match d.clipboard().and_then(|cb| Ok(cb.get_text()?)) {
                    Ok(text) => self.insert_text(d, &text),
                    Err(_) => d.notify("No clipboard text available"),
                }
                return Ok(false);
            }
            match key.as_str() {
                "Escape" => self.edit(d, Mode::Normal),
                "Enter" if self.mode == Mode::Commands => {
                    let value = self.matches().get(self.index).map(|b| b.3.clone());
                    self.edit(d, Mode::Normal);
                    if let Some(cmd) = value {
                        return self.execute(d, cmd, settings_open);
                    }
                }
                "ArrowDown" | "ArrowUp" if self.mode == Mode::Commands => {
                    let count = self.matches().len().max(1);
                    self.index =
                        (self.index + if key == "ArrowDown" { 1 } else { count - 1 }) % count;
                    d.dirty = true;
                }
                "Enter" if self.mode == Mode::Rename => {
                    d.action(Action::Rename(d.tab().id, self.entry.clone()));
                    self.edit(d, Mode::Normal);
                }
                "Enter" if self.mode == Mode::Search => {
                    d.action(self.search(true));
                }
                "PageUp" | "PageDown" | "Home" | "End" | "ArrowUp" | "ArrowDown"
                    if self.mode == Mode::Read =>
                {
                    self.index = match key.as_str() {
                        "Home" => 0,
                        "End" => self.entry.lines().count(),
                        "ArrowUp" => self.index.saturating_sub(1),
                        "ArrowDown" => self.index.saturating_add(1),
                        "PageUp" => self.index.saturating_sub(self.page_lines()),
                        _ => self.index.saturating_add(self.page_lines()),
                    };
                    d.dirty = true;
                }
                _ if self.mode == Mode::Read => {
                    if ctrl && shift && code == "C" {
                        match d
                            .clipboard()
                            .and_then(|c| Ok(c.set_text(self.entry.clone())?))
                        {
                            Ok(()) => d.notify("Copied screen"),
                            Err(e) => d.notify(e.to_string()),
                        }
                    }
                }
                "Backspace" => {
                    self.entry.pop();
                    self.edited(d);
                }
                _ if !ctrl && !alt && key.chars().count() == 1 => {
                    self.insert_text(d, &key);
                }
                _ => (),
            }
            return Ok(false);
        }
        if ctrl || alt {
            let chord = format!(
                "{}{}{}{code}",
                if ctrl { "Ctrl+" } else { "" },
                if alt { "Alt+" } else { "" },
                if shift { "Shift+" } else { "" }
            );
            if let Some((id, _, _, value)) = self.commands.iter().find(|entry| entry.2 == chord) {
                let pane_key = id.starts_with("focus-") || id.starts_with("adjust-");
                if !pane_key || (!d.tabs.is_empty() && d.tab().panes.len() > 1) {
                    if down && (!e.repeat || pane_key) {
                        return self.execute(d, value.clone(), settings_open);
                    }
                    return Ok(false);
                }
            }
        }
        if ctrl && !alt && matches!(code, "Equal" | "Minus" | "Digit0") {
            if down {
                self.font_size = match code {
                    "Equal" => (self.font_size + 1).min(48),
                    "Minus" => self.font_size.saturating_sub(1).max(8),
                    _ => d.settings.font_size,
                };
                self.theme = None;
            }
            return Ok(false);
        }
        if shift && !ctrl && !alt && matches!(code, "PageUp" | "PageDown" | "Insert") {
            if down {
                let n = (d.area.h as f64 / d.cell.1) as i32;
                d.action(match code {
                    "Insert" => Action::Paste,
                    "PageUp" => Action::Scroll(n),
                    _ => Action::Scroll(-n),
                });
            }
            return Ok(false);
        }
        if !d.tabs.is_empty() && !self.modifiers.super_key() {
            if down
                && !ctrl
                && !alt
                && !d.current().report_all_keys()
                && let Key::Character(text) = e.logical_key
                && !text.is_empty()
            {
                return Ok(d.action(Action::Text(text.into())));
            }
            return Ok(d.action(Action::Key(
                key,
                ctrl,
                alt,
                shift,
                if !down {
                    3
                } else if e.repeat {
                    2
                } else {
                    1
                },
            )));
        }
        Ok(false)
    }
    fn hit(&self, d: &Desktop) -> Option<u64> {
        let (x, y) = self.mouse;
        if y < HEADER {
            return None;
        }
        d.tab()
            .visible(d.area)
            .into_iter()
            .find(|(_, r)| inside(*r, x, y - HEADER))
            .map(|(id, _)| id)
    }
    fn pointer(&self, d: &mut Desktop, id: u64, button: u8, release: bool, clicks: u8, wheel: i32) {
        let Some((_, r)) = d.tab().visible(d.area).into_iter().find(|(n, _)| *n == id) else {
            return;
        };
        let col = self.mouse.0.saturating_sub(r.x + 10) as f64 / d.cell.0;
        let row = self.mouse.1.saturating_sub(HEADER + r.y + 10) as f64 / d.cell.1;
        d.action(Action::Pointer {
            pane: id,
            col: col as usize,
            row: row as usize,
            right: col.fract() >= 0.5,
            clicks,
            button,
            release,
            shift: self.modifiers.shift_key(),
            ctrl: self.modifiers.control_key(),
            alt: self.modifiers.alt_key(),
            wheel,
        });
    }
    fn click(&mut self, d: &mut Desktop, button: MouseButton, down: bool) -> bool {
        let (x, y) = self.mouse;
        if d.pending.is_some() {
            self.drag = None;
            return false;
        }
        let slot = self.slots.with(|slots| {
            slots
                .iter()
                .find(|s| x >= s.x && x < s.x + s.width)
                .cloned()
        });
        if !down && button == MouseButton::Left {
            match self.drag.take() {
                Some(Drag::Tab(id, origin)) => {
                    if y > HEADER + 12 {
                        return false;
                    }
                    if x.abs_diff(origin) < 6 {
                        return d.action(Action::Switch(id));
                    }
                    if let Some(s) = slot
                        && let Some(other) = s.id
                    {
                        return d.action(Action::Reorder(id, other, x >= s.x + s.width / 2));
                    }
                }
                Some(Drag::Select(id)) => self.pointer(d, id, 0, true, 0, 0),
                _ => (),
            }
            return false;
        }
        if down && self.mode != Mode::Normal {
            self.edit(d, Mode::Normal);
            return false;
        }
        if y < HEADER {
            if down && let Some(slot) = slot {
                if let Some(id) = slot.id {
                    match button {
                        MouseButton::Left if matches!(slot.class, "close" | "active-close") => {
                            return d.action(Action::Close(id));
                        }
                        MouseButton::Middle => return d.action(Action::Close(id)),
                        MouseButton::Right => {
                            d.action(Action::Switch(id));
                            self.edit(d, Mode::Rename);
                        }
                        MouseButton::Left => self.drag = Some(Drag::Tab(id, x)),
                        _ => (),
                    }
                } else if button == MouseButton::Left {
                    match slot.label.as_str() {
                        "＋" => return d.action(Action::New),
                        "Settings" => return d.action(Action::Settings),
                        "Split" => {
                            return d.action(Action::Split(if self.modifiers.shift_key() {
                                Axis::Rows
                            } else {
                                Axis::Columns
                            }));
                        }
                        "Find" => self.edit(d, Mode::Search),
                        _ => self.edit(d, Mode::Commands),
                    }
                }
            }
            return false;
        }
        if d.tabs.is_empty() {
            return false;
        }
        if down
            && button == MouseButton::Left
            && let Some((id, _, _)) =
                d.ui.dividers
                    .get()
                    .into_iter()
                    .find(|(_, _, r)| inside(*r, x, y - HEADER))
        {
            self.drag = Some(Drag::Divider(id));
            return false;
        }
        if let Some(id) = self.hit(d) {
            let button = match button {
                MouseButton::Left => 0,
                MouseButton::Middle => 1,
                MouseButton::Right => 2,
                _ => return false,
            };
            let mut clicks = 1;
            if down && button == 0 {
                if let Some((when, px, py, count)) = self.last_click
                    && when.elapsed() < Duration::from_millis(420)
                    && px.abs_diff(x) < 4
                    && py.abs_diff(y) < 4
                {
                    clicks = count % 3 + 1;
                }
                self.last_click = Some((Instant::now(), x, y, clicks));
                self.drag = Some(Drag::Select(id));
            }
            self.pointer(d, id, button, !down, clicks, 0);
        }
        false
    }
}

fn inside(r: Rect, x: u32, y: u32) -> bool {
    x >= r.x && y >= r.y && x < r.x + r.w && y < r.y + r.h
}
