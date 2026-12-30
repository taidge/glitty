//! Layout only. No commands, paths, PTY contents or process identifiers.
use crate::{Result, layout::Layout};
use serde::{Deserialize, Serialize};
use std::{
    collections::BTreeSet,
    env,
    fs::{self, File},
    io::{Read, Write},
    path::{Path, PathBuf},
};

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Workspace {
    pub version: u8,
    pub active: usize,
    pub tabs: Vec<Tab>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Tab {
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub name: Option<String>,
    pub layout: Layout,
    pub focused: u64,
    pub zoom: bool,
    pub read_only: BTreeSet<u64>,
}

pub fn tab_name(text: &str) -> Option<String> {
    let name = text
        .chars()
        .filter(|c| !c.is_control() && !matches!(c,'\u{202a}'..='\u{202e}'|'\u{2066}'..='\u{2069}'))
        .take(64)
        .collect::<String>();
    let name = name.trim();
    (!name.is_empty()).then(|| name.to_owned())
}

fn path() -> Result<PathBuf> {
    #[cfg(windows)]
    let dir = env::var_os("APPDATA").map(|p| PathBuf::from(p).join("Glitty"));
    #[cfg(unix)]
    let dir = env::var_os("XDG_CONFIG_HOME")
        .map(PathBuf::from)
        .or_else(|| env::var_os("HOME").map(|p| PathBuf::from(p).join(".config")))
        .map(|p| p.join("glitty"));
    let dir = dir
        .filter(|p| p.is_absolute())
        .ok_or("No user config directory")?;
    Ok(dir.join("layout.json"))
}

fn collect(layout: &Layout, ids: &mut BTreeSet<u64>, depth: u8) -> Result {
    if depth > 16 {
        return Err("Layout nesting exceeds 16 levels".into());
    }
    match layout {
        Layout::Leaf(id) if ids.insert(*id) => Ok(()),
        Layout::Split {
            percent, children, ..
        } if (10..=90).contains(percent) => {
            collect(&children[0], ids, depth + 1)?;
            collect(&children[1], ids, depth + 1)
        }
        _ => Err("Invalid divider or duplicate pane".into()),
    }
}
impl Workspace {
    fn validate(&self) -> Result {
        if self.version != 1 || self.active >= self.tabs.len() {
            return Err("Invalid layout version or tab".into());
        }
        let mut all = BTreeSet::new();
        for tab in &self.tabs {
            if let Some(name) = &tab.name
                && tab_name(name).as_ref() != Some(name)
            {
                return Err("Invalid tab name".into());
            }
            let mut ids = BTreeSet::new();
            collect(&tab.layout, &mut ids, 0)?;
            if !ids.contains(&tab.focused)
                || !tab.read_only.is_subset(&ids)
                || !ids.is_disjoint(&all)
            {
                return Err("Invalid pane reference".into());
            }
            all.extend(ids);
            if all.len() > 32 || all.last().is_some_and(|&id| id > u32::MAX as u64) {
                return Err("Layout exceeds pane limits".into());
            }
        }
        Ok(())
    }
    fn read(file: impl Read) -> Result<Self> {
        let mut bytes = Vec::new();
        file.take(65537).read_to_end(&mut bytes)?;
        if bytes.len() > 65536 {
            return Err("Layout exceeds 64 KiB".into());
        }
        let data: Self = serde_json::from_slice(&bytes)?;
        data.validate()?;
        Ok(data)
    }
    pub fn load() -> Result<Self> {
        Self::read(File::open(path()?)?)
    }
    pub fn save(&self) -> Result {
        self.write(&path()?)
    }
    fn write(&self, dest: &Path) -> Result {
        self.validate()?;
        let bytes = serde_json::to_vec_pretty(self)?;
        if bytes.len() > 65536 {
            return Err("Layout exceeds 64 KiB".into());
        }
        atomic_write(dest, &bytes)
    }
}

pub(crate) fn atomic_write(dest: &Path, bytes: &[u8]) -> Result {
    fs::create_dir_all(dest.parent().ok_or("Missing parent directory")?)?;
    let tmp = dest.with_extension(format!("{}.tmp", std::process::id()));
    let mut file = File::create_new(&tmp)?;
    let result = file.write_all(bytes).and_then(|_| file.sync_all());
    drop(file);
    let result = result.and_then(|_| fs::rename(&tmp, dest));
    if result.is_err() {
        let _ = fs::remove_file(&tmp);
    }
    Ok(result?)
}
#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::Axis;
    #[test]
    fn layout_round_trip_preserves_focus_zoom_and_read_only() {
        let mut layout = Layout::Leaf(0);
        layout.split(0, 3, Axis::Columns);
        layout.split(3, 4, Axis::Rows);
        let mut model = Workspace {
            version: 1,
            active: 1,
            tabs: vec![
                Tab {
                    name: None,
                    layout: Layout::Leaf(2),
                    focused: 2,
                    zoom: false,
                    read_only: BTreeSet::new(),
                },
                Tab {
                    name: Some("开发".into()),
                    layout,
                    focused: 4,
                    zoom: true,
                    read_only: [3].into(),
                },
            ],
        };
        let file = env::temp_dir().join(format!("glitty-layout-{}.json", std::process::id()));
        model.write(&file).unwrap();
        model.write(&file).unwrap();
        let saved = Workspace::read(File::open(&file).unwrap()).unwrap();
        fs::remove_file(file).unwrap();
        assert_eq!(
            serde_json::to_value(&model).unwrap(),
            serde_json::to_value(saved).unwrap()
        );
        model.tabs[1].focused = 77;
        assert!(model.validate().is_err());
        model.tabs[1].focused = 4;
        model.tabs[1].layout.split(4, 2, Axis::Rows);
        assert!(model.validate().is_err());
        assert!(Workspace::read(&vec![b' '; 65537][..]).is_err());
    }
}
