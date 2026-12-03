use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use portos_config::Home;
use portos_domain::validate_name;
use portos_jsonrpc::{RpcError, error_codes};
use portos_plugin_host::{ProcessSpawner, SecretResolver, Spawner};

/// Generates generation and dispatch IDs.
pub trait IdSource: Send + Sync + 'static {
    fn next(&self, prefix: &str) -> String;
}

/// Random UUIDs (production).
pub struct UuidIds;

impl IdSource for UuidIds {
    fn next(&self, prefix: &str) -> String {
        format!("{prefix}-{}", uuid::Uuid::new_v4())
    }
}

/// Deterministic counter (tests).
#[derive(Default)]
pub struct SequentialIds(AtomicU64);

impl IdSource for SequentialIds {
    fn next(&self, prefix: &str) -> String {
        format!("{prefix}-{}", self.0.fetch_add(1, Ordering::Relaxed) + 1)
    }
}

/// Reads secrets from `private/secrets/<instance>/<name>`.
///
/// Interim store until OS vault integration (DPAPI/Keychain/Secret Service)
/// lands with packaging; the `private/` directory is restricted to the
/// runtime's identity. Values are never logged.
pub struct FileSecrets {
    dir: PathBuf,
}

impl FileSecrets {
    #[must_use]
    pub fn new(home: &Home) -> Self {
        Self { dir: home.private_dir().join("secrets") }
    }

    /// Whether `name` has a non-empty value for `instance_id`, without
    /// returning the value (`portos doctor`).
    #[must_use]
    pub fn is_set(&self, instance_id: &str, name: &str) -> bool {
        self.get(instance_id, name).is_ok_and(|v| !v.is_empty())
    }
}

impl SecretResolver for FileSecrets {
    fn get(&self, instance_id: &str, name: &str) -> Result<String, RpcError> {
        validate_name("secret name", name).map_err(|e| RpcError::invalid_params(e.to_string()))?;
        let path = self.dir.join(instance_id).join(name);
        std::fs::read_to_string(&path)
            .map(|s| s.trim_end_matches(['\r', '\n']).to_owned())
            .map_err(|_| RpcError::new(error_codes::NOT_FOUND, format!("secret {name:?} is not set for instance {instance_id:?}")))
    }
}

/// Side-effect boundaries the runtime depends on. Production code builds
/// [`RuntimeDeps::production`]; tests substitute in-memory workers, fixed
/// IDs and fake secrets while running the same runtime.
#[derive(Clone)]
pub struct RuntimeDeps {
    pub spawner: Arc<dyn Spawner>,
    pub secrets: Arc<dyn SecretResolver>,
    pub ids: Arc<dyn IdSource>,
}

impl RuntimeDeps {
    #[must_use]
    pub fn production(home: &Home) -> Self {
        Self { spawner: Arc::new(ProcessSpawner), secrets: Arc::new(FileSecrets::new(home)), ids: Arc::new(UuidIds) }
    }
}
