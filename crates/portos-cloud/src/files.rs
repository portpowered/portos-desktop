//! Private JSON files in the home: replaced atomically, `0600` on Unix.

use std::path::Path;

use portos_jsonrpc::RpcError;
use serde::Serialize;
use serde::de::DeserializeOwned;

pub fn load<T: DeserializeOwned>(path: &Path) -> Result<Option<T>, RpcError> {
    match std::fs::read(path) {
        Ok(bytes) => {
            serde_json::from_slice(&bytes).map(Some).map_err(|e| RpcError::internal(format!("{} is not valid: {e}", path.display())))
        }
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
        Err(e) => Err(io(path, "read", &e)),
    }
}

pub fn save<T: Serialize>(path: &Path, value: &T) -> Result<(), RpcError> {
    let dir = path.parent().unwrap_or(path);
    std::fs::create_dir_all(dir).map_err(|e| io(path, "create the directory for", &e))?;
    let tmp = path.with_extension("tmp");
    let bytes = serde_json::to_vec(value).map_err(|e| RpcError::internal(e.to_string()))?;
    write_private(&tmp, &bytes).map_err(|e| io(path, "write", &e))?;
    std::fs::rename(&tmp, path).map_err(|e| io(path, "replace", &e))
}

pub fn remove(path: &Path) -> Result<(), RpcError> {
    match std::fs::remove_file(path) {
        Ok(()) => Ok(()),
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
        Err(e) => Err(io(path, "remove", &e)),
    }
}

fn io(path: &Path, what: &str, e: &std::io::Error) -> RpcError {
    RpcError::internal(format!("cannot {what} {}: {e}", path.display()))
}

fn write_private(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.mode(0o600);
    }
    let mut file = options.open(path)?;
    file.write_all(bytes)?;
    file.sync_all()
}
