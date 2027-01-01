//! Only the per-user file (or explicit environment override) is consulted.
//! Never load a project-local configuration just because the shell starts there.
use crate::Result;
use glitty_core::{CursorShape, SessionOptions};
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};
use std::{env, fs, io, path::PathBuf};

#[derive(Debug, Default, Clone, Copy, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
enum Cursor {
    #[default]
    Block,
    Beam,
    Underline,
    Hollow,
}

#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Ord, PartialOrd, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Appearance {
    #[default]
    Dark,
    Light,
    Dusk,
    Forest,
    System,
}
impl Appearance {
    pub fn resolve(self, system: tao::window::Theme) -> Self {
        match self {
            Self::System if system == tao::window::Theme::Light => Self::Light,
            Self::System => Self::Dark,
            other => other,
        }
    }
    pub fn palette(self) -> &'static glitty_core::Palette {
        match self {
            Self::Light => &glitty_core::LIGHT,
            Self::Dark | Self::System => &glitty_core::DARK,
            Self::Dusk => &glitty_core::DUSK,
            Self::Forest => &glitty_core::FOREST,
        }
    }
    pub fn name(self) -> &'static str {
        match self {
            Self::Light => "light",
            Self::Dark => "dark",
            Self::Dusk => "dusk",
            Self::Forest => "forest",
            Self::System => "system",
        }
    }
    pub fn native(self) -> Option<tao::window::Theme> {
        match self {
            Self::System => None,
            Self::Dark | Self::Dusk | Self::Forest => Some(tao::window::Theme::Dark),
            Self::Light => Some(tao::window::Theme::Light),
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize)]
#[serde(try_from = "[String; 16]", into = "[String; 16]")]
pub struct Ansi(pub [u32; 16]);
impl TryFrom<[String; 16]> for Ansi {
    type Error = &'static str;
    fn try_from(colors: [String; 16]) -> std::result::Result<Self, Self::Error> {
        let mut values = [0; 16];
        for (color, out) in colors.iter().zip(&mut values) {
            let hex = color
                .strip_prefix('#')
                .filter(|hex| hex.len() == 6 && hex.bytes().all(|b| b.is_ascii_hexdigit()))
                .ok_or("ANSI colors must be #RRGGBB")?;
            *out = u32::from_str_radix(hex, 16).map_err(|_| "Invalid ANSI color")?;
        }
        Ok(Self(values))
    }
}
impl From<Ansi> for [String; 16] {
    fn from(value: Ansi) -> Self {
        value.0.map(|c| format!("#{c:06x}"))
    }
}
#[derive(Debug, Default, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Backend {
    #[default]
    Wry,
    Native,
}

impl Backend {
    pub fn selected(self) -> Self {
        if cfg!(test) {
            return self;
        }
        match env::var("GLITTY_RENDERER").as_deref() {
            Ok("native") => Self::Native,
            Ok("wry") => Self::Wry,
            _ => self,
        }
    }
}

pub type ColorSchemes = BTreeMap<Appearance, Ansi>;

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default, deny_unknown_fields)]
pub struct Settings {
    pub renderer: Backend,
    pub native_gpu: bool,
    pub font_family: String,
    pub font_size: u8,
    pub line_height: f64,
    scrollback: usize,
    cursor: Cursor,
    pub image_preview: bool,
    pub command_suggestions: bool,
    pub native_titlebar: bool,
    pub theme: Appearance,
    pub background_opacity: f64,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub ansi: ColorSchemes,
    shortcuts: BTreeMap<String, String>,
}

impl Default for Settings {
    fn default() -> Self {
        Self {
            renderer: Backend::default(),
            native_gpu: false,
            font_family: "Cascadia Mono".into(),
            font_size: 16,
            line_height: 1.4,
            scrollback: 10000,
            cursor: Cursor::Block,
            image_preview: false,
            command_suggestions: true,
            native_titlebar: false,
            theme: Appearance::Dark,
            background_opacity: 1.0,
            ansi: Default::default(),
            shortcuts: Default::default(),
        }
    }
}

pub type Binding = (String, String, String, serde_json::Value);

impl Settings {
    pub fn path() -> Option<PathBuf> {
        let explicit = env::var_os("GLITTY_CONFIG").map(PathBuf::from);
        #[cfg(windows)]
        let standard = env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Glitty/config.json"));
        #[cfg(not(windows))]
        let standard = env::var_os("XDG_CONFIG_HOME")
            .map(PathBuf::from)
            .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
            .map(|p| p.join("glitty/config.json"));
        explicit.or(standard)
    }
    pub fn load() -> Result<Self> {
        let Some(path) = Self::path() else {
            return Ok(Self::default());
        };
        match fs::read_to_string(&path) {
            Ok(text) => Self::parse(text.trim_start_matches('\u{feff}')),
            Err(e)
                if e.kind() == io::ErrorKind::NotFound
                    && env::var_os("GLITTY_CONFIG").is_none() =>
            {
                Ok(Self::default())
            }
            Err(e) => Err(format!("{} · {e}", path.display()).into()),
        }
    }
    pub fn save_at(&self, path: &std::path::Path, expected: &Self) -> Result {
        // Refuse to replace malformed files and changes made by other windows.
        if fs::symlink_metadata(path).is_ok_and(|m| m.is_symlink()) {
            return Err("Settings file is a link. Edit its target directly.".into());
        }
        let current = match fs::read_to_string(path) {
            Ok(text) => Self::parse(text.trim_start_matches('\u{feff}'))?,
            Err(e) if e.kind() == io::ErrorKind::NotFound => Self::default(),
            Err(e) => return Err(e.into()),
        };
        if serde_json::to_value(&current)? != serde_json::to_value(expected)? {
            return Err("Settings changed on disk. Cancel and reload before saving.".into());
        }
        let mut bytes = serde_json::to_vec_pretty(self)?;
        bytes.push(b'\n');
        crate::workspace::atomic_write(path, &bytes)
    }
    pub fn parse(text: &str) -> Result<Self> {
        let cfg: Self = serde_json::from_str(text)?;
        if !(0.2..=1.0).contains(&cfg.background_opacity) {
            return Err("Background opacity must be 20–100%".into());
        }
        if !(10..=32).contains(&cfg.font_size) {
            return Err("font_size must be 10–32".into());
        }
        if !(1.0..=2.0).contains(&cfg.line_height) {
            return Err("line_height must be 1–2".into());
        }
        if cfg.scrollback > 100_000 {
            return Err("scrollback must be 0–100000".into());
        }
        if cfg.font_family.trim().is_empty()
            || cfg.font_family.len() > 128
            || cfg.font_family.chars().any(char::is_control)
        {
            return Err("Invalid font_family".into());
        }
        if cfg.ansi.contains_key(&Appearance::System) {
            return Err("Edit the dark and light ANSI palettes separately".into());
        }
        cfg.commands()?;
        Ok(cfg)
    }
    pub fn commands(&self) -> Result<Vec<Binding>> {
        let mut commands: Vec<Binding> = serde_json::from_str(include_str!("commands.json"))?;
        for (id, key) in &self.shortcuts {
            let Some(cmd) = commands.iter_mut().find(|c| &c.0 == id) else {
                return Err(format!("Unknown command {id}").into());
            };
            cmd.2 = key.clone();
        }
        let mut seen = BTreeSet::new();
        for (id, _, key, _) in &commands {
            if key.is_empty() {
                continue;
            }
            let Some((mods, code)) = key.rsplit_once('+') else {
                return Err(format!("Missing modifier for {id}").into());
            };
            let valid = matches!(
                mods,
                "Ctrl" | "Alt" | "Ctrl+Alt" | "Ctrl+Shift" | "Alt+Shift" | "Ctrl+Alt+Shift"
            ) && (matches!(
                code,
                "Comma"
                    | "Tab"
                    | "Home"
                    | "End"
                    | "PageUp"
                    | "PageDown"
                    | "ArrowLeft"
                    | "ArrowRight"
                    | "ArrowUp"
                    | "ArrowDown"
            ) || (code.len() == 1 && code.as_bytes()[0].is_ascii_uppercase())
                || code
                    .strip_prefix('F')
                    .and_then(|n| n.parse::<u8>().ok())
                    .is_some_and(|n| (1..=12).contains(&n) && code == format!("F{n}")));
            if !valid || key == "Alt+F4" || !seen.insert(key) {
                return Err(format!("Invalid, reserved or duplicate shortcut {key}").into());
            }
        }
        Ok(commands)
    }
    pub fn session(&self) -> SessionOptions {
        SessionOptions {
            history: self.scrollback,
            image_preview: self.image_preview,
            cursor: match self.cursor {
                Cursor::Block => CursorShape::Block,
                Cursor::Beam => CursorShape::Beam,
                Cursor::Underline => CursorShape::Underline,
                Cursor::Hollow => CursorShape::HollowBlock,
            },
        }
    }
    pub fn script(&self) -> String {
        let data = serde_json::json!({"family":self.font_family,"size":self.font_size,"height":self.line_height,"commands":self.commands().expect("validated shortcuts")});
        format!("window.glittyFont={data}; window.dispatchEvent(new Event('glitty-font'));")
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn example_and_defaults_are_valid() {
        let base = Settings::parse("{}").unwrap();
        assert_eq!(base.session().history, 10000);
        assert!(base.command_suggestions);
        assert!(
            !Settings::parse(r#"{"command_suggestions":false}"#)
                .unwrap()
                .command_suggestions
        );
        let example = Settings::parse(include_str!("../config.example.json")).unwrap();
        assert_eq!(example.session().cursor, CursorShape::Beam);
        assert_eq!(example.session().history, 20000);
    }
    #[test]
    fn commands_are_typed_and_can_be_rebound() {
        let cfg = Settings::parse(r#"{"shortcuts":{"palette":"Ctrl+Alt+P","copy":""}}"#).unwrap();
        for (id, _, key, action) in cfg.commands().unwrap() {
            if id == "palette" {
                assert_eq!(key, "Ctrl+Alt+P");
                continue;
            }
            if id == "rename-tab" {
                // The WebView collects the name before sending Action::Rename.
                assert_eq!(action, "rename-tab");
                continue;
            }
            serde_json::from_value::<crate::desktop::Action>(action).unwrap();
            if id == "copy" {
                assert!(key.is_empty());
            }
        }
    }
    #[test]
    fn renderer_is_explicit_and_old_configs_keep_wry() {
        assert_eq!(Settings::parse("{}").unwrap().renderer, Backend::Wry);
        let cfg = Settings::parse(r#"{"renderer":"native"}"#).unwrap();
        assert_eq!(cfg.renderer, Backend::Native);
        assert!(!cfg.native_gpu);
        let enabled = Settings::parse(r#"{"renderer":"native","native_gpu":true}"#).unwrap();
        assert_eq!(serde_json::to_value(enabled).unwrap()["native_gpu"], true);
        assert!(Settings::parse(r#"{"native_gpu":"on"}"#).is_err());
        assert_eq!(serde_json::to_value(cfg).unwrap()["renderer"], "native");
        assert!(Settings::parse(r#"{"renderer":"typo"}"#).is_err());
    }
    #[test]
    fn themes_and_non_destructive_saves() {
        use tao::window::Theme;
        assert_eq!(Appearance::System.resolve(Theme::Light), Appearance::Light);
        assert_eq!(Appearance::System.resolve(Theme::Dark), Appearance::Dark);
        assert_eq!(Appearance::Forest.resolve(Theme::Light), Appearance::Forest);
        let path = env::temp_dir().join(format!(
            "glitty-settings-{}-{}.json",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let cfg = Settings::parse(
            r#"{"theme":"dusk","background_opacity":0.65,"shortcuts":{"paste":"Alt+V"}}"#,
        )
        .unwrap();
        let mut cfg = cfg;
        cfg.ansi.insert(Appearance::Dusk, Ansi([0x1a2bc3; 16]));
        assert!(Ansi::try_from(std::array::from_fn(|_| "#12345g".into())).is_err());
        cfg.save_at(&path, &Settings::default()).unwrap();
        let disk = fs::read_to_string(&path).unwrap();
        let loaded = Settings::parse(&disk).unwrap();
        assert_eq!(loaded.ansi[&Appearance::Dusk].0[2], 0x1a2bc3);
        assert_eq!(loaded.shortcuts["paste"], "Alt+V");
        assert_eq!(loaded.background_opacity, 0.65);
        assert!(
            Settings::default()
                .save_at(&path, &Settings::default())
                .is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), disk);
        Settings::default().save_at(&path, &loaded).unwrap();
        fs::remove_file(&path).unwrap();
    }
    #[test]
    fn invalid_config_never_replaces_settings() {
        for text in [
            r#"{"background_opacity":0.19}"#,
            r#"{"background_opacity":1.1}"#,
            r#"{"theme":"missing"}"#,
            r#"{"shortcuts":{"copy":"Ctrl+Shift+V"}}"#,
            r#"{"shortcuts":{"copy":"V"}}"#,
            r#"{"shortcuts":{"invalid":"Alt+F1"}}"#,
            r#"{"theme":"invalid"}"#,
            r#"{"font_size":0}"#,
            r#"{"cursor":"sideways"}"#,
            r#"{"scrollback":100001}"#,
            r#"{"font_family":"\n"}"#,
            r#"{"line_height":3}"#,
            r#"{"misspelled":true}"#,
        ] {
            assert!(Settings::parse(text).is_err(), "{text}");
        }
    }
}
