use std::io;
use std::path::{Path, PathBuf};

use crate::model::DEFAULT_PORTOS_TOML;
use crate::write::atomic_write;

/// Environment variable that selects the installation home.
pub const HOME_ENV: &str = "PORTOS_HOME";

/// The installation home layout (architecture plan §6).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Home {
    root: PathBuf,
}

impl Home {
    #[must_use]
    pub fn new(root: impl Into<PathBuf>) -> Self {
        Self { root: root.into() }
    }

    /// Resolves `--home`, then `PORTOS_HOME`, then the per-user default
    /// (`%LOCALAPPDATA%\PortOS`, `~/Library/Application Support/PortOS`,
    /// `~/.local/share/portos`). Installed services pass an explicit home.
    #[must_use]
    pub fn resolve(explicit: Option<PathBuf>) -> Self {
        if let Some(p) = explicit {
            return Self::new(p);
        }
        if let Some(p) = std::env::var_os(HOME_ENV).filter(|v| !v.is_empty()) {
            return Self::new(PathBuf::from(p));
        }
        let base = dirs::data_local_dir().unwrap_or_else(|| PathBuf::from("."));
        let name = if cfg!(target_os = "linux") { "portos" } else { "PortOS" };
        Self::new(base.join(name))
    }

    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }
    #[must_use]
    pub fn config_dir(&self) -> PathBuf {
        self.root.join("config")
    }
    #[must_use]
    pub fn config_file(&self) -> PathBuf {
        self.config_dir().join("portos.toml")
    }
    #[must_use]
    pub fn instances_dir(&self) -> PathBuf {
        self.config_dir().join("instances.d")
    }
    #[must_use]
    pub fn policies_dir(&self) -> PathBuf {
        self.config_dir().join("policies.d")
    }
    #[must_use]
    pub fn plugins_dir(&self) -> PathBuf {
        self.root.join("plugins")
    }
    #[must_use]
    pub fn plugin_dir(&self, id: &str, version: &str) -> PathBuf {
        self.plugins_dir().join(id).join(version)
    }
    #[must_use]
    pub fn instance_data_dir(&self, instance_id: &str) -> PathBuf {
        self.root.join("instances").join(instance_id).join("data")
    }
    #[must_use]
    pub fn private_dir(&self) -> PathBuf {
        self.root.join("private")
    }
    #[must_use]
    pub fn state_dir(&self) -> PathBuf {
        self.root.join("state")
    }
    #[must_use]
    pub fn lock_file(&self) -> PathBuf {
        self.state_dir().join("portos.lock")
    }
    #[must_use]
    pub fn installation_file(&self) -> PathBuf {
        self.state_dir().join("installation.json")
    }
    #[must_use]
    pub fn cache_dir(&self) -> PathBuf {
        self.root.join("cache")
    }
    #[must_use]
    pub fn logs_dir(&self) -> PathBuf {
        self.root.join("logs")
    }

    /// Creates the directory layout and a default `portos.toml` if missing.
    /// Returns `true` when the config file was created.
    pub fn init(&self) -> io::Result<bool> {
        for dir in [
            self.config_dir(),
            self.instances_dir(),
            self.policies_dir(),
            self.plugins_dir(),
            self.private_dir(),
            self.state_dir(),
            self.cache_dir(),
            self.logs_dir(),
        ] {
            std::fs::create_dir_all(dir)?;
        }
        let file = self.config_file();
        if file.exists() {
            return Ok(false);
        }
        atomic_write(&file, DEFAULT_PORTOS_TOML.as_bytes())?;
        Ok(true)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn init_is_idempotent() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path().join("h"));
        assert!(home.init().unwrap());
        assert!(!home.init().unwrap());
        assert!(home.instances_dir().is_dir());
        assert!(home.state_dir().is_dir());
    }

    #[test]
    fn explicit_home_wins() {
        let h = Home::resolve(Some(PathBuf::from("/x")));
        assert_eq!(h.root(), Path::new("/x"));
    }
}
