//! Creating, changing and deleting instance files (`portos instances
//! create|update|delete` and the matching local API methods). A new or
//! changed file is checked exactly as an apply would check it before it is
//! written, so these never leave an invalid file behind.

use std::path::{Path, PathBuf};

use serde_json::Value;
use toml_edit::DocumentMut;

use crate::{ConfigIssues, Home, atomic_write};

/// Why an instance file was not written or removed. Nothing was changed.
#[derive(Debug, thiserror::Error)]
pub enum InstanceEditError {
    #[error("{0}")]
    InvalidName(String),
    #[error("instance {id} already exists ({})", file.display())]
    Exists { id: String, file: PathBuf },
    #[error("no instance file has id {id:?}")]
    NotFound { id: String },
    #[error("{0}")]
    BadConfig(String),
    #[error("the instance would not be valid:\n{0}")]
    Invalid(ConfigIssues),
    #[error("cannot tell which file is instance {id}: {} is unreadable ({reason}); fix or remove it first", file.display())]
    Unreadable { id: String, file: PathBuf, reason: String },
    #[error("cannot write {}: {source}", path.display())]
    Io { path: PathBuf, source: std::io::Error },
}

fn io(path: &Path) -> impl FnOnce(std::io::Error) -> InstanceEditError {
    let path = path.to_path_buf();
    move |source| InstanceEditError::Io { path, source }
}

/// `[config]` as a TOML table: a JSON object, or `null` for none.
fn config_table(config: &Value) -> Result<toml::Table, InstanceEditError> {
    match config {
        Value::Null => Ok(toml::Table::new()),
        Value::Object(_) => toml::Table::try_from(config)
            .map_err(|e| InstanceEditError::BadConfig(format!("config cannot be written as TOML (TOML has no null): {e}"))),
        _ => Err(InstanceEditError::BadConfig("config must be an object".to_owned())),
    }
}

/// Writes `instances/<id>.toml` for a new instance of an installed plugin
/// release, with `config` (a JSON object, or `null`) as its `[config]`.
/// Refused when any instance file already has the ID. Returns the file.
pub fn create_instance(home: &Home, id: &str, plugin: &str, version: &str, config: &Value) -> Result<PathBuf, InstanceEditError> {
    portos_domain::validate_name("instance id", id).map_err(|e| InstanceEditError::InvalidName(e.to_string()))?;
    if let Some(file) = find_instance(home, id)? {
        return Err(InstanceEditError::Exists { id: id.to_owned(), file });
    }
    let file = home.instances_dir().join(format!("{id}.toml"));
    if file.exists() {
        return Err(InstanceEditError::Exists { id: id.to_owned(), file });
    }
    let mut instance = toml::Table::new();
    instance.insert("id".into(), id.into());
    instance.insert("plugin".into(), plugin.into());
    instance.insert("version".into(), version.into());
    let mut doc = toml::Table::new();
    doc.insert("schema_version".into(), i64::from(crate::model::SCHEMA_VERSION).into());
    doc.insert("instance".into(), instance.into());
    doc.insert("config".into(), config_table(config)?.into());
    let text = toml::to_string(&doc).map_err(|e| InstanceEditError::BadConfig(e.to_string()))?;
    crate::load::check_instance(home, &file, &text).map_err(InstanceEditError::Invalid)?;
    std::fs::create_dir_all(home.instances_dir()).map_err(io(&home.instances_dir()))?;
    atomic_write(&file, text.as_bytes()).map_err(io(&file))?;
    Ok(file)
}

/// Replaces the `[config]` of an instance's file, keeping the comments and
/// layout of everything else. Returns the file and whether it changed.
pub fn update_instance_config(home: &Home, id: &str, config: &Value) -> Result<(PathBuf, bool), InstanceEditError> {
    portos_domain::validate_name("instance id", id).map_err(|e| InstanceEditError::InvalidName(e.to_string()))?;
    let file = find_instance(home, id)?.ok_or_else(|| InstanceEditError::NotFound { id: id.to_owned() })?;
    let text = std::fs::read_to_string(&file).map_err(io(&file))?;
    let current: toml::Table = toml::from_str(&text).map_err(|e| unreadable(id, &file, e.message().to_owned()))?;
    let wanted = config_table(config)?;
    if current.get("config").and_then(toml::Value::as_table).cloned().unwrap_or_default() == wanted {
        return Ok((file, false));
    }
    let mut doc: DocumentMut = text.parse().map_err(|e| unreadable(id, &file, format!("{e}")))?;
    // The new table, parsed back so it is written as an ordinary `[config]`.
    let mut wrapper = toml::Table::new();
    wrapper.insert("config".into(), wanted.into());
    let rendered = toml::to_string(&wrapper).map_err(|e| InstanceEditError::BadConfig(e.to_string()))?;
    let new: DocumentMut = rendered.parse().map_err(|e| InstanceEditError::BadConfig(format!("{e}")))?;
    let new_config = new.get("config").cloned().unwrap_or_else(toml_edit::table);
    // Keep a comment above the old `[config]` header.
    let decor = doc.get("config").and_then(toml_edit::Item::as_table).map(|t| t.decor().clone());
    doc.insert("config", new_config);
    if let (Some(decor), Some(t)) = (decor, doc.get_mut("config").and_then(toml_edit::Item::as_table_mut)) {
        *t.decor_mut() = decor;
    }
    let text = doc.to_string();
    crate::load::check_instance(home, &file, &text).map_err(InstanceEditError::Invalid)?;
    atomic_write(&file, text.as_bytes()).map_err(io(&file))?;
    Ok((file, true))
}

/// Removes an instance's file. Its secrets and saved state are kept, so an
/// instance created again with the same ID finds them. Returns the file.
pub fn delete_instance(home: &Home, id: &str) -> Result<PathBuf, InstanceEditError> {
    portos_domain::validate_name("instance id", id).map_err(|e| InstanceEditError::InvalidName(e.to_string()))?;
    let file = find_instance(home, id)?.ok_or_else(|| InstanceEditError::NotFound { id: id.to_owned() })?;
    std::fs::remove_file(&file).map_err(io(&file))?;
    Ok(file)
}

fn unreadable(id: &str, file: &Path, reason: String) -> InstanceEditError {
    InstanceEditError::Unreadable { id: id.to_owned(), file: file.to_path_buf(), reason }
}

/// The instance file whose `[instance] id` is `id`, valid or not. A file
/// that cannot be parsed might be it, so it stops the search.
fn find_instance(home: &Home, id: &str) -> Result<Option<PathBuf>, InstanceEditError> {
    let mut issues = ConfigIssues::default();
    let files = crate::load::instance_files(&home.instances_dir(), &mut issues);
    if let Some(issue) = issues.0.first() {
        return Err(unreadable(id, &issue.file, issue.message.clone()));
    }
    for file in files {
        let text = std::fs::read_to_string(&file).map_err(|e| unreadable(id, &file, e.to_string()))?;
        let value: toml::Value = toml::from_str(&text).map_err(|e| unreadable(id, &file, e.message().to_owned()))?;
        if value.get("instance").and_then(|i| i.get("id")).and_then(toml::Value::as_str) == Some(id) {
            return Ok(Some(file));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    #![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

    use serde_json::json;

    use super::*;

    /// A home with an installed `lamp` 1.0.0 whose config allows `level`
    /// (an integer) only.
    fn home() -> (tempfile::TempDir, Home) {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("home"));
        home.init().unwrap();
        let cfg = std::fs::read_to_string(home.config_file()).unwrap().replace("allow_unsigned = false", "allow_unsigned = true");
        std::fs::write(home.config_file(), cfg).unwrap();
        let release = home.plugin_dir("lamp", "1.0.0");
        std::fs::create_dir_all(release.join("bin")).unwrap();
        std::fs::write(release.join(format!("bin/worker{}", std::env::consts::EXE_SUFFIX)), b"bin").unwrap();
        let manifest = "manifest_version = 1
[plugin]
id = \"lamp\"
version = \"1.0.0\"
name = \"Lamp\"
                        [protocol]
minimum = 1
maximum = 1
transport = \"stdio-jsonrpc\"
                        [runtime]
kind = \"native\"
executable = \"bin/worker\"
                        [instance]
config_schema = \"config.schema.json\"
";
        std::fs::write(release.join("plugin.toml"), manifest).unwrap();
        std::fs::write(
            release.join("config.schema.json"),
            r#"{"type": "object", "additionalProperties": false, "properties": {"level": {"type": "integer"}}}"#,
        )
        .unwrap();
        (dir, home)
    }

    #[test]
    fn an_instance_is_created_changed_and_deleted() {
        let (_d, home) = home();
        let file = create_instance(&home, "desk", "lamp", "1.0.0", &json!({"level": 3})).unwrap();
        assert_eq!(file, home.instances_dir().join("desk.toml"));
        let desired = crate::load_snapshot(&home).unwrap();
        assert_eq!(desired.instances["desk"].config, json!({"level": 3}));
        assert!(matches!(create_instance(&home, "desk", "lamp", "1.0.0", &Value::Null), Err(InstanceEditError::Exists { .. })));

        // A comment the user added survives a change of `[config]`.
        let text = std::fs::read_to_string(&file).unwrap().replace("[instance]", "# the desk lamp\n[instance]");
        std::fs::write(&file, text).unwrap();
        assert_eq!(update_instance_config(&home, "desk", &json!({"level": 3})).unwrap(), (file.clone(), false));
        assert_eq!(update_instance_config(&home, "desk", &json!({"level": 7})).unwrap(), (file.clone(), true));
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.contains("# the desk lamp\n[instance]"), "{text}");
        assert_eq!(crate::load_snapshot(&home).unwrap().instances["desk"].config, json!({"level": 7}));
        assert!(update_instance_config(&home, "desk", &Value::Null).unwrap().1);
        assert_eq!(crate::load_snapshot(&home).unwrap().instances["desk"].config, json!({}));

        assert_eq!(delete_instance(&home, "desk").unwrap(), file);
        assert!(!file.exists());
        assert!(matches!(delete_instance(&home, "desk"), Err(InstanceEditError::NotFound { .. })));
        assert!(matches!(update_instance_config(&home, "desk", &Value::Null), Err(InstanceEditError::NotFound { .. })));
    }

    #[test]
    fn nothing_invalid_is_written() {
        let (_d, home) = home();
        let refused = |r: Result<PathBuf, InstanceEditError>| match r {
            Err(InstanceEditError::Invalid(issues)) => issues.to_string(),
            other => panic!("{other:?}"),
        };
        assert!(refused(create_instance(&home, "desk", "lamp", "1.0.0", &json!({"colour": 1}))).contains("colour"));
        assert!(refused(create_instance(&home, "desk", "lamp", "9.0.0", &Value::Null)).contains("lamp@9.0.0"));
        assert!(matches!(create_instance(&home, "desk", "lamp", "1.0.0", &json!([1])), Err(InstanceEditError::BadConfig(_))));
        assert!(matches!(create_instance(&home, "desk", "lamp", "1.0.0", &json!({"a": null})), Err(InstanceEditError::BadConfig(_))));
        assert!(matches!(create_instance(&home, "../x", "lamp", "1.0.0", &Value::Null), Err(InstanceEditError::InvalidName(_))));
        assert_eq!(std::fs::read_dir(home.instances_dir()).unwrap().count(), 0, "no file written");

        // Another file already has the ID, under a different file name.
        std::fs::write(home.instances_dir().join("mine.toml"), "[instance]\nid = \"desk\"\n").unwrap();
        assert!(matches!(create_instance(&home, "desk", "lamp", "1.0.0", &Value::Null), Err(InstanceEditError::Exists { .. })));
        std::fs::remove_file(home.instances_dir().join("mine.toml")).unwrap();

        create_instance(&home, "desk", "lamp", "1.0.0", &Value::Null).unwrap();
        let before = std::fs::read_to_string(home.instances_dir().join("desk.toml")).unwrap();
        match update_instance_config(&home, "desk", &json!({"level": "high"})) {
            Err(InstanceEditError::Invalid(issues)) => assert!(issues.to_string().contains("level"), "{issues}"),
            other => panic!("{other:?}"),
        }
        assert_eq!(std::fs::read_to_string(home.instances_dir().join("desk.toml")).unwrap(), before, "unchanged");

        // A file that cannot be parsed might be the instance.
        std::fs::write(home.instances_dir().join("broken.toml"), "[instance\n").unwrap();
        assert!(matches!(delete_instance(&home, "desk"), Err(InstanceEditError::Unreadable { .. })));
        assert!(home.instances_dir().join("desk.toml").exists());
    }
}
