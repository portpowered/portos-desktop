//! The agents Port OS ships (`assets/agents/agents.json`): a character
//! with a voice and a few sample lines in it. The tray's Choose agent...
//! offers them, and a fresh `portos agent setup` makes the first one the
//! droid when it is installed.
//!
//! A character is a VRM model (`format = "vrm"`, `<id>/model.vrm`), a
//! character pack (`format = "character"`, `<id>/character.json` and the
//! files it lists; `portos_agent::character`), or none: the droid's own face.
//! The installers put them in the `agents` folder beside `portos`
//! (`../lib/portos/agents` also counts); a development build has none.

use std::path::{Path, PathBuf};

use serde::Deserialize;

/// The built-in list.
pub const CATALOG: &str = include_str!("../../../assets/agents/agents.json");

/// The agents folder's name beside `portos`.
pub const DIR: &str = "agents";

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Agent {
    pub id: String,
    pub name: String,
    pub about: String,
    /// The voice it speaks in: the droid's `voice_name`.
    pub voice: String,
    pub lines: Vec<String>,
    /// `None`: the droid's own face.
    pub model: Option<Model>,
}

/// What an agent's character is.
#[derive(Debug, Clone, Copy, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "lowercase")]
pub enum Format {
    /// A VRM model, the droid's `vrm`.
    #[default]
    Vrm,
    /// A character pack, the droid's `character` (the pack's folder).
    Character,
}

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Model {
    #[serde(default)]
    pub format: Format,
    /// The model file, or the pack's manifest (`character.json`).
    pub file: String,
    pub bytes: u64,
    pub sha256: String,
    pub title: String,
    pub source: String,
    pub licence: String,
}

impl Model {
    /// The config key that names it: `vrm` or `character`.
    #[must_use]
    pub fn key(&self) -> &'static str {
        match self.format {
            Format::Vrm => "vrm",
            Format::Character => "character",
        }
    }
}

#[derive(Deserialize)]
struct Catalog {
    agents: Vec<Agent>,
}

/// The built-in list.
///
/// # Panics
/// Never: the list is checked by the tests.
#[must_use]
pub fn catalog() -> Vec<Agent> {
    #[allow(clippy::expect_used)]
    serde_json::from_str::<Catalog>(CATALOG).expect("assets/agents/agents.json").agents
}

/// The installation's agents folder for the `portos` in `bin`: `agents`
/// beside it, or `../lib/portos/agents`.
#[must_use]
pub fn installed_dir(bin: &Path) -> Option<PathBuf> {
    [bin.join(DIR), bin.join("..").join("lib").join("portos").join(DIR)].into_iter().find(|d| d.is_dir())
}

/// The installed file of `agent`'s model in `dir` (the model, or the
/// pack's manifest), if it has one and it is there.
#[must_use]
pub fn model_file(dir: &Path, agent: &Agent) -> Option<PathBuf> {
    let model = agent.model.as_ref()?;
    let path = dir.join(&agent.id).join(&model.file);
    path.is_file().then_some(path)
}

/// What the droid's config names for `agent`'s installed model: the model
/// file for a VRM, the pack's folder for a character pack.
#[must_use]
pub fn config_value(dir: &Path, agent: &Agent) -> Option<(&'static str, PathBuf)> {
    let model = agent.model.as_ref()?;
    let file = model_file(dir, agent)?;
    Some(match model.format {
        Format::Vrm => ("vrm", file),
        Format::Character => ("character", file.parent()?.to_owned()),
    })
}
