//! The stored grant and where it lives.

use std::fmt;
use std::path::PathBuf;

use base64::Engine;
use base64::engine::general_purpose::STANDARD;
use portos_config::Home;
use portos_jsonrpc::{RpcError, error_codes};
use serde::{Deserialize, Serialize};

use crate::{DpopKey, TokenReply};

/// A linked computer's credentials: tokens, their expiry (Unix seconds,
/// because it must survive a restart) and the DPoP key they are bound to.
/// `Debug` shows none of the secrets.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Grant {
    pub access_token: String,
    pub refresh_token: Option<String>,
    pub expires_at: u64,
    pub scope: String,
    dpop_seed: String,
}

impl Grant {
    #[must_use]
    pub fn new(reply: &TokenReply, key: &DpopKey, now: u64) -> Self {
        Self {
            access_token: reply.access_token.clone(),
            refresh_token: reply.refresh_token.clone(),
            expires_at: now + reply.expires_in,
            scope: reply.scope.clone().unwrap_or_default(),
            dpop_seed: STANDARD.encode(key.seed()),
        }
    }

    /// The DPoP key the tokens are bound to.
    pub fn key(&self) -> Result<DpopKey, RpcError> {
        let seed: [u8; 32] = STANDARD
            .decode(&self.dpop_seed)
            .ok()
            .and_then(|b| b.try_into().ok())
            .ok_or_else(|| RpcError::internal("the stored cloud grant has an invalid key; run `portos cloud link` again"))?;
        Ok(DpopKey::from_seed(seed))
    }
}

impl fmt::Debug for Grant {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Grant").field("expires_at", &self.expires_at).field("scope", &self.scope).finish_non_exhaustive()
    }
}

/// Where the grant is kept. Saves replace the whole grant atomically.
pub trait GrantStore: Send + Sync + 'static {
    fn load(&self) -> Result<Option<Grant>, RpcError>;
    fn save(&self, grant: &Grant) -> Result<(), RpcError>;
    fn clear(&self) -> Result<(), RpcError>;
}

/// `private/cloud/grant.json` in the home. Interim store until the OS
/// vaults (DPAPI/Keychain/Secret Service) land with packaging; the
/// `private/` directory is restricted to the runtime's identity, and on
/// Unix the file is `0600`.
pub struct FileGrantStore {
    path: PathBuf,
}

impl FileGrantStore {
    #[must_use]
    pub fn new(home: &Home) -> Self {
        Self { path: home.private_dir().join("cloud").join("grant.json") }
    }

    fn io(&self, what: &str, e: &std::io::Error) -> RpcError {
        RpcError::new(error_codes::INTERNAL_ERROR, format!("cannot {what} {}: {e}", self.path.display()))
    }
}

impl GrantStore for FileGrantStore {
    fn load(&self) -> Result<Option<Grant>, RpcError> {
        match std::fs::read(&self.path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .map(Some)
                .map_err(|e| RpcError::internal(format!("{} is not a valid cloud grant: {e}", self.path.display()))),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(None),
            Err(e) => Err(self.io("read", &e)),
        }
    }

    fn save(&self, grant: &Grant) -> Result<(), RpcError> {
        let dir = self.path.parent().unwrap_or(&self.path);
        std::fs::create_dir_all(dir).map_err(|e| self.io("create the directory for", &e))?;
        let tmp = self.path.with_extension("json.tmp");
        let bytes = serde_json::to_vec_pretty(grant).map_err(|e| RpcError::internal(e.to_string()))?;
        write_private(&tmp, &bytes).map_err(|e| self.io("write", &e))?;
        std::fs::rename(&tmp, &self.path).map_err(|e| self.io("replace", &e))
    }

    fn clear(&self) -> Result<(), RpcError> {
        match std::fs::remove_file(&self.path) {
            Ok(()) => Ok(()),
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => Ok(()),
            Err(e) => Err(self.io("remove", &e)),
        }
    }
}

fn write_private(path: &std::path::Path, bytes: &[u8]) -> std::io::Result<()> {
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
