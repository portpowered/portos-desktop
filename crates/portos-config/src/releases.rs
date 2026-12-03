//! Installed plugin releases: listing them (`portos plugin list`,
//! `plugins/list`) and removing one (`portos plugin remove`).

use std::path::{Path, PathBuf};

use serde_json::{Value, json};

use crate::{Home, Trust, read_plugin};

/// Every release under `plugins/`, checked against the home's trusted
/// keys: `{id, version, name, signature, key, path}`, or `{id, version,
/// error, path}` for one that does not load. Directories left by an
/// interrupted install or removal (names starting with `.`) are skipped.
#[must_use]
pub fn installed_plugins(home: &Home) -> Vec<Value> {
    let mut found = Vec::new();
    let trust = Trust::of_home(home);
    let visible = |e: &std::fs::DirEntry| !e.file_name().to_string_lossy().starts_with('.');
    let Ok(ids) = std::fs::read_dir(home.plugins_dir()) else { return found };
    let mut ids: Vec<_> = ids.filter_map(Result::ok).filter(visible).collect();
    ids.sort_by_key(std::fs::DirEntry::file_name);
    for id in ids {
        let Ok(versions) = std::fs::read_dir(id.path()) else { continue };
        let mut versions: Vec<_> = versions.filter_map(Result::ok).filter(visible).collect();
        versions.sort_by_key(std::fs::DirEntry::file_name);
        for v in versions {
            found.push(match read_plugin(&v.path(), &trust.keys) {
                Ok(p) => {
                    let (signature, key) = p.signature.label();
                    json!({
                        "id": p.manifest.plugin.id,
                        "version": p.manifest.plugin.version,
                        "name": p.manifest.plugin.name,
                        "signature": signature,
                        "key": key,
                        "path": p.dir.display().to_string(),
                    })
                }
                Err(e) => json!({
                    "id": id.file_name().to_string_lossy(),
                    "version": v.file_name().to_string_lossy(),
                    "error": e,
                    "path": v.path().display().to_string(),
                }),
            });
        }
    }
    found
}

/// The installed releases of one plugin, as [`installed_plugins`] lists
/// them, each with `usedBy`: the instances whose file names it (applied or
/// not), so a release with none can be removed.
pub fn plugin_versions(home: &Home, id: &str) -> Result<Vec<Value>, RemovePluginError> {
    portos_domain::validate_name("plugin id", id).map_err(|e| RemovePluginError::InvalidName(e.to_string()))?;
    let mut releases: Vec<Value> = installed_plugins(home).into_iter().filter(|p| p["id"] == id).collect();
    if releases.is_empty() {
        return Err(RemovePluginError::NotInstalled { id: id.to_owned(), version: "(any version)".to_owned() });
    }
    for r in &mut releases {
        let version = r["version"].as_str().unwrap_or_default().to_owned();
        r["usedBy"] = json!(instances_using(&home.instances_dir(), id, &version)?);
    }
    Ok(releases)
}

/// Why a plugin release was not removed. Nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum RemovePluginError {
    #[error("{0}")]
    InvalidName(String),
    #[error("{id} {version} is not installed")]
    NotInstalled { id: String, version: String },
    #[error("{id} {version} is used by {}; remove or change those instances first", instances.join(", "))]
    InUse { id: String, version: String, instances: Vec<String> },
    #[error("cannot tell which plugin {} uses: {reason}; fix or remove it first", file.display())]
    Unreadable { file: PathBuf, reason: String },
    #[error("cannot remove {}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
}

/// Removes `plugins/<id>/<version>/` from the home, unless an instance
/// file names that release. Every instance file is read, valid or not, so
/// an edit that is not applied yet is counted too. Returns the removed
/// directory.
pub fn remove_plugin(home: &Home, id: &str, version: &str) -> Result<PathBuf, RemovePluginError> {
    portos_domain::validate_name("plugin id", id).map_err(|e| RemovePluginError::InvalidName(e.to_string()))?;
    if version.is_empty() || !crate::load::is_safe_component(version) || version.starts_with('.') {
        return Err(RemovePluginError::InvalidName(format!("invalid plugin version {version:?}")));
    }
    let dir = home.plugin_dir(id, version);
    if !dir.join("plugin.toml").is_file() {
        return Err(RemovePluginError::NotInstalled { id: id.to_owned(), version: version.to_owned() });
    }
    let instances = instances_using(&home.instances_dir(), id, version)?;
    if !instances.is_empty() {
        return Err(RemovePluginError::InUse { id: id.to_owned(), version: version.to_owned(), instances });
    }
    // Move it aside first, so a failure part-way never leaves a release
    // that looks installed but is missing files.
    let parent = dir.parent().unwrap_or(&dir).to_path_buf();
    let doomed = parent.join(format!(".{version}.removing"));
    let io = |path: &Path| {
        let path = path.to_path_buf();
        move |source| RemovePluginError::Io { path, source }
    };
    let _ = std::fs::remove_dir_all(&doomed);
    std::fs::rename(&dir, &doomed).map_err(io(&dir))?;
    std::fs::remove_dir_all(&doomed).map_err(io(&doomed))?;
    // The plugin's directory goes too once no release is left.
    let _ = std::fs::remove_dir(&parent);
    Ok(dir)
}

/// The instance IDs (or, for a file without one, its file name) whose
/// `[instance]` names `plugin` at `version`.
fn instances_using(dir: &Path, plugin: &str, version: &str) -> Result<Vec<String>, RemovePluginError> {
    let mut issues = crate::ConfigIssues::default();
    let mut found = Vec::new();
    for file in crate::load::instance_files(dir, &mut issues) {
        let unreadable = |reason: String| RemovePluginError::Unreadable { file: file.clone(), reason };
        let text = std::fs::read_to_string(&file).map_err(|e| unreadable(e.to_string()))?;
        let value: toml::Value = toml::from_str(&text).map_err(|e| unreadable(e.message().to_owned()))?;
        let instance = value.get("instance");
        let field = |key: &str| instance.and_then(|i| i.get(key)).and_then(toml::Value::as_str);
        if field("plugin") == Some(plugin) && field("version") == Some(version) {
            let name = || file.file_name().map_or_else(String::new, |n| n.to_string_lossy().into_owned());
            found.push(field("id").map_or_else(name, str::to_owned));
        }
    }
    if let Some(issue) = issues.0.first() {
        return Err(RemovePluginError::Unreadable { file: issue.file.clone(), reason: issue.message.clone() });
    }
    Ok(found)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use super::*;

    fn home() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("home"));
        home.init().unwrap();
        for v in ["1.0.0", "2.0.0"] {
            let release = home.plugin_dir("lamp", v);
            std::fs::create_dir_all(release.join("bin")).unwrap();
            std::fs::write(release.join("plugin.toml"), "manifest_version = 1\n").unwrap();
            std::fs::write(release.join("bin/worker"), "x").unwrap();
        }
        (dir, home)
    }

    fn instance(home: &Home, file: &str, body: &str) {
        std::fs::write(home.instances_dir().join(file), body).unwrap();
    }

    #[test]
    fn a_release_in_use_is_kept_and_an_unused_one_removed() {
        let (_d, home) = home();
        instance(&home, "a.toml", "schema_version = 1\n[instance]\nid = \"desk\"\nplugin = \"lamp\"\nversion = \"1.0.0\"\n");
        // Not valid configuration, but it still names the release.
        instance(&home, "b.toml", "[instance]\nplugin = \"lamp\"\nversion = \"1.0.0\"\nnope = 1\n");
        match remove_plugin(&home, "lamp", "1.0.0").unwrap_err() {
            RemovePluginError::InUse { instances, .. } => assert_eq!(instances, ["desk", "b.toml"]),
            e => panic!("{e}"),
        }
        assert!(home.plugin_dir("lamp", "1.0.0").join("bin/worker").is_file(), "nothing removed");

        assert_eq!(remove_plugin(&home, "lamp", "2.0.0").unwrap(), home.plugin_dir("lamp", "2.0.0"));
        assert!(!home.plugin_dir("lamp", "2.0.0").exists());
        assert!(home.plugin_dir("lamp", "1.0.0").exists());
        assert!(matches!(remove_plugin(&home, "lamp", "2.0.0"), Err(RemovePluginError::NotInstalled { .. })));

        std::fs::remove_file(home.instances_dir().join("a.toml")).unwrap();
        std::fs::remove_file(home.instances_dir().join("b.toml")).unwrap();
        remove_plugin(&home, "lamp", "1.0.0").unwrap();
        assert!(!home.plugins_dir().join("lamp").exists(), "the empty plugin directory goes too");
    }

    #[test]
    fn the_versions_of_a_plugin_say_which_instances_use_them() {
        let (_d, home) = home();
        instance(&home, "a.toml", "[instance]\nid = \"desk\"\nplugin = \"lamp\"\nversion = \"2.0.0\"\n");
        let versions = plugin_versions(&home, "lamp").unwrap();
        let used: Vec<_> = versions.iter().map(|v| (v["version"].as_str().unwrap(), v["usedBy"].clone())).collect();
        assert_eq!(used, [("1.0.0", json!([])), ("2.0.0", json!(["desk"]))]);
        assert!(matches!(plugin_versions(&home, "fan"), Err(RemovePluginError::NotInstalled { .. })));
        assert!(matches!(plugin_versions(&home, ".."), Err(RemovePluginError::InvalidName(_))));
    }

    #[test]
    fn leftovers_of_an_interrupted_install_are_not_listed() {
        let (_d, home) = home();
        std::fs::create_dir_all(home.plugins_dir().join("lamp/.3.0.0.installing")).unwrap();
        let listed = installed_plugins(&home);
        let versions: Vec<_> = listed.iter().map(|p| p["version"].as_str().unwrap()).collect();
        assert_eq!(versions, ["1.0.0", "2.0.0"], "{listed:?}");
        assert!(listed.iter().all(|p| p["error"].is_string()), "the test releases have no valid manifest: {listed:?}");
    }

    #[test]
    fn an_unreadable_instance_file_or_a_bad_name_removes_nothing() {
        let (_d, home) = home();
        instance(&home, "a.toml", "[instance\n");
        assert!(matches!(remove_plugin(&home, "lamp", "1.0.0"), Err(RemovePluginError::Unreadable { .. })));
        assert!(home.plugin_dir("lamp", "1.0.0").exists());
        for (id, version) in [("..", "1.0.0"), ("lamp", ".."), ("lamp", "../2.0.0"), ("lamp", ""), ("lamp", ".1.0.0.installing")] {
            assert!(matches!(remove_plugin(&home, id, version), Err(RemovePluginError::InvalidName(_))), "{id} {version}");
        }
        assert!(home.plugin_dir("lamp", "2.0.0").exists());
    }
}
