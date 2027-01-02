use crate::{
    Result,
    layout::{Axis, Direction, Layout, Rect},
    preferences::{Preferences, Update},
    settings::{Appearance, Backend, Settings},
    ui::{self, Tab, Ui},
};
use glitty_core::{Command, Geometry, Search, Session};
use glory::wry::shell::WindowApp;
use serde::Deserialize;
use std::{
    collections::BTreeMap,
    path::{Path, PathBuf},
    time::{Duration, Instant},
};
use tao::{
    dpi::LogicalSize,
    event::{Event, WindowEvent},
    event_loop::{ControlFlow, EventLoopBuilder, EventLoopProxy},
    platform::run_return::EventLoopExtRunReturn,
    window::WindowBuilder,
};
use wry::{WebView, WebViewBuilder};
mod apace;

#[derive(Deserialize, Debug, Clone)]
#[serde(rename_all = "lowercase")]
pub enum Action {
    Resize(u32, u32, f64, f64),
    Split(Axis),
    Move(Direction),
    Adjust(Direction),
    Drag(u64, u32, u32),
    Balance,
    Zoom,
    ClosePane,
    Rename(u64, String),
    Reorder(u64, u64, bool),
    TabLeft,
    TabRight,
    Settings,
    Swap,
    Detach,
    MergePane,
    Find,
    EndFind,
    ClearFind,
    Search {
        text: String,
        backward: bool,
        repeat: bool,
        regex: bool,
        sensitive: bool,
    },
    Confirm,
    Cancel,
    Quit,
    ReadOnly,
    Reload,
    SaveLayout,
    ToggleTheme,
    Preview,
    ReadScreen,
    Jump(bool),
    Prompt(bool),
    Key(String, bool, bool, bool, u8),
    Text(String),
    Pointer {
        pane: u64,
        col: usize,
        row: usize,
        right: bool,
        clicks: u8,
        button: u8,
        release: bool,
        shift: bool,
        #[serde(default)]
        ctrl: bool,
        #[serde(default)]
        alt: bool,
        wheel: i32,
    },
    Scroll(i32),
    Focus(bool),
    New,
    Next,
    Prev,
    CloseTab,
    Close(u64),
    Switch(u64),
    Copy,
    CopyLastOutput,
    CopyPromptOutput,
    Paste,
}
#[derive(Debug)]
pub enum Message {
    Wake(tao::window::WindowId),
    Ipc(String),
    Preferences(tao::window::WindowId, String),
    Action(Action),
}

enum Pending {
    Paste(u64, String),
    CloseTab(u64, usize),
    Quit(usize),
}

fn is_bidi_control(c: char) -> bool {
    matches!(
        c,
        '\u{061c}' | '\u{200e}' | '\u{200f}' | '\u{202a}'..='\u{202e}' | '\u{2066}'..='\u{2069}'
    )
}

fn is_unsafe_paste_control(c: char) -> bool {
    (c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x1b')) || is_bidi_control(c)
}

fn visible_paste_char(c: char) -> char {
    match c {
        '\n' => '↵',
        '\r' => '␍',
        '\t' => '␉',
        '\x1b' => '␛',
        '\0'..='\x1f' => char::from_u32(0x2400 + c as u32).unwrap_or(char::REPLACEMENT_CHARACTER),
        '\x7f' => '␡',
        _ if c.is_control() || is_bidi_control(c) => char::REPLACEMENT_CHARACTER,
        _ => c,
    }
}

fn paste_reasons(text: &str) -> String {
    let mut reasons = Vec::new();
    if text.contains(['\n', '\r']) {
        reasons.push("line breaks may run commands");
    }
    if text.contains('\x1b') {
        reasons.push("contains ESC sequences");
    }
    if text.chars().any(is_bidi_control) {
        reasons.push("contains bidirectional text overrides");
    }
    if text
        .chars()
        .any(|c| c.is_control() && !matches!(c, '\n' | '\r' | '\t' | '\x1b'))
    {
        reasons.push("contains terminal control characters");
    }
    if text.len() > 4096 {
        reasons.push("exceeds 4096 bytes");
    }
    if reasons.is_empty() {
        "review before sending".into()
    } else {
        reasons.join("; ")
    }
}

fn paste_line_count(text: &str) -> usize {
    let bytes = text.as_bytes();
    let mut breaks = 0usize;
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'\r' => {
                breaks += 1;
                if bytes.get(i + 1) == Some(&b'\n') {
                    i += 1;
                }
            }
            b'\n' => breaks += 1,
            _ => {}
        }
        i += 1;
    }
    1 + breaks
}

impl Pending {
    fn description(&self) -> String {
        match self {
            Self::Paste(_, text) => {
                let mut preview = text
                    .chars()
                    .take(130)
                    .map(visible_paste_char)
                    .collect::<String>();
                if text.chars().nth(130).is_some() {
                    preview.push('…');
                }
                let lines = paste_line_count(text);
                let reasons = paste_reasons(text);
                format!(
                    "Paste {} bytes ({lines} line{})? Warning: {reasons}.\n\n{preview}",
                    text.len(),
                    if lines == 1 { "" } else { "s" }
                )
            }
            Self::CloseTab(id, n) => format!("Close tab {id} and its {n} running sessions?"),
            Self::Quit(n) => format!("Quit Glitty and close {n} running sessions?"),
        }
    }
}

struct Pane {
    start_dir: PathBuf,
    reported_dir: Option<PathBuf>,
    session: Session,
    history: glitty_core::suggestions::History,
    read_only: bool,
}

struct TabSession {
    ordinal: usize,
    name: Option<String>,
    id: u64,
    panes: BTreeMap<u64, Pane>,
    layout: Layout,
    focused: u64,
    zoom: bool,
}

impl TabSession {
    fn live(&self) -> usize {
        self.panes.values().filter(|p| !p.session.exited()).count()
    }
    fn visible(&self, area: Rect) -> Vec<(u64, Rect)> {
        if self.zoom {
            vec![(self.focused, area)]
        } else {
            self.layout.place(area)
        }
    }
    fn focus(&mut self, id: u64) {
        if self.focused == id || !self.panes.contains_key(&id) {
            return;
        }
        self.panes[&self.focused].session.focus(false);
        self.focused = id;
        self.panes[&id].session.focus(true);
    }
    fn resize(&mut self, area: Rect, cell: (f64, f64)) {
        for (id, bounds) in self.visible(area) {
            self.panes
                .get_mut(&id)
                .unwrap()
                .session
                .resize(bounds.geometry(cell));
        }
    }
}

struct Desktop {
    #[cfg(test)]
    metrics: crate::bench::Metrics,
    settings: Settings,
    saved: Settings,
    open_preferences: bool,
    new_window: bool,
    id: tao::window::WindowId,
    appearance: Appearance,
    palette: glitty_core::Palette,
    font_changed: bool,
    startup_warning: Option<String>,
    restore: bool,
    inspection: Option<(bool, String)>,
    backend: Backend,
    ui: Ui,
    proxy: EventLoopProxy<Message>,
    cmd: Command,
    shell: String,
    tabs: Vec<TabSession>,
    active: usize,
    next_id: u64,
    area: Rect,
    cell: (f64, f64),
    clipboard: Option<arboard::Clipboard>,
    pending: Option<Pending>,
    notice: Option<(Instant, String)>,
    pointer_override: Option<PointerOverride>,
    dirty: bool,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum PointerOverride {
    Link,
    BlockSelect,
}

fn needs_confirmation(s: &str) -> bool {
    s.contains(['\n', '\r', '\x1b']) || s.len() > 4096 || s.chars().any(is_unsafe_paste_control)
}

fn validate_web_url(url: &str) -> std::result::Result<&str, &'static str> {
    let is_http = url
        .get(..8)
        .is_some_and(|s| s.eq_ignore_ascii_case("https://"))
        || url
            .get(..7)
            .is_some_and(|s| s.eq_ignore_ascii_case("http://"));
    if !is_http || url.chars().any(|c| c.is_control() || c.is_whitespace()) {
        return Err("Blocked non-HTTP(S) link");
    }
    Ok(url)
}

fn open_web_url(url: &str) -> Result<()> {
    let url = validate_web_url(url)?;
    #[cfg(windows)]
    {
        use std::os::windows::ffi::OsStrExt;
        #[link(name = "shell32")]
        unsafe extern "system" {
            fn ShellExecuteW(
                hwnd: *mut core::ffi::c_void,
                operation: *const u16,
                file: *const u16,
                parameters: *const u16,
                directory: *const u16,
                show_cmd: i32,
            ) -> isize;
        }
        let verb: [u16; 5] = [b'o' as u16, b'p' as u16, b'e' as u16, b'n' as u16, 0];
        let wide: Vec<u16> = std::ffi::OsStr::new(url)
            .encode_wide()
            .chain(std::iter::once(0))
            .collect();
        // SAFETY: `verb` and `wide` are NUL-terminated UTF-16 buffers outliving the call,
        // and `url` is strictly validated to carry an `http://` or `https://` scheme.
        let rc = unsafe {
            ShellExecuteW(
                std::ptr::null_mut(),
                verb.as_ptr(),
                wide.as_ptr(),
                std::ptr::null(),
                std::ptr::null(),
                1,
            )
        };
        if rc <= 32 {
            return Err(format!("Browser launch failed (code {rc})").into());
        }
        Ok(())
    }
    #[cfg(target_os = "macos")]
    {
        use std::process::{Command as Process, Stdio};
        Process::new("/usr/bin/open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        use std::process::{Command as Process, Stdio};
        Process::new("xdg-open")
            .arg(url)
            .stdin(Stdio::null())
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()?;
        Ok(())
    }
}

fn resolve_file_location(
    path: &Path,
    line: usize,
    column: usize,
    base_dir: Option<&Path>,
) -> Option<String> {
    let raw_bytes = path.to_string_lossy();
    if matches!(raw_bytes.as_bytes(), [b'/' | b'\\', b'/' | b'\\', ..]) {
        return None;
    }
    #[cfg(windows)]
    {
        use std::path::{Component, Prefix};
        // Block UNC, VerbatimUNC and DeviceNS prefixes in terminal-supplied paths
        // before calling `canonicalize` so untrusted output cannot trigger outbound
        // SMB / WebDAV handshakes or block the UI thread.
        if let Some(Component::Prefix(prefix)) = path.components().next()
            && !matches!(prefix.kind(), Prefix::Disk(_))
        {
            return None;
        }
    }
    let candidate = if path.is_absolute() {
        #[cfg(windows)]
        if !matches!(
            path.components().next(),
            Some(std::path::Component::Prefix(_))
        ) {
            base_dir?.join(path)
        } else {
            path.to_path_buf()
        }
        #[cfg(not(windows))]
        {
            path.to_path_buf()
        }
    } else {
        base_dir?.join(path)
    };
    let canonical = std::fs::canonicalize(candidate).ok()?;
    let raw = canonical.to_string_lossy();
    #[cfg(windows)]
    let display = if let Some(unc) = raw.strip_prefix(r"\\?\UNC\") {
        format!(r"\\{unc}")
    } else if let Some(stripped) = raw.strip_prefix(r"\\?\")
        && stripped.as_bytes().get(1) == Some(&b':')
    {
        stripped.to_owned()
    } else {
        raw.into_owned()
    };
    #[cfg(not(windows))]
    let display = raw.into_owned();
    Some(if column > 1 {
        format!("{display}:{line}:{column}")
    } else if line > 1 {
        format!("{display}:{line}")
    } else {
        display
    })
}

impl Desktop {
    fn new(
        cmd: Command,
        id: tao::window::WindowId,
        proxy: EventLoopProxy<Message>,
        settings: Settings,
        startup_warning: Option<String>,
        ui: Ui,
        backend: Backend,
    ) -> Result<Self> {
        let shell = Path::new(cmd.program.trim_matches('"'))
            .file_stem()
            .unwrap_or_default()
            .to_string_lossy()
            .to_string();
        let shell = match shell.to_ascii_lowercase().as_str() {
            "powershell" => "PowerShell".into(),
            "pwsh" => "PowerShell 7".into(),
            _ => shell,
        };
        Ok(Self {
            saved: settings.clone(),
            open_preferences: false,
            new_window: false,
            id,
            appearance: settings.theme,
            palette: *settings.theme.palette(),
            settings,
            font_changed: false,
            #[cfg(test)]
            metrics: Default::default(),
            startup_warning,
            restore: false,
            inspection: None,
            backend,
            ui,
            proxy,
            cmd,
            shell,
            tabs: vec![],
            active: 0,
            next_id: 1,
            area: Rect::window(0, 0),
            cell: (9., 21.),
            clipboard: None,
            pending: None,
            notice: None,
            pointer_override: None,
            dirty: true,
        })
    }
    fn try_activate_link(&mut self, col: usize, row: usize) -> bool {
        let Some((link, row_dir)) = self.current().link_at_viewport(col, row) else {
            return false;
        };
        match link.target {
            glitty_core::links::Target::Web(url) => {
                match open_web_url(&url) {
                    Ok(()) => self.notify(format!("Opened {url}")),
                    Err(e) => self.notify(format!("Could not open link · {e}")),
                }
                true
            }
            glitty_core::links::Target::File { path, line, column } => {
                // Respect row-scoped Directory state: never resolve relative paths
                // from remote SSH rows (`Unavailable`) against a local folder, and
                // keep pre-OSC `Launch` rows anchored to `start_dir`.
                let base_dir = match &row_dir {
                    glitty_core::Directory::Local(dir) => Some(dir.as_ref().as_path()),
                    glitty_core::Directory::Launch => Some(self.pane().start_dir.as_path()),
                    glitty_core::Directory::Unavailable => None,
                };
                let Some(location) = resolve_file_location(&path, line, column, base_dir) else {
                    return false;
                };
                match self
                    .clipboard()
                    .and_then(|cb| Ok(cb.set_text(location.clone())?))
                {
                    Ok(()) => self.notify(format!("Copied path · {location}")),
                    Err(e) => self.notify(e.to_string()),
                }
                true
            }
        }
    }
    fn notify(&mut self, message: impl Into<String>) {
        self.notice = Some((Instant::now() + Duration::from_secs(4), message.into()));
        self.dirty = true
    }
    fn tab(&self) -> &TabSession {
        &self.tabs[self.active]
    }
    fn pane(&self) -> &Pane {
        &self.tab().panes[&self.tab().focused]
    }
    fn current(&self) -> &Session {
        &self.pane().session
    }
    fn session_mut(&mut self) -> &mut Session {
        let tab = &mut self.tabs[self.active];
        &mut tab.panes.get_mut(&tab.focused).unwrap().session
    }
    fn spawn(&mut self, size: Geometry) -> Option<Pane> {
        let proxy = self.proxy.clone();
        let id = self.id;
        let mut cmd = self.cmd.clone();
        if !self.tabs.is_empty() {
            cmd.cwd = self.current().child_directory(&cmd.cwd);
        }
        match Session::spawn_with(&cmd, size, self.settings.session(), move || {
            let _ = proxy.send_event(Message::Wake(id));
        }) {
            Ok(mut session) => {
                session.set_palette(&self.palette);
                Some(Pane {
                    start_dir: cmd.cwd,
                    reported_dir: None,
                    session,
                    history: Default::default(),
                    read_only: false,
                })
            }
            Err(e) => {
                self.notify(format!("Could not open {} · {e}", self.shell));
                None
            }
        }
    }
    fn save_layout(&self) -> Result {
        crate::workspace::Workspace {
            version: 1,
            active: self.active,
            tabs: self
                .tabs
                .iter()
                .map(|tab| crate::workspace::Tab {
                    name: tab.name.clone(),
                    layout: tab.layout.clone(),
                    focused: tab.focused,
                    zoom: tab.zoom,
                    read_only: tab
                        .panes
                        .iter()
                        .filter_map(|(&id, p)| p.read_only.then_some(id))
                        .collect(),
                })
                .collect(),
        }
        .save()
    }
    fn restore_layout(&mut self, saved: crate::workspace::Workspace) -> Result {
        // Only called at startup. Stage every fresh PTY before replacing state.
        if !saved.tabs.iter().all(|t| self.fits(&t.layout)) {
            return Err("Saved panes too small for this window".into());
        }
        let mut tabs = Vec::new();
        let mut next = 0;
        for t in saved.tabs {
            let mut panes = BTreeMap::new();
            for (id, mut rect) in t.layout.place(self.area) {
                if t.zoom && id == t.focused {
                    rect = self.area;
                }
                let mut pane = self
                    .spawn(rect.geometry(self.cell))
                    .ok_or("Could not start shell")?;
                pane.read_only = t.read_only.contains(&id);
                panes.insert(id, pane);
                next = next.max(id + 1);
            }
            tabs.push(TabSession {
                ordinal: tabs.len() + 1,
                name: t.name,
                id: *panes.keys().next().ok_or("Empty tab")?,
                panes,
                layout: t.layout,
                focused: t.focused,
                zoom: t.zoom,
            });
        }
        self.active = saved.active;
        self.tabs = tabs;
        self.next_id = next;
        self.notify("Layout restored · new shell sessions");
        Ok(())
    }
    // The fallback shell name belongs to the tab, not its current position.
    fn next_ordinal(&self) -> usize {
        let used: std::collections::BTreeSet<_> = self.tabs.iter().map(|t| t.ordinal).collect();
        (1..).find(|i| !used.contains(i)).unwrap()
    }
    fn open(&mut self, restart: bool) {
        let size = if restart {
            self.current().geometry()
        } else {
            self.area.geometry(self.cell)
        };
        let Some(pane) = self.spawn(size) else { return };
        if restart {
            let tab = &mut self.tabs[self.active];
            tab.panes.insert(tab.focused, pane);
        } else {
            if !self.tabs.is_empty() {
                self.current().focus(false);
            }
            let id = self.next_id;
            self.next_id += 1;
            self.tabs.push(TabSession {
                ordinal: self.next_ordinal(),
                name: None,
                id,
                panes: BTreeMap::from([(id, pane)]),
                focused: id,
                layout: Layout::Leaf(id),
                zoom: false,
            });
            self.active = self.tabs.len() - 1;
        }
        self.notice = None;
        self.dirty = true;
    }
    fn fits(&self, layout: &Layout) -> bool {
        layout.place(self.area).into_iter().all(|(_, r)| {
            let (cols, rows) = r.geometry(self.cell).size();
            cols >= 12 && rows >= 3
        })
    }
    fn split(&mut self, axis: Axis) {
        let id = self.next_id;
        let mut layout = self.tab().layout.clone();
        layout.split(self.tab().focused, id, axis);
        if !self.fits(&layout) {
            self.notify("Not enough room to split · enlarge the window or reduce font size");
            return;
        }
        let bounds = layout
            .place(self.area)
            .into_iter()
            .find(|(n, _)| *n == id)
            .unwrap()
            .1;
        let Some(pane) = self.spawn(bounds.geometry(self.cell)) else {
            return;
        };
        self.next_id += 1;
        let t = &mut self.tabs[self.active];
        t.panes.insert(id, pane);
        t.focus(id);
        t.zoom = false;
        t.layout = layout;
        t.resize(self.area, self.cell);
    }
    fn switch(&mut self, index: usize) {
        self.current().focus(false);
        self.active = index;
        self.current().focus(true);
        self.notice = None;
    }
    fn clipboard(&mut self) -> Result<&mut arboard::Clipboard> {
        if self.clipboard.is_none() {
            self.clipboard = Some(arboard::Clipboard::new()?);
        }
        Ok(self.clipboard.as_mut().unwrap())
    }
    fn input_result(&mut self, result: std::result::Result<(), String>) {
        if let Err(err) = result {
            // A later Enter must never submit a line with missing bytes.
            // Require an explicit unlock, even after the queue drains.
            let tab = &mut self.tabs[self.active];
            tab.panes.get_mut(&tab.focused).unwrap().read_only = true;
            self.notify(format!(
                "Input not sent · {err} · Review line before unlocking"
            ));
        }
    }
    fn paste(&mut self, s: String) {
        if needs_confirmation(&s) {
            self.pending = Some(Pending::Paste(self.tab().focused, s));
        } else {
            self.input_result(self.current().try_paste(&s));
        }
    }
    fn close_tab(&mut self, id: u64) -> bool {
        if let Some(index) = self.tabs.iter().position(|t| t.id == id) {
            self.tabs.remove(index);
            if self.tabs.is_empty() {
                return true;
            }
            if self.active > index {
                self.active -= 1;
            } else if self.active == index {
                self.active = index.min(self.tabs.len() - 1);
                self.current().focus(true);
            }
            self.notice = None;
        }
        false
    }
    fn apply_settings(&mut self, next: Settings, message: &str) {
        if !next.command_suggestions {
            for pane in self.tabs.iter_mut().flat_map(|tab| tab.panes.values_mut()) {
                pane.history.clear();
            }
        }
        if next.session() != self.settings.session() {
            for tab in &mut self.tabs {
                for pane in tab.panes.values_mut() {
                    pane.session.configure(next.session());
                }
            }
        }
        self.saved = next.clone();
        self.settings = next;
        self.font_changed = true;
        if self.backend != self.settings.renderer {
            self.notify("Settings applied · restart Glitty to switch renderer");
        } else {
            self.notify(message);
        }
    }
    fn action(&mut self, action: Action) -> bool {
        self.dirty = true;
        if self.pending.is_some() {
            match action {
                Action::Confirm => {
                    match self.pending.take().unwrap() {
                        Pending::Paste(id, text) => {
                            if self.tab().focused == id
                                && !self.pane().read_only
                                && !self.current().exited()
                            {
                                self.input_result(self.current().try_paste(&text));
                            }
                        }
                        Pending::CloseTab(id, _) => return self.close_tab(id),
                        Pending::Quit(_) => return true,
                    }
                    return false;
                }
                Action::Cancel => {
                    self.pending = None;
                    return false;
                }
                Action::Resize(..) | Action::Focus(_) => (),
                _ => return false,
            }
        }
        if !self.tabs.is_empty()
            && matches!(
                action,
                Action::Move(_)
                    | Action::Switch(_)
                    | Action::New
                    | Action::Next
                    | Action::Prev
                    | Action::Split(_)
                    | Action::Detach
                    | Action::MergePane
                    | Action::ClosePane
                    | Action::Close(_)
                    | Action::CloseTab
            )
        {
            self.session_mut().cancel_search();
            set_changed(self.ui.find, false);
        }
        match action {
            Action::Quit => {
                let n = self.tabs.iter().map(TabSession::live).sum();
                if n <= 1 {
                    return true;
                }
                self.pending = Some(Pending::Quit(n));
            }
            Action::Resize(w, h, cw, ch) => {
                let first = self.area.w == 0;
                self.area = Rect::window(w.min(65535), h.min(65535));
                self.cell = (cw.clamp(1., 100.), ch.clamp(1., 160.));
                for tab in &mut self.tabs {
                    tab.resize(self.area, self.cell);
                }
                if first && self.tabs.is_empty() {
                    if std::mem::take(&mut self.restore) {
                        if let Err(e) =
                            crate::workspace::Workspace::load().and_then(|w| self.restore_layout(w))
                        {
                            self.open(false);
                            self.notify(format!("Could not restore layout · {e}"));
                        }
                    } else {
                        self.open(false);
                    }
                    if let Some(warning) = self.startup_warning.take() {
                        self.notify(warning);
                    }
                    #[cfg(test)]
                    if self.backend == Backend::Wry && !crate::bench::comparing() {
                        check_model(self);
                    }
                }
            }
            Action::New => self.open(false),
            Action::Settings => self.open_preferences = true,
            Action::ToggleTheme => {
                self.settings.theme = if self.appearance == Appearance::Light {
                    Appearance::Dark
                } else {
                    Appearance::Light
                };
            }
            Action::Reload => match Settings::load() {
                Ok(next) => self.apply_settings(next, "Settings reloaded"),
                Err(e) => self.notify(format!("Settings unchanged · {e}")),
            },
            _ if self.tabs.is_empty() => (),
            Action::ReadScreen => {
                self.inspection = Some((false, glitty_core::visible_text(&self.current().frame())));
            }
            Action::Preview => {
                if let Some(png) = self.current().preview() {
                    self.inspection = Some((true, png));
                } else if self.settings.image_preview {
                    self.notify("No supported inline PNG in this pane");
                } else {
                    self.notify("Enable image_preview in settings first");
                }
            }
            Action::SaveLayout => match self.save_layout() {
                Ok(()) => self.notify("Layout saved · launch with --restore-layout"),
                Err(e) => self.notify(format!("Could not save layout · {e}")),
            },
            Action::Split(axis) => self.split(axis),
            Action::Move(d) => {
                if let Some(id) = self.tab().layout.neighbor(self.tab().focused, d, self.area) {
                    let tab = &mut self.tabs[self.active];
                    tab.focus(id);
                    if tab.zoom {
                        tab.resize(self.area, self.cell);
                    }
                }
            }
            Action::Drag(id, x, y) => {
                let mut layout = self.tab().layout.clone();
                if !self.tab().zoom && layout.drag(id, self.area, x, y) && self.fits(&layout) {
                    let tab = &mut self.tabs[self.active];
                    tab.layout = layout;
                    tab.resize(self.area, self.cell);
                }
            }
            Action::Adjust(d) => {
                let mut layout = self.tab().layout.clone();
                if layout.adjust(self.tab().focused, d) && self.fits(&layout) {
                    let tab = &mut self.tabs[self.active];
                    tab.layout = layout;
                    tab.zoom = false;
                    tab.resize(self.area, self.cell);
                }
            }
            Action::Balance | Action::Zoom => {
                let tab = &mut self.tabs[self.active];
                if matches!(action, Action::Balance) {
                    tab.layout.balance();
                    tab.zoom = false;
                } else if tab.panes.len() > 1 {
                    tab.zoom = !tab.zoom;
                }
                tab.resize(self.area, self.cell);
            }
            Action::Reorder(id, target, after) => {
                if id != target
                    && let (Some(from), Some(to)) = (
                        self.tabs.iter().position(|t| t.id == id),
                        self.tabs.iter().position(|t| t.id == target),
                    )
                {
                    let active = self.tab().id;
                    let tab = self.tabs.remove(from);
                    self.tabs
                        .insert(to + usize::from(after) - usize::from(from < to), tab);
                    self.active = self.tabs.iter().position(|t| t.id == active).unwrap();
                }
            }
            Action::TabLeft | Action::TabRight => {
                let right = matches!(action, Action::TabRight);
                let offset = if right { 1 } else { -1 };
                if let Some(index) = self.active.checked_add_signed(offset)
                    && let Some(to) = self.tabs.get(index)
                {
                    return self.action(Action::Reorder(self.tab().id, to.id, right));
                }
            }
            Action::Rename(id, name) => {
                if let Some(tab) = self.tabs.iter_mut().find(|t| t.id == id) {
                    tab.name = crate::workspace::tab_name(&name);
                }
            }
            Action::Swap | Action::Detach if self.tab().panes.len() < 2 => {
                self.notify("Split the tab to use this action");
            }
            Action::Swap => {
                let t = &mut self.tabs[self.active];
                let panes = t.layout.place(self.area);
                let i = panes.iter().position(|&(id, _)| id == t.focused).unwrap();
                t.layout.swap(t.focused, panes[(i + 1) % panes.len()].0);
                t.zoom = false;
                t.resize(self.area, self.cell);
            }
            Action::Detach => {
                let t = &mut self.tabs[self.active];
                let focused = t.focused;
                if let Some(next) = t.layout.remove(focused) {
                    let mut pane = t.panes.remove(&focused).unwrap();
                    t.focused = next;
                    t.zoom = false;
                    t.resize(self.area, self.cell);
                    pane.session.resize(self.area.geometry(self.cell));
                    let id = self.next_id;
                    self.next_id += 1;
                    self.active += 1;
                    self.tabs.insert(
                        self.active,
                        TabSession {
                            ordinal: self.next_ordinal(),
                            name: None,
                            id,
                            focused,
                            layout: Layout::Leaf(focused),
                            panes: BTreeMap::from([(focused, pane)]),
                            zoom: false,
                        },
                    );
                    self.notice = None;
                }
            }
            Action::MergePane => {
                fn layout_depth(layout: &Layout) -> u8 {
                    match layout {
                        Layout::Leaf(_) => 0,
                        Layout::Split { children, .. } => {
                            1 + layout_depth(&children[0]).max(layout_depth(&children[1]))
                        }
                    }
                }
                if self.tabs.len() < 2 {
                    self.notify("Open another tab to move this pane into");
                } else {
                    let target = (self.active + 1) % self.tabs.len();
                    let target_tab_id = self.tabs[target].id;
                    let focused = self.tab().focused;
                    let dest_focus = self.tabs[target].focused;
                    let candidate = [Axis::Columns, Axis::Rows].into_iter().find_map(|axis| {
                        let mut next = self.tabs[target].layout.clone();
                        next.split(dest_focus, focused, axis);
                        (layout_depth(&next) <= 16 && self.fits(&next)).then_some(next)
                    });
                    let Some(next_layout) = candidate else {
                        self.notify("Not enough room in the next tab to merge this pane");
                        return false;
                    };
                    let pane =
                        if let Some(surviving) = self.tabs[self.active].layout.remove(focused) {
                            let src = &mut self.tabs[self.active];
                            let pane = src.panes.remove(&focused).unwrap();
                            src.focused = surviving;
                            src.zoom = false;
                            src.resize(self.area, self.cell);
                            pane
                        } else {
                            let mut removed = self.tabs.remove(self.active);
                            removed.panes.remove(&focused).unwrap()
                        };
                    let dst_index = self
                        .tabs
                        .iter()
                        .position(|t| t.id == target_tab_id)
                        .unwrap();
                    // `focused` remains the active window pane before and after
                    // the transfer, while background siblings stay unfocused.
                    let dst = &mut self.tabs[dst_index];
                    dst.panes.insert(focused, pane);
                    dst.layout = next_layout;
                    dst.focused = focused;
                    dst.zoom = false;
                    dst.resize(self.area, self.cell);
                    self.active = dst_index;
                    self.notice = None;
                }
            }
            Action::ClosePane => {
                let tab = &mut self.tabs[self.active];
                let id = tab.focused;
                if let Some(next) = tab.layout.remove(id) {
                    tab.focus(next);
                    tab.panes.remove(&id);
                    tab.zoom = false;
                    tab.resize(self.area, self.cell);
                } else {
                    return self.action(Action::CloseTab);
                }
            }
            Action::CloseTab => return self.action(Action::Close(self.tab().id)),
            Action::Close(id) => {
                if let Some(tab) = self.tabs.iter().find(|t| t.id == id) {
                    let n = tab.live();
                    if n <= 1 {
                        return self.close_tab(id);
                    }
                    self.pending = Some(Pending::CloseTab(id, n));
                }
            }
            Action::Switch(id) => {
                if let Some(index) = self.tabs.iter().position(|t| t.id == id) {
                    self.switch(index)
                }
            }
            Action::Next => self.switch((self.active + 1) % self.tabs.len()),
            Action::Prev => self.switch((self.active + self.tabs.len() - 1) % self.tabs.len()),
            Action::Find => set_changed(self.ui.find, true),
            Action::ClearFind => self.session_mut().cancel_search(),
            Action::EndFind => {
                self.session_mut().cancel_search();
                set_changed(self.ui.find, false);
                self.notice = None;
            }
            Action::Search {
                text,
                backward,
                repeat,
                regex,
                sensitive,
            } => {
                self.session_mut().search(Search {
                    text: &text,
                    backward,
                    repeat,
                    regex,
                    case_sensitive: sensitive,
                });
            }
            Action::ReadOnly => {
                let tab = &mut self.tabs[self.active];
                let p = tab.panes.get_mut(&tab.focused).unwrap();
                p.read_only = !p.read_only;
            }
            Action::Text(_) | Action::Key(..) | Action::Paste if self.pane().read_only => {
                self.notify("Read only · Ctrl+Shift+R to unlock")
            }
            Action::Key(key, ctrl, alt, shift, event) => {
                if event == 1 && key == "Enter" && self.current().exited() {
                    self.open(true);
                } else {
                    if self.settings.command_suggestions && event == 1 && !ctrl && !alt && !shift {
                        let tab = &mut self.tabs[self.active];
                        let pane = tab.panes.get_mut(&tab.focused).unwrap();
                        if key == "Enter" {
                            let result = pane.session.try_submit_command(&mut pane.history);
                            self.input_result(result);
                            return false;
                        } else if key == "ArrowRight" {
                            let accepted = self.ui.panes.with(|views| {
                                views
                                    .iter()
                                    .find(|view| view.focused && view.id == tab.focused)
                                    .and_then(|view| view.suggestion.as_ref())
                                    .map_or(Ok(false), |shown| {
                                        pane.session.try_accept_suggestion(&pane.history, shown)
                                    })
                            });
                            if accepted != Ok(false) {
                                self.input_result(accepted.map(|_| ()));
                                return false;
                            }
                        }
                    }
                    self.input_result(self.current().try_key_event(&key, ctrl, alt, shift, event));
                }
            }
            Action::Scroll(lines) => self.scroll(lines),
            Action::Jump(bottom) => self.current().jump(bottom),
            Action::Prompt(previous) => {
                if !self.current().prompt(previous) {
                    self.notify("No more prompt marks · requires OSC 133");
                }
            }
            Action::Focus(state) => {
                if !state {
                    self.pointer_override = None;
                }
                self.current().focus(state);
            }
            Action::Text(s) => self.input_result(self.current().try_input(s)),
            Action::Pointer {
                pane,
                col,
                row,
                right,
                clicks,
                button,
                release,
                shift,
                ctrl,
                alt,
                wheel,
            } => {
                if !self.tab().panes.contains_key(&pane)
                    || (self.tab().zoom && self.tab().focused != pane)
                {
                    return false;
                }
                let xterm_button =
                    button | (u8::from(shift) << 2) | (u8::from(alt) << 3) | (u8::from(ctrl) << 4);
                if self.tab().focused != pane {
                    if wheel != 0 {
                        let p = &self.tab().panes[&pane];
                        if p.read_only {
                            p.session.scroll_history(wheel)
                        } else if shift
                            || !p
                                .session
                                .report_mouse(col, row, xterm_button, release, wheel)
                        {
                            p.session.scroll(wheel);
                        }
                        return false;
                    }
                    if release || clicks == 0 {
                        self.pointer_override = None;
                        return false;
                    }
                    self.tabs[self.active].focus(pane);
                    self.notice = None;
                }
                if wheel != 0 {
                    if !shift
                        && !self.pane().read_only
                        && self
                            .current()
                            .report_mouse(col, row, xterm_button, release, wheel)
                    {
                        return false;
                    }
                    self.scroll(wheel);
                    return false;
                }
                if release {
                    if self.pointer_override.take().is_some() {
                        return false;
                    }
                    let _ = !shift
                        && !self.pane().read_only
                        && self.current().report_mouse(col, row, xterm_button, true, 0);
                    return false;
                }
                if button == 32 && clicks == 0 {
                    match self.pointer_override {
                        Some(PointerOverride::Link) => return false,
                        Some(PointerOverride::BlockSelect) => {
                            self.current().select_with(col, row, right, 0, true);
                            return false;
                        }
                        None => {}
                    }
                } else if button == 0 && clicks >= 1 && ctrl && !alt {
                    self.pointer_override = None;
                    if self.try_activate_link(col, row) {
                        self.pointer_override = Some(PointerOverride::Link);
                        return false;
                    }
                } else if button == 0 && clicks == 1 && alt && !ctrl {
                    self.pointer_override = Some(PointerOverride::BlockSelect);
                    self.current().select_with(col, row, right, 1, true);
                    return false;
                } else if clicks > 0 {
                    self.pointer_override = None;
                }
                if !shift
                    && !self.pane().read_only
                    && self
                        .current()
                        .report_mouse(col, row, xterm_button, false, 0)
                {
                    return false;
                }
                if matches!(button, 0 | 32) {
                    self.current().select_with(col, row, right, clicks, false);
                }
            }
            Action::Copy => match self.current().selected().filter(|s| !s.is_empty()) {
                Some(s) => match self.clipboard().and_then(|cb| Ok(cb.set_text(s)?)) {
                    Ok(()) => self.notify("Copied selection"),
                    Err(e) => self.notify(e.to_string()),
                },
                None => self.notify("Select text to copy"),
            },
            Action::CopyLastOutput | Action::CopyPromptOutput => {
                use glitty_core::marks::CommandOutputError as E;
                let is_last = matches!(action, Action::CopyLastOutput);
                let result = if is_last {
                    self.current().last_command_output()
                } else {
                    self.current().navigated_command_output()
                };
                match result {
                    Ok(out) => match self.clipboard().and_then(|cb| Ok(cb.set_text(out)?)) {
                        Ok(()) => self.notify(if is_last {
                            "Copied last command output"
                        } else {
                            "Copied selected prompt output"
                        }),
                        Err(e) => self.notify(e.to_string()),
                    },
                    Err(E::AlternateScreen) => {
                        self.notify("Command output unavailable on alternate screen")
                    }
                    Err(E::NoMarkedCommand) => self.notify("No marked command · requires OSC 133"),
                    Err(E::NoNavigatedPrompt) => {
                        self.notify("Navigate to a prompt first · Ctrl+Shift+ArrowUp")
                    }
                    Err(E::CommandRunning) => self.notify(if is_last {
                        "Last command is still running"
                    } else {
                        "Selected command is still running"
                    }),
                    Err(E::EmptyOutput) => self.notify(if is_last {
                        "Last command produced no output"
                    } else {
                        "Selected command produced no output"
                    }),
                }
            }
            Action::Paste => match self.clipboard().and_then(|cb| Ok(cb.get_text()?)) {
                Ok(s) => self.paste(s),
                Err(_) => self.notify("No clipboard text available"),
            },
            Action::Confirm | Action::Cancel => (),
        }
        false
    }
    fn scroll(&self, lines: i32) {
        if self.pane().read_only {
            self.current().scroll_history(lines)
        } else {
            self.current().scroll(lines)
        }
    }
    fn paint(&mut self) {
        self.dirty = false;
        if self.tabs.is_empty() {
            set_changed(self.ui.state, "No session".into());
            set_changed(
                self.ui.title,
                self.notice
                    .as_ref()
                    .map(|(_, s)| s.clone())
                    .unwrap_or_else(|| "Press + to start a session".into()),
            );
            return;
        }
        let session = self.current();
        let (cols, rows) = session.geometry().size();
        let offset = session.offset();
        let (title, kind) = if let Some((_, msg)) = &self.notice {
            (msg.clone(), "title info")
        } else if session.exited() {
            ("Process exited · Enter to restart".into(), "title info")
        } else if offset > 0 {
            (format!("{offset} lines above bottom"), "title info")
        } else if let Some(dir) = &self.pane().reported_dir {
            (dir.display().to_string(), "title")
        } else if session.title().is_empty()
            || session.title().to_ascii_lowercase().ends_with(".exe")
        {
            (self.pane().start_dir.display().to_string(), "title")
        } else {
            (session.title().into(), "title shell")
        };
        set_changed(self.ui.title_class, kind.to_owned());
        let tabs = self
            .tabs
            .iter()
            .enumerate()
            .map(|(i, t)| {
                let pane = &t.panes[&t.focused];
                let dir = &pane.reported_dir;
                let label = t
                    .name
                    .clone()
                    .or_else(|| dir.as_ref()?.file_name()?.to_str().map(str::to_owned))
                    .unwrap_or_else(|| {
                        if t.ordinal == 1 {
                            self.shell.clone()
                        } else {
                            format!("{} {}", self.shell, t.ordinal)
                        }
                    });
                Tab {
                    id: t.id,
                    label,
                    active: i == self.active,
                    count: t.panes.len(),
                    locked: pane.read_only,
                    exited: pane.session.exited(),
                    powershell: self.shell.starts_with("PowerShell"),
                }
            })
            .collect();
        let tab = self.tab();
        let views = tab
            .visible(self.area)
            .into_iter()
            .map(|(id, rect)| {
                let pane = &tab.panes[&id];
                let hint = (id == tab.focused
                    && !pane.read_only
                    && self.settings.command_suggestions
                    && self.pending.is_none()
                    && !self.ui.find.get())
                .then(|| pane.session.suggested_frame(&pane.history))
                .flatten();
                let (runs, suggestion) = match hint {
                    Some((runs, hint)) => (runs, Some(hint)),
                    None => (pane.session.frame(), None),
                };
                ui::PaneView {
                    id,
                    rect,
                    focused: id == tab.focused,
                    multiple: tab.panes.len() > 1 && !tab.zoom,
                    report_all: tab.panes[&id].session.report_all_keys(),
                    runs,
                    suggestion,
                }
            })
            .collect();
        set_changed(self.ui.tabs, tabs);
        set_changed(self.ui.panes, views);
        let mut dividers = vec![];
        if !tab.zoom {
            tab.layout.dividers(self.area, &mut dividers);
        }
        set_changed(self.ui.dividers, dividers);
        let mut state = if session.exited() {
            "Exited"
        } else if self.pane().read_only {
            "Read only"
        } else {
            "Local"
        }
        .to_string();
        if tab.zoom {
            state.push_str(" · Zoomed");
        }
        if session.has_image() {
            state.push_str(" · PNG");
        }
        if let Some(code) = session.exit_status() {
            state.push_str(&format!(" · Exit {code}"));
        }
        let pane_index = tab
            .layout
            .place(self.area)
            .iter()
            .position(|(id, _)| *id == tab.focused)
            .unwrap_or(0);
        set_changed(
            self.ui.position,
            if tab.panes.len() > 1 {
                format!("Pane {} / {}", pane_index + 1, tab.panes.len())
            } else {
                String::new()
            },
        );
        set_changed(self.ui.state, state);
        set_changed(self.ui.title, title);
        set_changed(self.ui.matches, session.search_label());
        set_changed(self.ui.size, format!("{cols} × {rows}"));
        set_changed(
            self.ui.warning,
            self.pending
                .as_ref()
                .map(Pending::description)
                .unwrap_or_default(),
        );
    }
    fn handle(&mut self, msg: Message, app: Option<&WindowApp>) -> Result<bool> {
        match msg {
            Message::Ipc(s) if s.starts_with("glitty:") => {
                if let Ok(action) = serde_json::from_str(&s[7..]) {
                    return Ok(self.action(action));
                }
            }
            Message::Ipc(s) => {
                let Some(app) = app else { return Ok(false) };
                app.renderer().receive(&s)?;
                #[cfg(test)]
                if !app.renderer().in_flight()
                    && let Some(start) = self.metrics.ack()
                    && crate::bench::comparing()
                {
                    return Ok(self.metrics.compare.observe(&self.ui, start, "Wry"));
                }
            }
            Message::Preferences(..) => (),
            Message::Action(a) => return Ok(self.action(a)),
            Message::Wake(_) => {
                for (index, t) in self.tabs.iter_mut().enumerate() {
                    for p in t.panes.values_mut() {
                        if p.session.poll() {
                            let dir = p.session.directory();
                            self.dirty |=
                                index == self.active || p.session.exited() || p.reported_dir != dir;
                            p.reported_dir = dir;
                        }
                    }
                }
                #[cfg(test)]
                if self.backend == Backend::Wry
                    && !crate::bench::comparing()
                    && !crate::bench::enabled()
                    && !self.tabs.is_empty()
                {
                    check_resize_and_search(self);
                }
            }
        }
        Ok(false)
    }
    fn flush(&mut self, app: &WindowApp, web: &WebView) -> Result<()> {
        #[cfg(test)]
        let start = Instant::now();
        if std::mem::take(&mut self.font_changed) {
            web.evaluate_script(&self.settings.script())?;
        }
        if let Some((is_image, value)) = self.inspection.take() {
            let data = serde_json::to_string(&value)?;
            web.evaluate_script(&format!("window.glittyInspect({is_image},{data});"))?;
        }
        let renderer = app.renderer();
        if self.dirty && !renderer.in_flight() {
            self.paint();
        }
        let turn = app.app().settle(glory::App::DEFAULT_SETTLE_PASSES)?;
        if turn.pending {
            let _ = self.proxy.send_event(Message::Wake(self.id));
        }
        if let Some(script) = app.renderer().take_script()? {
            #[cfg(test)]
            self.metrics.sent(start, script.len());
            web.evaluate_script(&script)?;
        }
        Ok(())
    }
}

fn set_changed<T: PartialEq + 'static>(slot: glory::Cage<T>, next: T) {
    if slot.with(|old| *old != next) {
        slot.revise(|old| *old = next);
    }
}

// Windows in this group share a UI thread and GPU resources. PTYs, event
// routing, settings panels and redraw deadlines stay local to each window.
struct Host {
    panel: Option<Preferences>,
    native: Option<apace::Native>,
    desktop: Desktop,
    window: std::sync::Arc<tao::window::Window>,
    system_theme: tao::window::Theme,
    preferred: Option<tao::window::Theme>,
    opacity: f64,
}
impl Host {
    fn sibling(
        &self,
        target: &tao::event_loop::EventLoopWindowTarget<Message>,
        gpu: bool,
    ) -> Result<Self> {
        let parent = &self.desktop;
        let mut cmd = parent.cmd.clone();
        if !parent.tabs.is_empty() {
            cmd.cwd = parent.current().child_directory(&cmd.cwd);
        }
        let settings = parent.settings.clone();
        let preferred = settings.theme.native();
        let opacity = settings.background_opacity;
        let builder = WindowBuilder::new()
            .with_title("Glitty")
            .with_window_icon(Some(ui::icon()))
            .with_theme(preferred)
            .with_inner_size(LogicalSize::new(1060., 680.))
            .with_min_inner_size(LogicalSize::new(440., 240.));
        #[cfg(all(test, windows))]
        let builder = builder.with_focused(false);
        let window = std::sync::Arc::new(builder.build(target)?);
        let system_theme = window.theme();
        let (native, ui) = apace::Native::new(window.clone(), gpu)?;
        let mut desktop = Desktop::new(
            cmd,
            window.id(),
            parent.proxy.clone(),
            settings,
            None,
            ui,
            Backend::Native,
        )?;
        desktop.appearance = desktop.settings.theme.resolve(system_theme);
        Ok(Self {
            panel: None,
            native: Some(native),
            desktop,
            window,
            system_theme,
            preferred,
            opacity,
        })
    }
    fn owns(&self, id: tao::window::WindowId) -> bool {
        self.window.id() == id || self.panel.as_ref().is_some_and(|p| p.id() == id)
    }
    fn deadline(&self) -> Option<Instant> {
        let release = self.native.as_ref().and_then(|n| n.sleep_at);
        self.desktop
            .notice
            .as_ref()
            .map(|(t, _)| *t)
            .into_iter()
            .chain(release)
            .min()
    }
}

pub fn run(cmd: Command, restore: bool) -> Result<()> {
    run_with(cmd, restore, None)
}

pub(crate) fn run_with(cmd: Command, restore: bool, forced: Option<Backend>) -> Result<()> {
    // The Windows test harness can run the Wry and Native window probes on
    // different threads. Keep their Tao lifetimes disjoint, through teardown.
    // Production windows share the application's single event loop.
    #[cfg(all(test, windows))]
    static WINDOW_PROBE: std::sync::Mutex<()> = std::sync::Mutex::new(());
    #[cfg(all(test, windows))]
    let _probe = WINDOW_PROBE.lock().unwrap_or_else(|err| err.into_inner());
    let mut event_builder = EventLoopBuilder::<Message>::with_user_event();
    #[cfg(all(test, windows))]
    tao::platform::windows::EventLoopBuilderExtWindows::with_any_thread(&mut event_builder, true);
    let mut events = event_builder.build();
    let (settings, startup_warning) = if cfg!(test) {
        let mut settings = Settings::default();
        if std::env::var("GLITTY_HINTS").as_deref() == Ok("off") {
            settings.command_suggestions = false;
        }
        (settings, None)
    } else {
        match Settings::load() {
            Ok(s) => (s, None),
            Err(e) => (
                Settings::default(),
                Some(format!("Using default settings · {e}")),
            ),
        }
    };

    let backend = forced.unwrap_or_else(|| settings.renderer.selected());
    #[cfg(test)]
    let gpu = std::env::var("GLITTY_COMPARE").as_deref() == Ok("gpu")
        || std::env::var_os("GLITTY_TEST_GPU_FAILOVER").is_some();
    #[cfg(not(test))]
    let gpu = settings.native_gpu;
    let integrated = backend == Backend::Wry && cfg!(windows) && !settings.native_titlebar;
    let preferred = settings.theme.native();
    let opacity = settings.background_opacity;
    let builder = WindowBuilder::new();
    #[cfg(windows)]
    let builder = tao::platform::windows::WindowBuilderExtWindows::with_undecorated_shadow(
        builder, integrated,
    );
    #[cfg(all(test, windows))]
    let builder = builder
        .with_visible(crate::bench::comparing())
        .with_focused(false);
    let window = builder
        .with_decorations(!integrated)
        .with_title("Glitty")
        .with_window_icon(Some(ui::icon()))
        .with_theme(preferred)
        .with_inner_size(LogicalSize::new(1060., 680.))
        .with_min_inner_size(LogicalSize::new(440., 240.))
        .with_transparent(backend == Backend::Wry)
        .build(&events)?;
    let window = std::sync::Arc::new(window);
    let (app, native, ui) = match backend {
        Backend::Wry => {
            let app = WindowApp::new();
            let ui = ui::mount(&app, events.create_proxy())?;
            (Some(app), None, ui)
        }
        Backend::Native => {
            let (native, ui) = apace::Native::new(window.clone(), gpu)?;
            (None, Some(native), ui)
        }
    };
    let mut desktop = Desktop::new(
        cmd,
        window.id(),
        events.create_proxy(),
        settings,
        startup_warning,
        ui,
        backend,
    )?;
    desktop.restore = restore;
    let system_theme = window.theme();
    desktop.appearance = desktop.settings.theme.resolve(system_theme);
    let theme = desktop.appearance.name();
    let percent = opacity * 100.;
    let ipc = events.create_proxy();
    let profile =
        std::env::var_os("LOCALAPPDATA").map(|p| PathBuf::from(p).join("Glitty").join("WebView"));
    // Native terminals don't instantiate the system WebView until Settings opens.
    #[cfg(test)]
    let profile = std::env::var_os("GLITTY_BENCH_PROFILE")
        .map(PathBuf::from)
        .or(profile);
    let mut context = std::cell::LazyCell::new(|| wry::WebContext::new(profile));
    let web = if let Some(app) = &app {
        let html = format!(
            r#"<!doctype html><html data-frame="{integrated}" data-theme="{theme}" style="--opacity:{percent}%"><head><meta charset="utf-8">
        <meta http-equiv="Content-Security-Policy" content="default-src 'none'; img-src data:; style-src 'unsafe-inline'; base-uri 'none'; form-action 'none'">
        <style>{}</style><style id="glory-author">{}{}</style></head>
        <body><div id="glory-root"></div></body></html>"#,
            glory::html::BASE_CSS,
            glitty_core::VIEWPORT_CSS,
            include_str!("style.css")
        );
        let url = if cfg!(windows) {
            "http://glitty.localhost/index.html"
        } else {
            "glitty://localhost/index.html"
        };
        let builder = WebViewBuilder::new_with_web_context(&mut context)
            .with_transparent(true)
            .with_initialization_script(app.renderer().initialization_script())
            .with_devtools(false)
            .with_initialization_script(desktop.settings.script())
            .with_initialization_script(include_str!("controls.js"))
            .with_initialization_script(include_str!("chrome.js"))
            .with_initialization_script(include_str!("input.js"))
            .with_custom_protocol("glitty".into(), move |_, req| {
                let valid = req.method() == "GET" && req.uri().path() == "/index.html";
                wry::http::Response::builder()
                    .status(if valid { 200 } else { 404 })
                    .header("Content-Type", "text/html; charset=utf-8")
                    .body(std::borrow::Cow::Owned(if valid {
                        html.as_bytes().to_vec()
                    } else {
                        Vec::new()
                    }))
                    .unwrap()
            })
            .with_navigation_handler(move |next| next == url)
            .with_new_window_req_handler(|_, _| wry::NewWindowResponse::Deny)
            .with_ipc_handler(move |req| {
                let _ = ipc.send_event(Message::Ipc(req.into_body()));
            })
            .with_url(url);
        #[cfg(windows)]
        let builder = wry::WebViewBuilderExtWindows::with_browser_accelerator_keys(builder, false);
        #[cfg(test)]
        let builder = builder.with_initialization_script(if crate::bench::comparing() {
            ""
        } else if crate::bench::enabled() {
            include_str!("bench.js")
        } else if crate::bench::preview() {
            include_str!("preview.js")
        } else {
            include_str!("render_test.js")
        });
        #[cfg(target_os = "linux")]
        let web = {
            use tao::platform::unix::WindowExtUnix;
            use wry::WebViewBuilderExtUnix;
            builder.build_gtk(window.default_vbox().ok_or("Missing GTK container")?)?
        };
        #[cfg(not(target_os = "linux"))]
        let web = builder.build(window.as_ref())?;
        #[cfg(test)]
        if let Ok(scale) = std::env::var("GLITTY_SCALE") {
            web.zoom(scale.parse()?)?;
        }
        Some(web)
    } else {
        None
    };
    let mut result = Ok(());
    let mut maximized = false;
    #[cfg(test)]
    let deadline = Instant::now() + Duration::from_secs(25);
    #[cfg(test)]
    let lifecycle = std::env::var_os("GLITTY_LIFECYCLE").is_some();
    #[cfg(test)]
    let mut multi = Multi::from_env();
    let mut hosts = vec![Host {
        panel: None,
        native,
        desktop,
        window,
        system_theme,
        preferred,
        opacity,
    }];
    #[cfg(test)]
    let mut cancelled = false;
    events.run_return(|event, target, flow| {
        *flow=ControlFlow::Wait;
        #[cfg(test)]
        {
            *flow = ControlFlow::WaitUntil(if lifecycle || multi.is_some() {
                Instant::now() + Duration::from_millis(15)
            } else {
                deadline
            });
            if Instant::now() >= deadline {
                result = Err(format!("{backend:?} renderer timed out").into());
                *flow = ControlFlow::Exit;
                return;
            }
        }
        // MainEventsCleared services every window. All other events have
        // a single owner, including wakeups from a window's PTY readers.
        let owner=match &event {
            Event::WindowEvent{window_id,..}|Event::RedrawRequested(window_id)
            |Event::UserEvent(Message::Preferences(window_id,_)|Message::Wake(window_id))=>Some(*window_id),
            _=>None,
        };
        let all=matches!(event,Event::MainEventsCleared);
        let mut single = Some(event);
        for index in (0..hosts.len()).rev(){
            let event=if all{Event::MainEventsCleared}else{
                if !owner.map_or(index == 0, |id| hosts[index].owns(id)) { continue; }
                let Some(owned) = single.take() else { break };
                owned
            };
            let Host{desktop,native,window,panel,system_theme,preferred,opacity}=&mut hosts[index];
            let step = match event {
                Event::WindowEvent { window_id, event, .. } if window_id != window.id() => {
                    if matches!(event, WindowEvent::CloseRequested)
                        && panel.as_ref().is_some_and(|p|p.id()==window_id) {
                        *panel = None;
                        window.set_focus();
                    }
                    Ok(false)
                }
                #[cfg(test)]
                Event::UserEvent(Message::Preferences(_, text)) if text.starts_with("test:") => {
                    if text=="test:ready" {
                        #[cfg(windows)]
                        if crate::bench::preview() {
                            panel.as_ref().unwrap().snapshot().unwrap();
                            *flow = ControlFlow::Exit;
                            return;
                        }
                        Ok(false)
                    } else if text=="test:prepared" {
                        if cancelled || backend==Backend::Native {
                            panel.as_ref().unwrap().press("save");
                        } else {
                            web.as_ref().unwrap().evaluate_script("window.testTheme(true)").unwrap();
                        }
                        Ok(false)
                    } else { Err(text.into()) }
                }
                Event::UserEvent(Message::Preferences(id, text)) => {
                    if let Some(p) = panel.as_mut().filter(|p|p.id()==id) {
                        match p.update(&text, &desktop.saved) {
                            Ok(Update::Close) => {
                                *panel = None;
                                window.set_focus();
                                #[cfg(test)]
                                {
                                    cancelled=true;
                                    web.as_ref().unwrap().evaluate_script("window.testTheme(false)").unwrap();
                                }
                            }
                            Ok(Update::Saved(next)) => {
                                let msg = if next.renderer != backend || (backend==Backend::Native && next.native_gpu!=desktop.settings.native_gpu) {
                                    "Saved · restart Glitty to switch renderer"
                                } else if backend==Backend::Wry && cfg!(windows) && next.native_titlebar == integrated {
                                    "Saved · restart to change the title bar"
                                } else { "Settings saved" };
                                desktop.apply_settings(next,msg);
                                #[cfg(test)]
                                {
                                    assert_eq!(desktop.settings.theme, Appearance::Dusk);
                                    assert_eq!(desktop.settings.background_opacity,0.76);
                                    assert!(desktop.settings.native_titlebar);
                                    assert_ne!(desktop.settings.renderer,backend);
                                    assert_eq!(desktop.settings.native_gpu,backend==Backend::Wry);
                                    assert_eq!(desktop.settings.ansi[&Appearance::Dusk].0[1],0xfbb123);
                                    *flow=ControlFlow::Exit;
                                }
                                *panel = None;
                                window.set_focus();
                            }
                            Ok(Update::Preview) => (),
                            Err(err) => p.error(&err.to_string()),
                        }
                    }
                    Ok(false)
                }
                #[cfg(test)]
                Event::UserEvent(Message::Ipc(s)) if s.starts_with("render-test:") => {
                    if s == "render-test:preview" && matches!(std::env::var("GLITTY_UI_SNAPSHOT").as_deref(),Ok("settings"|"colors"|"renderer")) {
                        desktop.action(Action::Settings);
                        Ok(false)
                    } else if s == "render-test:preview" {
                        #[cfg(windows)]
                        crate::bench::capture(web.as_ref().unwrap()).unwrap();
                        Ok(true)
                    } else if s.starts_with("render-test:bench") {
                        desktop.metrics.report(&s);
                        Ok(true)
                    } else if let Some(ratio) = s.strip_prefix("render-test:ok ") {
                        let measured = ratio.parse::<f64>().unwrap() / window.scale_factor();
                        let expected =
                            std::env::var("GLITTY_SCALE").map_or(1., |s| s.parse::<f64>().unwrap());
                        println!("WebView zoom {measured:.3} (requested {expected})");
                        // WebView2 and Tao can round host DPI differently. Compare
                        // relative error, which scales with the requested page zoom.
                        #[cfg(windows)]
                        assert!((measured / expected - 1.).abs() < 0.025);
                        assert_eq!(desktop.current().selected().as_deref(), Some("中"));
                        let focused = desktop.tab().focused;
                        let pid = pane_pid(desktop.pane()).unwrap();
                        desktop.action(Action::Detach);
                        assert_eq!(desktop.tabs.len(), 2);
                        assert_eq!(desktop.tab().focused, focused);
                        assert_eq!(pane_pid(desktop.pane()).as_ref(), Some(&pid));
                        assert!(!desktop.current().exited());
                        let (first, second) = (desktop.tabs[0].id,desktop.tabs[1].id);
                        desktop.action(Action::Reorder(first,second,true));
                        assert_eq!(desktop.active,0);
                        assert_eq!(desktop.tabs[1].id,first);
                        desktop.action(Action::TabRight);
                        assert_eq!(desktop.active,1);
                        assert_eq!(desktop.tab().focused,focused);
                        assert_eq!(pane_pid(desktop.pane()).as_ref(),Some(&pid));
                        web.as_ref().unwrap().evaluate_script("window.testTabDrag()").unwrap();
                        Ok(false)
                    } else if s=="render-test:cancel" {
                        panel.as_ref().unwrap().press("cancel");
                        Ok(false)
                    } else if s=="render-test:reopen" {
                        assert!(cancelled && panel.is_none());
                        desktop.action(Action::Settings);
                        Ok(false)
                    } else if s=="render-test:drag" {
                        assert_eq!(desktop.active,0);
                        desktop.action(Action::Settings);
                        Ok(false)
                    } else {
                        Err(s.into())
                    }
                }
                Event::WindowEvent {
                    event: WindowEvent::ThemeChanged(theme),
                    ..
                } => {
                    *system_theme = theme;
                    Ok(false)
                }
                Event::WindowEvent {
                    event: WindowEvent::CloseRequested,
                    ..
                } => Ok(desktop.action(Action::Quit)),
                Event::UserEvent(Message::Ipc(s)) if integrated && s.starts_with("frame:") => {
                    match &s[6..] {
                        "minimize" => window.set_minimized(true),
                        "maximize" => window.set_maximized(!window.is_maximized()),
                        edge if !window.is_maximized() => {
                            use tao::window::ResizeDirection::*;
                            let direction = match edge {
                                "n" => Some(North),
                                "s" => Some(South),
                                "e" => Some(East),
                                "w" => Some(West),
                                "ne" => Some(NorthEast),
                                "nw" => Some(NorthWest),
                                "se" => Some(SouthEast),
                                "sw" => Some(SouthWest),
                                _ => None,
                            };
                            if let Some(dir) = direction {
                                let _ = window.drag_resize_window(dir);
                            }
                        }
                        _ => (),
                    }
                    Ok(false)
                }
                Event::WindowEvent {
                    event: WindowEvent::Resized(_),
                    ..
                } if integrated && maximized != window.is_maximized() => {
                    maximized = window.is_maximized();
                    web.as_ref().unwrap().evaluate_script(&format!("window.glittyMaximized?.({maximized})"))
                        .map(|_| false)
                        .map_err(Into::into)
                }
                Event::UserEvent(Message::Ipc(ref msg)) if panel.is_some() && matches!(msg.as_str(), "glitty:\"reload\"" | "glitty:\"toggletheme\"") => {
                    panel.as_ref().unwrap().focus();
                    Ok(false)
                }
                Event::UserEvent(msg) => desktop.handle(msg,app.as_ref()),
                Event::WindowEvent{event,..} if native.is_some()=> {
                    native.as_mut().unwrap().input(desktop,event,panel.is_some())
                }
                Event::RedrawRequested(_) if native.is_some()=>{
                    native.as_mut().unwrap().present().map(|changed|{
                        if changed{desktop.notify("GPU unavailable · switched to CPU");}
                        false
                    })
                }
                Event::MainEventsCleared => {
                    #[cfg(test)]
                    if lifecycle && desktop.metrics.compare.tick(window) {
                        desktop.dirty=true;
                    }
                    if desktop.notice.as_ref().is_some_and(|(at,_)|Instant::now()>=*at){
                        desktop.notice=None;
                        desktop.dirty=true;
                    }
                    if std::mem::take(&mut desktop.open_preferences) {
                        if let Some(panel) = &panel {
                            panel.focus();
                        } else {
                            match Preferences::open(target, &mut context, &desktop.settings, backend, native.as_ref().map(|n| n.adapter()), desktop.proxy.clone()) {
                                Ok(p) => *panel = Some(p),
                                Err(e) => desktop.notify(format!("Cannot open settings · {e}")),
                            }
                        }
                    }
                    let (choice, alpha, ansi) = panel.as_ref().map(|p|(p.preview.0,p.preview.1,&p.preview.2))
                        .unwrap_or((desktop.settings.theme,desktop.settings.background_opacity,&desktop.settings.ansi));
                    if *preferred != choice.native() {
                        *preferred = choice.native();
                        window.set_theme(*preferred);
                        if preferred.is_none() {
                            *system_theme=window.theme();
                        }
                    }
                    let resolved = choice.resolve(*system_theme);
                    let mut palette=*resolved.palette();
                    if let Some(colors)=ansi.get(&resolved) {
                        palette=palette.with_ansi(colors.0);
                    }
                    if palette != desktop.palette {
                        desktop.palette=palette;
                        for t in &mut desktop.tabs {
                            for p in t.panes.values_mut() {
                                p.session.set_palette(&palette);
                            }
                        }
                        desktop.dirty = true;
                    }
                    if resolved != desktop.appearance || alpha != *opacity {
                        desktop.appearance = resolved;
                        *opacity = alpha;
                        if let Some(web)=&web && let Err(err) = web.evaluate_script(&format!(
                            "document.documentElement.dataset.theme='{}'; document.documentElement.style.setProperty('--opacity','{}%')",
                            resolved.name(),alpha*100.
                        )) {
                            result = Err(err.into());
                            *flow = ControlFlow::Exit;
                            return;
                        }
                    }
                    match (&app,&web,native) {
                        (Some(app),Some(web),None)=>desktop.flush(app,web).map(|_|false),
                        (None,None,Some(native))=>native.update(desktop),
                        _=>unreachable!("exactly one renderer is mounted")
                    }
                }
                _ => Ok(false),
            };
            match step {
                Ok(true)=>{hosts.remove(index);}
                Ok(false)=>{
                    if std::mem::take(&mut desktop.new_window){
                        match hosts[index].sibling(target,gpu) {
                            Ok(host)=>hosts.push(host),
                            Err(err)=>hosts[index].desktop.notify(format!("Cannot open window · {err}")),
                        }
                    }
                }
                Err(err)=>{
                    if hosts.len()==1{result=Err(err);*flow=ControlFlow::Exit;return;}
                    eprintln!("Glitty window error: {err}");
                    hosts.remove(index);
                }
            }
        }
        #[cfg(test)]
        if all && let Some(test)=&mut multi && test.advance(&mut hosts).unwrap(){
            *flow=ControlFlow::Exit;
            return;
        }
        if hosts.is_empty(){*flow=ControlFlow::Exit;}
        else if let Some(at)=hosts.iter().filter_map(Host::deadline).min()
            && (matches!(*flow,ControlFlow::Wait)||matches!(*flow,ControlFlow::WaitUntil(old) if at<old)){
            *flow=ControlFlow::WaitUntil(at);
        }
    });
    result
}

#[test]
fn paste_guard_detects_control_and_size_boundaries() {
    assert!(!needs_confirmation("普通文本\twith\ttabs"));
    assert!(!needs_confirmation(&"x".repeat(4096)));
    for s in [
        "one\ntwo",
        "one\r",
        "\x1b[201~",
        "echo\x03",
        "safe\u{202e}evil",
    ] {
        assert!(needs_confirmation(s), "{s:?}");
    }
    assert!(needs_confirmation(&"x".repeat(4097)));
    let desc = Pending::Paste(1, "rm\x03\u{202e}\n\x1b[2J".into()).description();
    assert!(desc.contains("line breaks may run commands"));
    assert!(desc.contains("contains ESC sequences"));
    assert!(desc.contains("contains bidirectional text overrides"));
    assert!(desc.contains("contains terminal control characters"));
    assert!(desc.contains('␃') && desc.contains('␛') && desc.contains('↵'));
    let cr_only = Pending::Paste(1, "one\rtwo".into()).description();
    assert!(cr_only.starts_with("Paste 7 bytes (2 lines)?"));
    let crlf = Pending::Paste(1, "one\r\ntwo".into()).description();
    assert!(crlf.starts_with("Paste 8 bytes (2 lines)?"));
}

#[test]
fn link_helpers_enforce_http_schemes_and_existing_local_files() {
    assert!(validate_web_url("https://example.com/docs?q=1#top").is_ok());
    assert!(validate_web_url("HTTPS://EXAMPLE.COM/DOCS").is_ok());
    assert!(validate_web_url("HTTP://localhost:8080/").is_ok());
    for blocked in [
        "file:///C:/Windows/System32/calc.exe",
        "javascript:alert(1)",
        "vscode://file/tmp/x",
        "https://example.com/with space",
        "https://example.com/\0null",
        "https://example.com/\r\ninjected",
    ] {
        assert!(validate_web_url(blocked).is_err(), "{blocked:?}");
    }

    let root = Path::new(env!("CARGO_MANIFEST_DIR"));
    let plain = resolve_file_location(Path::new("Cargo.toml"), 1, 1, Some(root)).unwrap();
    assert!(plain.ends_with("Cargo.toml") && !plain.starts_with(r"\\?\") && !plain.ends_with(":1"));
    let line_only = resolve_file_location(Path::new("Cargo.toml"), 14, 1, Some(root)).unwrap();
    assert!(line_only.ends_with("Cargo.toml:14"));
    let line_col = resolve_file_location(Path::new("Cargo.toml"), 14, 7, Some(root)).unwrap();
    assert!(line_col.ends_with("Cargo.toml:14:7"));
    assert!(resolve_file_location(Path::new("origin/main"), 1, 1, Some(root)).is_none());
    // Remote / unavailable directory must never resolve relative paths locally.
    assert!(resolve_file_location(Path::new("Cargo.toml"), 14, 7, None).is_none());
    // Mixed-slash UNC and device prefixes must be blocked before canonicalize.
    for unc in [
        r"\\192.0.2.1\share\Cargo.toml",
        r"/\192.0.2.1\share\Cargo.toml",
        r"\/192.0.2.1/share/Cargo.toml",
        r"\\.\pipe\glitty",
    ] {
        assert!(
            resolve_file_location(Path::new(unc), 1, 1, Some(root)).is_none(),
            "{unc}"
        );
    }
}

#[cfg(test)]
fn check_model(d: &mut Desktop) {
    if crate::bench::preview() {
        match std::env::var("GLITTY_UI_SNAPSHOT").as_deref() {
            Ok("light") => {
                d.action(Action::ToggleTheme);
            }
            Ok("dusk") => d.settings.theme = Appearance::Dusk,
            Ok("forest") => d.settings.theme = Appearance::Forest,
            Ok("alpha") => d.settings.background_opacity = 0.72,
            _ => (),
        }
        d.action(Action::New);
        d.action(Action::Rename(d.tab().id, "Build".into()));
        d.action(Action::New);
        d.action(Action::Rename(d.tab().id, "Server".into()));
        d.action(Action::Switch(d.tabs[0].id));
        return;
    }
    if crate::bench::enabled() {
        d.action(Action::Split(Axis::Columns));
        d.action(Action::Split(Axis::Rows));
        d.action(Action::Move(Direction::Left));
        d.cmd.args[2] = crate::bench::STREAM.to_string();
        d.action(Action::Split(Axis::Rows));
        return;
    }
    // Round-trip a split and recreate its PTYs from an in-memory layout.
    // Never touch the user's saved layout during tests.
    let first = d.tab().focused;
    let mut layout = Layout::Leaf(first);
    let second = first + 2;
    layout.split(first, second, Axis::Columns);
    let workspace = crate::workspace::Workspace {
        version: 1,
        active: 0,
        tabs: vec![crate::workspace::Tab {
            name: None,
            layout,
            focused: second,
            zoom: false,
            read_only: [first].into(),
        }],
    };
    d.tabs.clear();
    d.restore_layout(workspace).unwrap();
    assert_eq!(d.tab().focused, second);
    assert!(d.tab().panes[&first].read_only);
    assert_eq!(d.next_id, second + 1);
    d.tabs[d.active].panes.get_mut(&first).unwrap().read_only = false;
    assert_ne!(first, second);
    d.action(Action::Split(Axis::Rows));
    assert_eq!(d.tab().panes.len(), 3);
    let third = d.tab().focused;
    d.action(Action::ReadOnly);
    d.action(Action::Detach);
    assert_eq!(d.tabs.len(), 2);
    assert_eq!(d.tabs[0].panes.len(), 2);
    assert_eq!(d.tab().focused, third);
    assert!(d.pane().read_only);
    // Merge the single-pane tab back into the existing split tab and detach again,
    // preserving the live session and its read-only state across both transfers.
    d.action(Action::MergePane);
    assert_eq!(d.tabs.len(), 1);
    assert_eq!(d.tabs[0].panes.len(), 3);
    assert_eq!(d.tab().focused, third);
    assert!(d.pane().read_only);
    d.action(Action::Detach);
    assert_eq!(d.tabs.len(), 2);
    assert_eq!(d.tab().focused, third);
    assert!(d.pane().read_only);
    d.action(Action::Rename(d.tab().id, "  测试  ".into()));
    assert_eq!(d.tab().name.as_deref(), Some("测试"));
    d.action(Action::ClosePane);
    assert_eq!(d.tab().focused, second);
    d.action(Action::Move(Direction::Left));
    assert_eq!(d.tab().focused, first);
    d.action(Action::Zoom);
    assert_eq!(d.tab().visible(d.area).len(), 1);
    d.action(Action::ReadOnly);
    d.action(Action::New);
    assert!(!d.pane().read_only);
    d.action(Action::CloseTab);
    assert!(d.pane().read_only);
    d.action(Action::Zoom);
    d.action(Action::Move(Direction::Right));
    assert_eq!(d.tab().focused, second);
    assert!(!d.pane().read_only);
    d.input_result(Err("Terminal input queue is full".into()));
    assert!(d.pane().read_only);
    d.action(Action::Key("Enter".into(), false, false, false, 1));
    assert!(d.pane().read_only);
    d.action(Action::ReadOnly);
    assert!(!d.pane().read_only);
    d.paste("sample\ntext".into());
    d.action(Action::Move(Direction::Left));
    assert_eq!(d.tab().focused, second);
    d.action(Action::Cancel);
    assert!(d.pending.is_none());
    assert!(!d.action(Action::CloseTab));
    assert!(matches!(d.pending, Some(Pending::CloseTab(_, 2))));
    d.action(Action::Cancel);
    assert!(!d.action(Action::Quit));
    assert!(matches!(d.pending, Some(Pending::Quit(2))));
    d.action(Action::Cancel);
    d.action(Action::Find);
}

#[cfg(test)]
fn pane_pid(p: &Pane) -> Option<String> {
    p.session
        .frame()
        .iter()
        .find(|r| r.text.starts_with("pid-"))
        .map(|r| r.text.clone())
}

#[cfg(test)]
fn check_resize_and_search(d: &mut Desktop) {
    if !d.current().search_label().is_empty() || d.tab().panes.len() != 2 {
        return;
    }
    let ids = |d: &Desktop| {
        d.tab()
            .visible(d.area)
            .iter()
            .filter_map(|(id, _)| pane_pid(&d.tab().panes[id]))
            .collect::<Vec<_>>()
    };
    let before = ids(d);
    if before.len() != 2 {
        return;
    }
    let focused = d.tab().focused;
    d.action(Action::Swap);
    assert_eq!(d.tab().focused, focused);
    assert_eq!(ids(d), [before[1].clone(), before[0].clone()]);
    d.action(Action::Swap);
    let size = d.current().geometry();
    d.action(Action::Drag(d.tab().focused, d.area.w * 54 / 100, 0));
    assert_ne!(size, d.current().geometry());
    assert_eq!(ids(d), before);
    assert!(d.tab().panes.values().all(|p| !p.session.exited()));
    d.action(Action::ReadScreen);
    d.action(Action::Search {
        text: "中".into(),
        backward: true,
        repeat: false,
        regex: false,
        sensitive: false,
    });
}

#[test]
#[cfg(windows)]
fn webview_renders_pty_cells() {
    let cmd = Command {
        program: "powershell.exe".into(),
        args: vec![
            "-NoProfile".into(),
            "-Command".into(),
            if crate::bench::enabled() {
                crate::bench::STATIC.into()
            } else if crate::bench::preview() {
                crate::bench::SAMPLE.into()
            } else {
                "Write-Host GLITTY_RENDER_OK; Write-Host 中A中终端测试文字输出; Write-Host ('pid-'+$PID); [Console]::ReadLine() | Out-Null"
                    .into()
            },
        ],
        cwd: std::path::Path::new(env!("CARGO_MANIFEST_DIR"))
            .ancestors()
            .nth(2)
            .unwrap()
            .to_owned(),
    };
    run(cmd, false).unwrap();
}

#[cfg(all(test, windows))]
#[test]
fn native_renders_pty_cells() {
    let cmd=Command{
        program:"powershell.exe".into(),
        args:vec!["-NoProfile".into(),"-Command".into(),"Write-Host GLITTY_RENDER_OK; Write-Host 中A中终端测试文字输出; Write-Host ('pid-'+$PID); [Console]::ReadLine() | Out-Null".into()],
        cwd:std::env::current_dir().unwrap(),
    };
    run_with(cmd, false, Some(Backend::Native)).unwrap();
}

#[cfg(windows)]
#[test]
#[ignore = "opt-in renderer comparison via tools/compare.py"]
fn compare_renderers() {
    let backend = match std::env::var("GLITTY_COMPARE").as_deref() {
        Ok("wry") => Backend::Wry,
        Ok("cpu" | "gpu") => Backend::Native,
        _ => panic!("Choose wry, cpu, or gpu"),
    };
    let cmd = Command {
        program: "powershell.exe".into(),
        args: vec![
            "-NoProfile".into(),
            "-NonInteractive".into(),
            "-Command".into(),
            if std::env::var_os("GLITTY_MULTI").is_some() {
                r#"[Console]::WriteLine('pid-'+$PID); [Console]::ReadLine() | Out-Null"#.into()
            } else if std::env::var_os("GLITTY_LIFECYCLE").is_some() {
                r#"[Console]::WriteLine("GLITTY_READY"); Start-Sleep -Milliseconds 2600; [Console]::WriteLine("GLITTY_WHILE_HIDDEN"); [Console]::ReadLine() | Out-Null"#.into()
            } else {
                let han = std::env::var_os("GLITTY_HAN").is_some();
                crate::bench::COMPARE
                    .replace(
                        "$env:GLITTY_HINTS",
                        if std::env::var_os("GLITTY_HINTS").is_some() {
                            "$true"
                        } else {
                            "$false"
                        },
                    )
                    .replace("$env:GLITTY_HAN", if han { "$true" } else { "$false" })
            },
        ],
        cwd: std::env::current_dir().unwrap(),
    };
    run_with(cmd, false, Some(backend)).unwrap();
}

#[cfg(test)]
struct Multi {
    count: usize,
    ready: Option<u128>,
    resize: Option<(serde_json::Value, usize)>,
}
#[cfg(test)]
impl Multi {
    fn from_env() -> Option<Self> {
        let count = std::env::var("GLITTY_MULTI").ok()?.parse().unwrap();
        assert!((2..=6).contains(&count));
        Some(Self {
            count,
            ready: None,
            resize: None,
        })
    }
    fn advance(&mut self, hosts: &mut Vec<Host>) -> Result<bool> {
        if let Some((data, draws)) = &self.resize {
            let survivor = hosts[0].native.as_mut().unwrap();
            if survivor.draws() <= *draws {
                return Ok(false);
            }
            let total: usize = hosts
                .iter_mut()
                .map(|h| h.native.as_mut().unwrap().draws())
                .sum();
            println!("GLITTY_GRID {total}");
            println!("GLITTY_RESULT {data}");
            return Ok(true);
        }
        if hosts.len() < self.count {
            let host = &mut hosts[0];
            host.native
                .as_mut()
                .unwrap()
                .test_window_command(&mut host.desktop)?;
            return Ok(false);
        }
        let pids: std::collections::HashSet<_> = hosts
            .iter()
            .filter_map(|h| {
                (!h.desktop.tabs.is_empty())
                    .then(|| pane_pid(h.desktop.pane()))
                    .flatten()
            })
            .collect();
        if pids.len() != self.count {
            return Ok(false);
        }
        let now = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)?
            .as_micros();
        let ready = *self.ready.get_or_insert(now);
        if now < ready + 1_800_000 {
            return Ok(false);
        }
        let shared = std::env::var_os("GLITTY_ISOLATE").is_none();
        let ids: std::collections::HashSet<_> = hosts
            .iter_mut()
            .map(|h| h.native.as_mut().unwrap().resource_id())
            .collect();
        assert_eq!(ids.len(), if shared { 1 } else { self.count });
        let native = hosts[0].native.as_ref().unwrap();
        let data = serde_json::json!({"ready_us":ready,"end_us":now,"adapter":native.adapter(),
            "windows":self.count,"devices":ids.len(),"grid":hosts[0].desktop.ui.size.get()});
        // Destroy the first owner, then force the survivor to rebuild the atlas.
        hosts.remove(0);
        let survivor = hosts[0].native.as_mut().unwrap();
        let id = survivor.resource_id();
        assert!(ids.contains(&id));
        survivor.test_rebuild()?;
        self.resize = Some((data, survivor.draws()));
        hosts[0].window.set_inner_size(LogicalSize::new(850., 550.));
        Ok(false)
    }
}
