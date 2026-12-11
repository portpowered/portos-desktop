//! The agents the setup page offers: a character (a VRM model, or the
//! droid's own face) with a voice and a few sample lines in it.
//!
//! The list is `assets/agents/agents.json`, built in, with each line's
//! recording (`assets/agents/<id>/line-<n>.webm`, made by
//! `scripts/voice_samples.mjs`). The models are too large to build in: the
//! installers put them in the `agents` folder beside `portos`
//! (`agents/<id>/model.vrm`; `../lib/portos/agents` also counts), and the
//! page loads them from there. A development build has none, so only the
//! droid's own face can be chosen there.
//!
//! Choosing an agent sets the droid's `vrm` (the model's path, or none for
//! the droid's face) and `voice_name`, keeping the rest of its `[config]`.

use std::borrow::Cow;
use std::path::{Path, PathBuf};

use portos_config::Home;
use serde::Deserialize;
use serde_json::{Map, Value, json};

use crate::first_run::{droid_config, update_droid};
use crate::portos::Problem;

/// The built-in list.
pub const CATALOG: &str = include_str!("../../../assets/agents/agents.json");

/// Every line's recording, by its path under `agents/`.
const CLIPS: &[(&str, &[u8])] = &[
    ("vita/line-1.webm", include_bytes!("../../../assets/agents/vita/line-1.webm")),
    ("vita/line-2.webm", include_bytes!("../../../assets/agents/vita/line-2.webm")),
    ("vita/line-3.webm", include_bytes!("../../../assets/agents/vita/line-3.webm")),
    ("shibu/line-1.webm", include_bytes!("../../../assets/agents/shibu/line-1.webm")),
    ("shibu/line-2.webm", include_bytes!("../../../assets/agents/shibu/line-2.webm")),
    ("shibu/line-3.webm", include_bytes!("../../../assets/agents/shibu/line-3.webm")),
    ("shino/line-1.webm", include_bytes!("../../../assets/agents/shino/line-1.webm")),
    ("shino/line-2.webm", include_bytes!("../../../assets/agents/shino/line-2.webm")),
    ("shino/line-3.webm", include_bytes!("../../../assets/agents/shino/line-3.webm")),
    ("droid/line-1.webm", include_bytes!("../../../assets/agents/droid/line-1.webm")),
    ("droid/line-2.webm", include_bytes!("../../../assets/agents/droid/line-2.webm")),
    ("droid/line-3.webm", include_bytes!("../../../assets/agents/droid/line-3.webm")),
];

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

#[derive(Debug, Clone, Deserialize, PartialEq, Eq)]
pub struct Model {
    pub file: String,
    pub bytes: u64,
    pub sha256: String,
    pub title: String,
    pub source: String,
    pub licence: String,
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

/// The recording of `path` (`<id>/line-<n>.webm`).
#[must_use]
pub fn clip(path: &str) -> Option<&'static [u8]> {
    CLIPS.iter().find(|(p, _)| *p == path).map(|(_, b)| *b)
}

/// The installation's agents folder for the `portos` in `bin`: `agents`
/// beside it, or `../lib/portos/agents`.
#[must_use]
pub fn installed_dir(bin: &Path) -> Option<PathBuf> {
    [bin.join(DIR), bin.join("..").join("lib").join("portos").join(DIR)].into_iter().find(|d| d.is_dir())
}

/// The agents, and where their models are.
#[derive(Debug, Clone)]
pub struct Agents {
    pub list: Vec<Agent>,
    /// The installation's agents folder, if it has one.
    pub dir: Option<PathBuf>,
}

impl Agents {
    /// The built-in list, with the models in `dir`.
    #[must_use]
    pub fn new(dir: Option<PathBuf>) -> Self {
        Self { list: catalog(), dir }
    }

    /// The built-in list, with the models of the installation `portos` is in.
    #[must_use]
    pub fn beside(portos: &Path) -> Self {
        Self::new(portos.parent().and_then(installed_dir))
    }

    #[must_use]
    pub fn get(&self, id: &str) -> Option<&Agent> {
        self.list.iter().find(|a| a.id == id)
    }

    /// The model file of `agent`, if it has one and it is installed.
    #[must_use]
    pub fn model_path(&self, agent: &Agent) -> Option<PathBuf> {
        let model = agent.model.as_ref()?;
        let path = self.dir.as_ref()?.join(&agent.id).join(&model.file);
        path.is_file().then_some(path)
    }

    /// The agent the droid is now: the one whose model its `vrm` names,
    /// the droid's face when it has none, `None` for a model of the user's
    /// own (`portos agent avatar`).
    #[must_use]
    pub fn current(&self, config: &Map<String, Value>) -> Option<&Agent> {
        match config.get("vrm").and_then(Value::as_str).filter(|v| !v.is_empty()) {
            None => self.list.iter().find(|a| a.model.is_none()),
            Some(vrm) => self.list.iter().find(|a| self.model_path(a).is_some_and(|p| same_file(&p, Path::new(vrm)))),
        }
    }

    /// What the page shows: `{list, current}`.
    #[must_use]
    pub fn page_state(&self, home: &Home) -> Value {
        let list: Vec<Value> = self
            .list
            .iter()
            .map(|a| {
                let lines: Vec<Value> = a
                    .lines
                    .iter()
                    .enumerate()
                    .map(|(i, text)| json!({"text": text, "clip": format!("{DIR}/{}/line-{}.webm", a.id, i + 1)}))
                    .collect();
                json!({
                    "id": a.id,
                    "name": a.name,
                    "about": a.about,
                    "voice": a.voice,
                    "lines": lines,
                    "model": a.model.as_ref().map(|m| format!("{DIR}/{}/{}", a.id, m.file)),
                    "installed": a.model.is_none() || self.model_path(a).is_some(),
                })
            })
            .collect();
        let current = droid_config(home).and_then(|c| self.current(&c).map(|a| a.id.clone()));
        json!({"list": list, "current": current})
    }

    /// Makes `id` the droid: its model (or none) and its voice.
    ///
    /// # Errors
    /// `AGENT_UNKNOWN` (not in the list), `AGENT_NOT_INSTALLED` (its model
    /// is not in this installation), or the droid's config could not be
    /// changed (`DROID_SETUP_FAILED`, `AGENT_NOT_SAVED`).
    pub fn choose(&self, portos: &dyn crate::portos::Portos, home: &Home, id: &str) -> Result<&Agent, Problem> {
        let agent = self.get(id).ok_or_else(|| Problem::new("INVALID_PARAMS", "AGENT_UNKNOWN", format!("there is no agent {id:?}")))?;
        let model = match &agent.model {
            None => None,
            Some(_) => Some(self.model_path(agent).ok_or_else(|| {
                Problem::new(
                    "UNAVAILABLE",
                    "AGENT_NOT_INSTALLED",
                    format!("{}'s model is not installed with this copy of Port OS", agent.name),
                )
            })?),
        };
        update_droid(portos, home, "AGENT_NOT_SAVED", |config| {
            match &model {
                Some(path) => config.insert("vrm".into(), json!(path.display().to_string())),
                None => config.remove("vrm"),
            };
            config.insert("voice_name".into(), json!(agent.voice));
        })?;
        Ok(agent)
    }

    /// A file under `agents/` for the page: a line's recording (built in)
    /// or an installed model (read from disk). `None` for anything else.
    #[must_use]
    pub fn serve(&self, path: &str) -> Option<(&'static str, Cow<'static, [u8]>)> {
        if let Some(bytes) = clip(path) {
            return Some(("audio/webm", Cow::Borrowed(bytes)));
        }
        let (id, file) = path.split_once('/')?;
        let agent = self.get(id)?;
        if agent.model.as_ref().is_none_or(|m| m.file != file) {
            return None;
        }
        let bytes = std::fs::read(self.model_path(agent)?).ok()?;
        Some(("model/gltf-binary", Cow::Owned(bytes)))
    }
}

fn same_file(a: &Path, b: &Path) -> bool {
    match (a.canonicalize(), b.canonicalize()) {
        (Ok(a), Ok(b)) => a == b,
        _ => a == b,
    }
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::portos::{Output, Portos};

    #[test]
    fn the_list_is_complete() {
        let list = catalog();
        assert!(list.len() >= 2);
        assert_eq!(list.iter().filter(|a| a.model.is_none()).count(), 1, "one droid face");
        let mut clips = 0;
        for a in &list {
            assert!(!a.id.is_empty() && a.id.bytes().all(|b| b.is_ascii_lowercase()), "{}", a.id);
            assert!(!a.voice.is_empty() && a.voice.bytes().all(|b| b.is_ascii_lowercase()), "{}: a voice_name", a.id);
            assert!((2..=3).contains(&a.lines.len()), "{}: two or three lines", a.id);
            for n in 1..=a.lines.len() {
                assert!(clip(&format!("{}/line-{n}.webm", a.id)).is_some_and(|c| c.starts_with(&[0x1a, 0x45, 0xdf, 0xa3])), "{} {n}", a.id);
                clips += 1;
            }
            if let Some(m) = &a.model {
                assert_eq!(m.sha256.len(), 64);
                assert!(m.bytes > 0 && m.bytes <= 48 * 1024 * 1024, "the droid takes models of at most 48 MiB");
            }
        }
        assert_eq!(clips, CLIPS.len(), "every recording is a line of the list");
    }

    struct Recorder(RefCell<Vec<Vec<String>>>);

    impl Portos for Recorder {
        fn run(&self, args: &[&str]) -> std::io::Result<Output> {
            self.0.borrow_mut().push(args.iter().map(|a| (*a).to_owned()).collect());
            Ok(Output::default())
        }
        fn start_daemon(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    fn installed() -> (tempfile::TempDir, Home, Agents) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("home"));
        let agents_dir = dir.path().join("PortOS").join(DIR);
        let agents = Agents::new(Some(agents_dir.clone()));
        for a in agents.list.iter().filter(|a| a.model.is_some()).take(1) {
            std::fs::create_dir_all(agents_dir.join(&a.id)).unwrap();
            std::fs::write(agents_dir.join(&a.id).join("model.vrm"), b"glTF").unwrap();
        }
        std::fs::create_dir_all(home.instances_dir()).unwrap();
        std::fs::write(home.instances_dir().join("agent.toml"), "[instance]\nid = \"agent\"\n\n[config]\nvoice = \"off\"\n").unwrap();
        (dir, home, agents)
    }

    #[test]
    fn choosing_an_agent_sets_its_model_and_voice() {
        let (_dir, home, agents) = installed();
        let with_model = agents.list.iter().find(|a| agents.model_path(a).is_some()).unwrap().clone();
        let missing = agents.list.iter().find(|a| a.model.is_some() && agents.model_path(a).is_none()).unwrap();
        let face = agents.list.iter().find(|a| a.model.is_none()).unwrap();
        let portos = Recorder(RefCell::new(vec![]));

        assert_eq!(agents.current(&droid_config(&home).unwrap()).map(|a| &a.id), Some(&face.id), "no model: the droid's face");
        agents.choose(&portos, &home, &with_model.id).unwrap();
        let config: Value = serde_json::from_str(&portos.0.borrow()[0][5]).unwrap();
        let path = agents.model_path(&with_model).unwrap();
        assert_eq!(config, json!({"voice": "off", "vrm": path.display().to_string(), "voice_name": with_model.voice}));

        let file = format!("[instance]\nid = \"agent\"\n\n[config]\nvrm = {}\n", toml::Value::String(path.display().to_string()));
        std::fs::write(home.instances_dir().join("agent.toml"), file).unwrap();
        assert_eq!(agents.current(&droid_config(&home).unwrap()).map(|a| &a.id), Some(&with_model.id));
        assert_eq!(agents.page_state(&home)["current"], json!(with_model.id));

        agents.choose(&portos, &home, &face.id).unwrap();
        let config: Value = serde_json::from_str(&portos.0.borrow()[1][5]).unwrap();
        assert_eq!(config, json!({"voice_name": face.voice}), "the droid's face has no model");

        assert_eq!(agents.choose(&portos, &home, &missing.id).unwrap_err().reason, "AGENT_NOT_INSTALLED");
        assert_eq!(agents.choose(&portos, &home, "nobody").unwrap_err().reason, "AGENT_UNKNOWN");
        assert_eq!(portos.0.borrow().len(), 2, "nothing was written for those");
    }

    #[test]
    fn the_page_gets_recordings_and_installed_models_only() {
        let (_dir, home, agents) = installed();
        let state = agents.page_state(&home);
        let list = state["list"].as_array().unwrap();
        assert_eq!(list.len(), agents.list.len());
        for entry in list {
            for line in entry["lines"].as_array().unwrap() {
                let clip = line["clip"].as_str().unwrap().strip_prefix("agents/").unwrap();
                assert_eq!(agents.serve(clip).unwrap().0, "audio/webm");
            }
            let installed = entry["installed"] == true;
            match entry["model"].as_str() {
                Some(model) => assert_eq!(agents.serve(model.strip_prefix("agents/").unwrap()).is_some(), installed, "{entry}"),
                None => assert!(installed),
            }
        }
        assert!(agents.serve("vita/../../secret").is_none());
        assert!(agents.serve("droid/model.vrm").is_none());
        assert!(agents.serve("nobody/line-1.webm").is_none());
    }
}
