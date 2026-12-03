use std::io;
use std::path::{Path, PathBuf};

use crate::model::DEFAULT_PORTOS_TOML;
use crate::write::atomic_write;

/// Environment variable that selects the installation home.
pub const HOME_ENV: &str = "PORTOS_HOME";

/// The home's directory name under the per-user data directory.
pub const DEFAULT_DIR_NAME: &str = if cfg!(target_os = "linux") { "portos" } else { "PortOS" };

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
        Self::resolve_from(explicit, std::env::var_os(HOME_ENV), dirs::data_local_dir())
    }

    /// [`Home::resolve`] with the environment variable and the per-user
    /// data directory passed in. An empty `PORTOS_HOME` counts as unset.
    #[must_use]
    pub fn resolve_from(explicit: Option<PathBuf>, env: Option<std::ffi::OsString>, data_local_dir: Option<PathBuf>) -> Self {
        if let Some(p) = explicit {
            return Self::new(p);
        }
        if let Some(p) = env.filter(|v| !v.is_empty()) {
            return Self::new(PathBuf::from(p));
        }
        let base = data_local_dir.unwrap_or_else(|| PathBuf::from("."));
        Self::new(base.join(DEFAULT_DIR_NAME))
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
        let h = Home::resolve_from(Some(PathBuf::from("/x")), Some("/env".into()), Some(PathBuf::from("/data")));
        assert_eq!(h.root(), Path::new("/x"));
    }

    /// Test plan M09, the resolution half: without `--home`, `PORTOS_HOME`
    /// wins, an empty one is ignored, and otherwise the home is the
    /// per-user data directory (no system location, no admin rights).
    #[test]
    fn m09_the_default_home_is_per_user() {
        let data = Some(PathBuf::from("/user/data"));
        assert_eq!(Home::resolve_from(None, Some("/env".into()), data.clone()).root(), Path::new("/env"));
        assert_eq!(Home::resolve_from(None, Some("".into()), data.clone()).root(), Path::new("/user/data").join(DEFAULT_DIR_NAME));
        assert_eq!(Home::resolve_from(None, None, data).root(), Path::new("/user/data").join(DEFAULT_DIR_NAME));
        let expected = if cfg!(target_os = "linux") { "portos" } else { "PortOS" };
        assert_eq!(DEFAULT_DIR_NAME, expected);
        // `resolve` uses the platform's per-user data directory.
        let unset = std::env::var_os(HOME_ENV).is_none_or(|v| v.is_empty());
        if let (true, Some(base)) = (unset, dirs::data_local_dir()) {
            assert_eq!(Home::resolve(None).root(), base.join(DEFAULT_DIR_NAME));
        }
    }
}
