//! The last configuration a runtime accepted on this home, kept under
//! `state/last-known-good/` (architecture plan §6), so a daemon that starts
//! with a bad edit in `config/` still has something to run.

use std::path::PathBuf;

use crate::{ConfigIssues, DesiredState, Home, load_snapshot};

/// Where the copy lives.
#[must_use]
pub fn last_known_good_dir(home: &Home) -> PathBuf {
    home.state_dir().join("last-known-good")
}

/// The home as it would be with the copy as its configuration directory:
/// the same plugins, state and cache.
fn known_good_home(home: &Home, dir: PathBuf) -> Home {
    Home::with_dirs(home.root(), Some(dir), Some(home.cache_dir()))
}

/// Keeps a copy of `portos.toml` and `instances.d/*.toml` as the last known
/// good configuration, if the files still load to what was `accepted`. A
/// file edited after it was accepted makes this return `Ok(false)` and
/// keeps the previous copy.
pub fn save_last_known_good(home: &Home, accepted: &DesiredState) -> std::io::Result<bool> {
    let staging = home.state_dir().join("last-known-good.new");
    if staging.exists() {
        std::fs::remove_dir_all(&staging)?;
    }
    std::fs::create_dir_all(staging.join("instances.d"))?;
    std::fs::copy(home.config_file(), staging.join("portos.toml"))?;
    match std::fs::read_dir(home.instances_dir()) {
        Ok(entries) => {
            for entry in entries {
                let path = entry?.path();
                if path.is_file()
                    && path.extension().is_some_and(|e| e == "toml")
                    && let Some(name) = path.file_name()
                {
                    std::fs::copy(&path, staging.join("instances.d").join(name))?;
                }
            }
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
        Err(e) => return Err(e),
    }
    let same = load_snapshot(&known_good_home(home, staging.clone())).is_ok_and(|copy| same_state(&copy, accepted));
    if !same {
        std::fs::remove_dir_all(&staging)?;
        return Ok(false);
    }
    let dir = last_known_good_dir(home);
    if dir.exists() {
        std::fs::remove_dir_all(&dir)?;
    }
    std::fs::rename(&staging, &dir)?;
    Ok(true)
}

/// Loads the last known good configuration; `None` when there is none.
/// It is validated again, against the plugins installed now.
#[must_use]
pub fn load_last_known_good(home: &Home) -> Option<Result<DesiredState, ConfigIssues>> {
    let dir = last_known_good_dir(home);
    dir.join("portos.toml").is_file().then(|| load_snapshot(&known_good_home(home, dir)))
}

fn same_state(a: &DesiredState, b: &DesiredState) -> bool {
    a.config == b.config
        && a.instances.len() == b.instances.len()
        && a.instances
            .iter()
            .all(|(id, x)| b.instances.get(id).is_some_and(|y| x.revision == y.revision && x.spec.cloud.publish == y.spec.cloud.publish))
}
