//! `portos agent doctor`: is this computer ready for the droid?

use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Serialize;

use crate::plugin::find_codex;

/// Where to look.
#[derive(Debug, Clone, Default)]
pub struct DoctorInput {
    /// The instance's `codex_path`, if set.
    pub codex_path: Option<PathBuf>,
    /// The folder of the agent worker (a bundled Codex sits beside it).
    pub beside: Option<PathBuf>,
    /// Whether the agent instance file exists.
    pub instance: bool,
    /// The installed agent plugin release, and whether it may load.
    pub plugin: Option<PluginCheck>,
}

/// The agent plugin release the droid uses, as the trust check sees it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct PluginCheck {
    pub version: String,
    /// `trusted-key`, `bundled`, `allow-unsigned` or `refused`.
    pub trust: String,
    /// Why it may not load, when `trust` is `refused`.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub refusal: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct CodexInfo {
    pub path: PathBuf,
    /// `codex --version`'s version, when it ran.
    pub version: Option<String>,
    /// Echo's patched build (`-portos` version suffix): needed for `voice = "realtime"`.
    pub patched: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct Doctor {
    /// Codex is found and runs: the droid can start.
    pub ready: bool,
    pub codex: Option<CodexInfo>,
    /// `claude` on `PATH`, for handing work to Claude Code.
    pub claude: Option<PathBuf>,
    pub instance: bool,
    /// The installed agent plugin release, when there is one.
    pub plugin: Option<PluginCheck>,
    /// What to do, in order.
    pub advice: Vec<String>,
}

/// How to get Codex.
pub const INSTALL_CODEX: &str =
    "Install Codex: `npm install -g @openai/codex` (see https://developers.openai.com/codex), then run `portos agent setup` again";

/// The version in `codex --version` output (`codex-cli 0.171.0`), and
/// whether it is the patched build.
#[must_use]
pub fn parse_version(output: &str) -> Option<(String, bool)> {
    let word = output.split_whitespace().find(|w| w.chars().next().is_some_and(|c| c.is_ascii_digit()))?;
    Some((word.to_owned(), word.ends_with("-portos")))
}

fn version_of(path: &Path) -> Option<String> {
    let mut cmd = Command::new(path);
    cmd.arg("--version").stdin(std::process::Stdio::null());
    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt as _;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }
    let out = cmd.output().ok().filter(|o| o.status.success())?;
    Some(String::from_utf8_lossy(&out.stdout).into_owned())
}

fn on_path(names: &[&str]) -> Option<PathBuf> {
    let path = std::env::var_os("PATH")?;
    std::env::split_paths(&path).flat_map(|dir| names.iter().map(move |n| dir.join(n))).find(|p| p.is_file())
}

/// Runs the checks. Runs `codex --version`, nothing else. A plugin
/// release that may not load makes the droid not ready.
#[must_use]
pub fn run(input: &DoctorInput) -> Doctor {
    let codex = find_codex(input.codex_path.as_deref(), input.beside.as_deref()).filter(|p| p.is_file()).map(|path| {
        let parsed = version_of(&path).as_deref().and_then(parse_version);
        CodexInfo { path, patched: parsed.as_ref().is_some_and(|p| p.1), version: parsed.map(|p| p.0) }
    });
    let claude = on_path(if cfg!(windows) { &["claude.exe", "claude.cmd"] } else { &["claude"] });
    let mut advice = Vec::new();
    let refusal = input.plugin.as_ref().and_then(|p| p.refusal.clone());
    let ready = codex.as_ref().is_some_and(|c| c.version.is_some()) && refusal.is_none();
    match &codex {
        None => advice.push(INSTALL_CODEX.to_owned()),
        Some(c) if c.version.is_none() => {
            advice.push(format!("{} does not run (`codex --version` failed); reinstall Codex", c.path.display()));
        }
        Some(_) => {}
    }
    if let Some(why) = refusal {
        advice.push(format!("{why}; run `portos agent setup` to reinstall the bundled release"));
    }
    if !input.instance {
        advice.push("Run `portos agent setup` to add the droid".to_owned());
    }
    if claude.is_none() {
        advice.push("Optional: install Claude Code (`claude`) so the droid can hand work to it".to_owned());
    }
    Doctor { ready, codex, claude, instance: input.instance, plugin: input.plugin.clone(), advice }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn doctor_parses_patched_version() {
        assert_eq!(parse_version("codex-cli 0.171.0\n"), Some(("0.171.0".into(), false)));
        assert_eq!(parse_version("codex-cli 0.175.0-portos"), Some(("0.175.0-portos".into(), true)));
        assert_eq!(parse_version("nothing here"), None);
    }

    #[test]
    fn missing_codex_advises_install() {
        let dir = tempfile::tempdir().unwrap();
        let d = run(&DoctorInput { codex_path: Some(dir.path().join("none")), beside: None, instance: false, plugin: None });
        assert!(!d.ready);
        assert_eq!(d.codex, None);
        assert_eq!(d.advice[0], INSTALL_CODEX);
    }

    #[test]
    fn a_refused_plugin_is_not_ready_and_says_why() {
        let plugin = PluginCheck { version: "0.1.0".into(), trust: "refused".into(), refusal: Some("plugin agent is unsigned".into()) };
        let d = run(&DoctorInput { codex_path: None, beside: None, instance: true, plugin: Some(plugin) });
        assert!(!d.ready);
        assert!(d.advice.iter().any(|a| a.starts_with("plugin agent is unsigned; run `portos agent setup`")), "{:?}", d.advice);
    }
}
