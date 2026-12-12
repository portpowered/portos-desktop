//! The Droid settings window (`assets/settings.html` and `settings.js`):
//! the droid's voice, the instructions for its voice and for its Codex
//! brain, Codex's model and effort, the camera and the idle time.
//!
//! The page reads and writes them through `portos agent settings` (which
//! changes the instance's `[config]` with the local API's
//! `instances/update`), never the instance file itself. Each change is
//! checked first, field by field, with the droid's own rules
//! ([`editable`], the same source file as `portos_agent::editable`), so
//! the page can say which field is wrong. Saving restarts the droid with
//! them: they apply from the next call.

use std::collections::BTreeMap;

use portos_config::Home;
use serde_json::{Map, Value, json};

use crate::agents::{Agents, DIR, clip};
use crate::first_run::droid_config;
use crate::page::Window;
use crate::portos::Portos;

// The rules, shared with `portos agent settings` without linking the
// droid's crate (as `agents` shares its list).
#[path = "../../portos-agent/src/editable.rs"]
#[allow(dead_code)]
pub mod editable;

/// The Realtime prompting guide, for the droid's live voice: linked beside
/// "Voice agent instructions".
pub const VOICE_PROMPTING_GUIDE: &str = "https://developers.openai.com/cookbook/examples/realtime_prompting_guide";
/// The Codex prompting guide, for Codex, the droid's delegate agent:
/// linked beside "Delegate agent instructions".
pub const CODEX_PROMPTING_GUIDE: &str = "https://developers.openai.com/cookbook/examples/gpt-5/codex_prompting_guide";
/// The only pages the settings window opens in the browser.
pub const LINKS: &[&str] = &[VOICE_PROMPTING_GUIDE, CODEX_PROMPTING_GUIDE];

/// The settings window: resizable, with the usual minimize, maximize and
/// close buttons (on macOS, the green button makes it full screen). The
/// page keeps its content at most 640 px wide, centred, with Save and
/// Cancel at the bottom.
pub const WINDOW: Window = Window { size: (600.0, 780.0), min_size: (420.0, 480.0), resizable: true, maximizable: true };

/// What the settings page asks for.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Command {
    /// The settings as they are.
    Load,
    /// Save these changes: each key's new value, `null` for its default.
    Save(Map<String, Value>),
    /// Open Choose agent (the setup window's agents).
    ChooseAgent,
    /// Open one of [`LINKS`] in the user's browser.
    OpenUrl(&'static str),
    /// Close the window, keeping nothing unsaved.
    Close,
}

impl Command {
    /// The command in a message from the page, if it is one.
    #[must_use]
    pub fn parse(body: &str) -> Option<Self> {
        let msg = serde_json::from_str::<Value>(body).ok()?;
        Some(match msg["cmd"].as_str()? {
            "settings-load" => Self::Load,
            "settings-save" => Self::Save(msg["changes"].as_object()?.clone()),
            "choose-agent" => Self::ChooseAgent,
            "open-url" => Self::OpenUrl(LINKS.iter().find(|url| msg["url"] == **url)?),
            "settings-close" => Self::Close,
            _ => return None,
        })
    }
}

fn problem(reason: &str, message: &str) -> Value {
    json!({"error": {"reason": reason, "message": message}})
}

/// The page's state: `{loaded, character, samples}`, where `loaded` is
/// `portos agent settings --json`, `character` the agent the droid is now
/// (`{id, name}`, or `null` for a character of the user's own) and
/// `samples` a recording in each voice that has one (`{voice: url}`). Or
/// `{error: {reason, message}}`.
#[must_use]
pub fn load(portos: &dyn Portos, home: &Home, agents: &Agents) -> Value {
    let o = match portos.run(&["--json", "agent", "settings"]) {
        Ok(o) => o,
        Err(e) => return problem("PORTOS_FAILED", &format!("cannot run portos: {e}")),
    };
    if o.code != 0 {
        let why = if o.stderr.trim().is_empty() { o.stdout.trim() } else { o.stderr.trim() };
        return problem("DROID_SETUP_FAILED", why.trim_start_matches("error: "));
    }
    let Ok(loaded) = serde_json::from_str::<Value>(o.stdout.trim()) else {
        return problem("PORTOS_FAILED", "`portos agent settings` printed something unexpected");
    };
    let character = droid_config(home).and_then(|c| agents.current(&c).map(|a| json!({"id": a.id, "name": a.name})));
    let samples: BTreeMap<&str, String> = agents
        .list
        .iter()
        .filter_map(|a| {
            let path = format!("{}/line-1.webm", a.id);
            clip(&path).map(|_| (a.voice.as_str(), format!("{DIR}/{path}")))
        })
        .collect();
    json!({"loaded": loaded, "character": character, "samples": samples})
}

/// `value` as `portos agent settings set` takes it: empty for the default.
fn as_text(value: &Value) -> String {
    match value {
        Value::Null => String::new(),
        Value::String(s) => s.clone(),
        other => other.to_string(),
    }
}

/// Saves `changes`: `{errors: {key: message}}` when a field is refused
/// (nothing is saved then), `{error: {reason, message}}` when saving
/// failed, or `{saved: true}` with the settings as [`load`] reads them.
#[must_use]
pub fn save(portos: &dyn Portos, home: &Home, agents: &Agents, changes: &Map<String, Value>) -> Value {
    let errors: Map<String, Value> =
        changes.iter().filter_map(|(key, value)| editable::check(key, value).err().map(|e| (key.clone(), json!(e.message)))).collect();
    if !errors.is_empty() {
        return json!({"errors": errors});
    }
    if changes.is_empty() {
        return json!({"saved": true});
    }
    let pairs: Vec<String> = changes.iter().map(|(key, value)| format!("{key}={}", as_text(value))).collect();
    let mut args = vec!["--json", "agent", "settings", "set"];
    args.extend(pairs.iter().map(String::as_str));
    let o = match portos.run(&args) {
        Ok(o) => o,
        Err(e) => return problem("PORTOS_FAILED", &format!("cannot run portos: {e}")),
    };
    if o.code != 0 {
        let why = if o.stderr.trim().is_empty() { o.stdout.trim() } else { o.stderr.trim() };
        return problem("SETTINGS_NOT_SAVED", &format!("The settings were not saved: {}", why.trim_start_matches("error: ")));
    }
    let mut state = load(portos, home, agents);
    state["saved"] = json!(true);
    state
}

#[cfg(test)]
mod tests {
    use std::cell::RefCell;

    use super::*;
    use crate::portos::Output;

    #[test]
    fn page_commands() {
        assert_eq!(Command::parse(r#"{"cmd":"settings-load"}"#), Some(Command::Load));
        let save = Command::parse(r#"{"cmd":"settings-save","changes":{"camera":true,"model":null}}"#).unwrap();
        let Command::Save(changes) = save else { panic!("{save:?}") };
        assert_eq!(Value::Object(changes), json!({"camera": true, "model": null}));
        assert_eq!(Command::parse(r#"{"cmd":"settings-save"}"#), None);
        assert_eq!(Command::parse(r#"{"cmd":"choose-agent"}"#), Some(Command::ChooseAgent));
        assert_eq!(Command::parse(r#"{"cmd":"settings-close"}"#), Some(Command::Close));
        assert_eq!(Command::parse(r#"{"cmd":"format-disk"}"#), None);
    }

    #[test]
    fn only_the_prompting_guides_open_in_the_browser() {
        for url in [VOICE_PROMPTING_GUIDE, CODEX_PROMPTING_GUIDE] {
            assert_eq!(Command::parse(&json!({"cmd": "open-url", "url": url}).to_string()), Some(Command::OpenUrl(url)));
        }
        for url in [
            json!("https://example.com/"),
            json!(format!("{VOICE_PROMPTING_GUIDE}?x")),
            json!(format!("{CODEX_PROMPTING_GUIDE} --flag")),
            json!("file:///C:/Windows/System32/calc.exe"),
            json!(null),
            json!(1),
        ] {
            assert_eq!(Command::parse(&json!({"cmd": "open-url", "url": url}).to_string()), None, "{url}");
        }
        assert_eq!(Command::parse(r#"{"cmd":"open-url"}"#), None);
    }

    #[test]
    fn the_window_can_be_resized_and_maximized() {
        let w = std::hint::black_box(WINDOW);
        assert!(w.resizable && w.maximizable, "{w:?}");
        assert!(w.min_size.0 <= w.size.0 && w.min_size.1 <= w.size.1, "{w:?}");
    }

    /// Answers `agent settings` with `{}` and records every run.
    struct Recorder(RefCell<Vec<Vec<String>>>, i32);

    impl Portos for Recorder {
        fn run(&self, args: &[&str]) -> std::io::Result<Output> {
            self.0.borrow_mut().push(args.iter().map(|a| (*a).to_owned()).collect());
            let stderr = if self.1 == 0 { String::new() } else { "error: the instance would not be valid".into() };
            Ok(Output { code: self.1, stdout: "{}".into(), stderr })
        }
        fn start_daemon(&self) -> std::io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn a_refused_field_is_named_and_nothing_is_saved() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("home"));
        let portos = Recorder(RefCell::new(vec![]), 0);
        let agents = Agents::new(None);
        // The page puts the quiet time in its range itself; the droid's check
        // still refuses one that is not.
        let changes =
            json!({"codex_reasoning_effort": "extreme", "live_instructions": "a".repeat(4001), "camera": true, "session_idle_seconds": 3});
        let state = save(&portos, &home, &agents, changes.as_object().unwrap());
        let errors = state["errors"].as_object().unwrap();
        assert_eq!(errors.keys().collect::<Vec<_>>(), ["codex_reasoning_effort", "live_instructions", "session_idle_seconds"]);
        assert!(errors["live_instructions"].as_str().unwrap().contains("at most 4000"));
        assert!(portos.0.borrow().is_empty(), "nothing was saved");
    }

    #[test]
    fn saving_sets_each_change_and_reads_them_back() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("home"));
        let portos = Recorder(RefCell::new(vec![]), 0);
        let agents = Agents::new(None);
        let changes = json!({"live_instructions": "Be a pirate.\nSay ahoy.", "camera": false, "model": null, "session_idle_seconds": 60});
        let state = save(&portos, &home, &agents, changes.as_object().unwrap());
        assert_eq!(state["saved"], true, "{state}");
        let runs = portos.0.borrow();
        assert_eq!(
            runs[0],
            [
                "--json",
                "agent",
                "settings",
                "set",
                "camera=false",
                "live_instructions=Be a pirate.\nSay ahoy.",
                "model=",
                "session_idle_seconds=60"
            ]
        );
        assert_eq!(runs[1], ["--json", "agent", "settings"], "read back");
        assert_eq!(state["samples"]["juniper"], "agents/shibu/line-1.webm", "a sample in each agent's voice");

        let refusing = Recorder(RefCell::new(vec![]), 3);
        let state = save(&refusing, &home, &agents, changes.as_object().unwrap());
        assert_eq!(state["error"]["reason"], "SETTINGS_NOT_SAVED");
        assert!(state["error"]["message"].as_str().unwrap().ends_with("the instance would not be valid"), "{state}");
        let state = load(&refusing, &home, &agents);
        assert_eq!(state["error"]["reason"], "DROID_SETUP_FAILED");
    }
}
