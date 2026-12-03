use std::fs::{File, OpenOptions, TryLockError};

use portos_config::Home;

#[derive(Debug, thiserror::Error)]
pub enum LockError {
    #[error("another Port OS runtime owns {0}")]
    Busy(String),
    #[error("cannot lock {path}: {source}")]
    Io { path: String, source: std::io::Error },
}

/// Exclusive ownership of a home: one runtime per home (architecture plan
/// §11a). Released when dropped or when the process exits.
#[derive(Debug)]
pub struct HomeLock {
    _file: File,
}

impl HomeLock {
    pub fn try_acquire(home: &Home) -> Result<Self, LockError> {
        let path = home.lock_file();
        let io = |source| LockError::Io { path: path.display().to_string(), source };
        if let Some(dir) = path.parent() {
            std::fs::create_dir_all(dir).map_err(io)?;
        }
        let file = OpenOptions::new().create(true).truncate(false).write(true).open(&path).map_err(io)?;
        match file.try_lock() {
            Ok(()) => Ok(Self { _file: file }),
            Err(TryLockError::WouldBlock) => Err(LockError::Busy(home.root().display().to_string())),
            Err(TryLockError::Error(e)) => Err(io(e)),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn second_lock_is_busy_until_release() {
        let dir = tempfile::tempdir().unwrap();
        let home = Home::new(dir.path());
        let first = HomeLock::try_acquire(&home).unwrap();
        assert!(matches!(HomeLock::try_acquire(&home), Err(LockError::Busy(_))));
        drop(first);
        // On Unix the lock belongs to the open file description, and a child
        // that another test forks at that moment shares it until it execs
        // (the descriptor is close-on-exec), so the release can lag briefly.
        let deadline = std::time::Instant::now() + std::time::Duration::from_secs(10);
        loop {
            match HomeLock::try_acquire(&home) {
                Ok(_) => break,
                Err(LockError::Busy(_)) if std::time::Instant::now() < deadline => std::thread::yield_now(),
                Err(e) => panic!("the lock was not released: {e}"),
            }
        }
    }
}
