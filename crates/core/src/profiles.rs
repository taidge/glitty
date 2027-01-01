use std::{collections::BTreeMap, path::PathBuf};
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Profile {
    pub name: String,
    pub path: PathBuf,
    pub args: Vec<String>,
    pub env: BTreeMap<String, Option<String>>,
    pub icon: Option<String>,
    pub color: Option<String>,
    pub override_name: bool,
    /// Project-supplied program, options, or environment.
    pub configured: bool,
}
