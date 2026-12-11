use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

use portos_config::{ConfigIssues, DesiredState, Home};
use portos_domain::validate_name;
use portos_jsonrpc::{RpcError, error_codes};
use portos_plugin_host::{HostServices, MediaHost, ProcessSpawner, SecretResolver, Spawner};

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

/// Loads a home's configuration: [`portos_config::load_snapshot`] in
/// production. It reads and hashes every file of a bundled plugin, which can
/// take seconds, so the runtime calls it on the blocking pool.
pub type ConfigLoader = Arc<dyn Fn(&Home) -> Result<DesiredState, ConfigIssues> + Send + Sync>;

/// Side-effect boundaries the runtime depends on. Production code builds
/// [`RuntimeDeps::production`]; tests substitute in-memory workers, fixed
/// IDs and fake secrets while running the same runtime.
#[derive(Clone)]
pub struct RuntimeDeps {
    pub spawner: Arc<dyn Spawner>,
    pub secrets: Arc<dyn SecretResolver>,
    pub ids: Arc<dyn IdSource>,
    /// The media store workers write images into (`media/create`); `None`
    /// offers workers no media.
    pub media: Option<Arc<portos_media::MediaStore>>,
    /// How the home's configuration is loaded.
    pub load: ConfigLoader,
}

impl RuntimeDeps {
    #[must_use]
    pub fn production(home: &Home) -> Self {
        let media = match portos_media::MediaStore::open(home.private_dir().join("media"), portos_media::Limits::default()) {
            Ok(store) => Some(Arc::new(store)),
            Err(e) => {
                tracing::warn!("media store unavailable; workers get no media: {e}");
                None
            }
        };
        Self {
            spawner: Arc::new(ProcessSpawner),
            secrets: Arc::new(FileSecrets::new(home)),
            ids: Arc::new(UuidIds),
            media,
            load: Arc::new(portos_config::load_snapshot),
        }
    }

    /// What a worker is offered.
    #[must_use]
    pub fn host_services(&self) -> HostServices {
        HostServices {
            secrets: self.secrets.clone(),
            media: self.media.clone().map(|m| Arc::new(StoreHost(m)) as Arc<dyn MediaHost>),
            events: None,
        }
    }
}

/// [`portos_media::MediaStore`] as the plugin host's [`MediaHost`].
struct StoreHost(Arc<portos_media::MediaStore>);

impl MediaHost for StoreHost {
    fn create(&self, instance_id: &str, mime_type: &str, byte_length: u64) -> Result<portos_domain::protocol::MediaCreateResult, RpcError> {
        self.0.create(instance_id, mime_type, byte_length)
    }

    fn commit(&self, instance_id: &str, media_id: &str, sha256: &str) -> Result<portos_domain::protocol::MediaObject, RpcError> {
        self.0.commit(instance_id, media_id, sha256)
    }
}
