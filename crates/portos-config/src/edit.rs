//! Edits to user-written config files that keep their comments and layout.

use std::io;
use std::path::Path;

use toml_edit::{DocumentMut, Item, table, value};

use crate::atomic_write;

/// Sets `[cloud] publish` in an instance file, adding the table if needed.
/// Returns whether the file changed; it is replaced atomically.
pub fn set_instance_publish(file: &Path, publish: bool) -> io::Result<bool> {
    set_bool(file, "cloud", "publish", publish)
}

/// Sets `[instance] enabled` in an instance file. Returns whether the file
/// changed; it is replaced atomically.
pub fn set_instance_enabled(file: &Path, enabled: bool) -> io::Result<bool> {
    set_bool(file, "instance", "enabled", enabled)
}

/// Sets `[<section>] <key>`, adding the table if needed and keeping the
/// comments and layout of everything else.
fn set_bool(file: &Path, section: &str, key: &str, on: bool) -> io::Result<bool> {
    let text = std::fs::read_to_string(file)?;
    let invalid = |why: String| io::Error::new(io::ErrorKind::InvalidData, format!("{}: {why}", file.display()));
    let mut doc: DocumentMut = text.parse().map_err(|e| invalid(format!("{e}")))?;
    let t = doc.entry(section).or_insert_with(table).as_table_like_mut().ok_or_else(|| invalid(format!("`{section}` is not a table")))?;
    if t.get(key).and_then(Item::as_bool) == Some(on) {
        return Ok(false);
    }
    match t.get_mut(key).and_then(Item::as_value_mut) {
        // Keep the spacing and any comment around the old value.
        Some(old) => {
            let decor = old.decor().clone();
            *old = on.into();
            *old.decor_mut() = decor;
        }
        None => {
            t.insert(key, value(on));
        }
    }
    atomic_write(file, doc.to_string().as_bytes())?;
    Ok(true)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn publication_is_set_and_comments_are_kept() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lights.toml");
        let original = "# my lights\nschema_version = 1\n[instance]\nid = \"lights\" # kitchen bridge\n[config]\nx = 1\n";
        std::fs::write(&file, original).unwrap();
        assert!(set_instance_publish(&file, true).unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        assert!(text.starts_with(original), "{text}");
        let parsed: toml::Value = toml::from_str(&text).unwrap();
        assert_eq!(parsed["cloud"]["publish"].as_bool(), Some(true));
        assert!(!set_instance_publish(&file, true).unwrap(), "already published");

        std::fs::write(&file, "[cloud] # shared?\npublish = true # yes\n").unwrap();
        assert!(set_instance_publish(&file, false).unwrap());
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "[cloud] # shared?\npublish = false # yes\n");

        std::fs::write(&file, "cloud = 3\n").unwrap();
        assert_eq!(set_instance_publish(&file, true).unwrap_err().kind(), io::ErrorKind::InvalidData);
        assert_eq!(std::fs::read_to_string(&file).unwrap(), "cloud = 3\n", "nothing written on error");
    }

    #[test]
    fn an_instance_is_disabled_and_enabled_in_place() {
        let dir = tempfile::tempdir().unwrap();
        let file = dir.path().join("lights.toml");
        std::fs::write(&file, "schema_version = 1\n[instance] # mine\nid = \"lights\"\n[config]\nx = 1\n").unwrap();
        assert!(set_instance_enabled(&file, false).unwrap());
        let text = std::fs::read_to_string(&file).unwrap();
        assert_eq!(text, "schema_version = 1\n[instance] # mine\nid = \"lights\"\nenabled = false\n[config]\nx = 1\n");
        assert!(!set_instance_enabled(&file, false).unwrap(), "already disabled");
        assert!(set_instance_enabled(&file, true).unwrap());
        let parsed: toml::Value = toml::from_str(&std::fs::read_to_string(&file).unwrap()).unwrap();
        assert_eq!(parsed["instance"]["enabled"].as_bool(), Some(true));
    }
}
