use std::collections::BTreeMap;
use std::fmt;
use std::path::{Component, Path, PathBuf};

use portos_domain::validate_name;
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

use crate::home::Home;
use crate::model::{InstanceFile, MANIFEST_VERSION, PluginManifest, PortosConfig, RuntimeKind, SCHEMA_VERSION};
use crate::schema::validate_against_schema;
use crate::signing::{self, SignatureStatus};

/// One validation problem, tied to the file that caused it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ConfigIssue {
    pub file: PathBuf,
    pub message: String,
}

impl fmt::Display for ConfigIssue {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}: {}", self.file.display(), self.message)
    }
}

/// All problems found in one snapshot; reported together.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ConfigIssues(pub Vec<ConfigIssue>);

impl fmt::Display for ConfigIssues {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for (i, issue) in self.0.iter().enumerate() {
            if i > 0 {
                writeln!(f)?;
            }
            write!(f, "{issue}")?;
        }
        Ok(())
    }
}

impl std::error::Error for ConfigIssues {}

impl ConfigIssues {
    fn push(&mut self, file: &Path, message: impl Into<String>) {
        self.0.push(ConfigIssue { file: file.to_path_buf(), message: message.into() });
    }
}

/// A verified, installed plugin release.
#[derive(Debug, Clone, PartialEq)]
pub struct InstalledPlugin {
    pub dir: PathBuf,
    pub manifest: PluginManifest,
    /// Absolute path of the native worker, verified to be inside `dir`.
    pub executable: PathBuf,
    /// Result of checking `plugin.sig` against the trusted keys.
    pub signature: SignatureStatus,
}

impl InstalledPlugin {
    /// Signed by a key this installation trusts.
    #[must_use]
    pub fn trusted(&self) -> bool {
        matches!(self.signature, SignatureStatus::Trusted { .. })
    }
}

/// Which plugins may load.
#[derive(Debug, Clone, Default)]
pub struct Trust {
    pub keys: Vec<ed25519_dalek::VerifyingKey>,
    pub allow_unsigned: bool,
}

impl Trust {
    /// From `[plugins]`; invalid keys are returned as messages.
    pub fn from_config(config: &PortosConfig) -> Result<Self, Vec<String>> {
        let mut keys = Vec::new();
        let mut errors = Vec::new();
        for (i, k) in config.plugins.trusted_keys.iter().enumerate() {
            match signing::parse_public_key(k) {
                Ok(key) => keys.push(key),
                Err(e) => errors.push(format!("[plugins] trusted_keys[{i}]: {e}")),
            }
        }
        if errors.is_empty() { Ok(Self { keys, allow_unsigned: config.plugins.allow_unsigned }) } else { Err(errors) }
    }

    /// Best effort for commands that only inspect plugins: the home's
    /// `portos.toml` if it parses, otherwise no trusted keys.
    #[must_use]
    pub fn of_home(home: &Home) -> Self {
        std::fs::read_to_string(home.config_file())
            .ok()
            .and_then(|t| toml::from_str::<PortosConfig>(&t).ok())
            .and_then(|c| Self::from_config(&c).ok())
            .unwrap_or_default()
    }
}

/// One configured instance, fully validated.
#[derive(Debug, Clone, PartialEq)]
pub struct DesiredInstance {
    pub file: PathBuf,
    pub spec: InstanceFile,
    pub plugin: InstalledPlugin,
    /// `[config]` as JSON, validated against the plugin's config schema.
    pub config: Value,
    /// `sha256:<hex>` over the canonical desired state of this instance.
    pub revision: String,
}

impl DesiredInstance {
    #[must_use]
    pub fn id(&self) -> &str {
        &self.spec.instance.id
    }
}

/// A coherent, validated configuration snapshot.
#[derive(Debug, Clone, PartialEq)]
pub struct DesiredState {
    pub config: PortosConfig,
    pub instances: BTreeMap<String, DesiredInstance>,
}

/// Loads `portos.toml` and every `instances.d/*.toml`, validating them
/// against installed plugin manifests and config schemas.
///
/// Pure with respect to the outside world: reads files only, no network, no
/// worker side effects. Every problem is reported, not just the first.
pub fn load_snapshot(home: &Home) -> Result<DesiredState, ConfigIssues> {
    let mut issues = ConfigIssues::default();
    let config_file = home.config_file();
    let config = match std::fs::read_to_string(&config_file) {
        Ok(text) => match toml::from_str::<PortosConfig>(&text) {
            Ok(c) if c.schema_version == SCHEMA_VERSION => Some(c),
            Ok(c) => {
                issues.push(&config_file, format!("unsupported schema_version {}; expected {SCHEMA_VERSION}", c.schema_version));
                None
            }
            Err(e) => {
                issues.push(&config_file, e.message().to_owned());
                None
            }
        },
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => {
            issues.push(&config_file, "missing; run `portos init`");
            None
        }
        Err(e) => {
            issues.push(&config_file, e.to_string());
            None
        }
    };
    let trust = match config.as_ref().map(Trust::from_config) {
        Some(Ok(t)) => t,
        Some(Err(errors)) => {
            for e in errors {
                issues.push(&config_file, e);
            }
            Trust::default()
        }
        None => Trust::default(),
    };

    let mut instances = BTreeMap::new();
    let mut seen: BTreeMap<String, PathBuf> = BTreeMap::new();
    for file in instance_files(&home.instances_dir(), &mut issues) {
        let Some(inst) = load_instance(home, &file, &trust, &mut issues) else { continue };
        let id = inst.id().to_owned();
        if let Some(first) = seen.get(&id) {
            issues.push(&file, format!("duplicate instance id {id:?} (also in {})", first.display()));
            continue;
        }
        seen.insert(id.clone(), file);
        instances.insert(id, inst);
    }

    match config {
        Some(config) if issues.0.is_empty() => Ok(DesiredState { config, instances }),
        _ => Err(issues),
    }
}

fn instance_files(dir: &Path, issues: &mut ConfigIssues) -> Vec<PathBuf> {
    let entries = match std::fs::read_dir(dir) {
        Ok(e) => e,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Vec::new(),
        Err(e) => {
            issues.push(dir, e.to_string());
            return Vec::new();
        }
    };
    let mut files: Vec<PathBuf> = entries
        .filter_map(Result::ok)
        .map(|e| e.path())
        .filter(|p| p.extension().is_some_and(|e| e == "toml") && !p.file_name().is_some_and(|n| n.to_string_lossy().starts_with('.')))
        .collect();
    files.sort();
    files
}

fn load_instance(home: &Home, file: &Path, trust: &Trust, issues: &mut ConfigIssues) -> Option<DesiredInstance> {
    let text = match std::fs::read_to_string(file) {
        Ok(t) => t,
        Err(e) => {
            issues.push(file, e.to_string());
            return None;
        }
    };
    let spec: InstanceFile = match toml::from_str(&text) {
        Ok(s) => s,
        Err(e) => {
            issues.push(file, e.message().to_owned());
            return None;
        }
    };
    let mut ok = true;
    if spec.schema_version != SCHEMA_VERSION {
        issues.push(file, format!("unsupported schema_version {}; expected {SCHEMA_VERSION}", spec.schema_version));
        ok = false;
    }
    for (what, value) in [("instance id", &spec.instance.id), ("plugin id", &spec.instance.plugin)] {
        if let Err(e) = validate_name(what, value) {
            issues.push(file, e.to_string());
            ok = false;
        }
    }
    if spec.instance.version.is_empty() || !is_safe_component(&spec.instance.version) {
        issues.push(file, format!("invalid plugin version {:?}", spec.instance.version));
        ok = false;
    }
    if !ok {
        return None;
    }
    let plugin_dir = home.plugin_dir(&spec.instance.plugin, &spec.instance.version);
    let plugin = match read_plugin(&plugin_dir, &trust.keys) {
        Ok(p) => p,
        Err(e) => {
            issues.push(file, format!("plugin {}@{}: {e}", spec.instance.plugin, spec.instance.version));
            return None;
        }
    };
    if plugin.manifest.plugin.id != spec.instance.plugin || plugin.manifest.plugin.version != spec.instance.version {
        issues.push(
            file,
            format!(
                "plugin directory {} holds {}@{}, not {}@{}",
                plugin_dir.display(),
                plugin.manifest.plugin.id,
                plugin.manifest.plugin.version,
                spec.instance.plugin,
                spec.instance.version
            ),
        );
        return None;
    }
    if !plugin.trusted() && !trust.allow_unsigned {
        let why = match &plugin.signature {
            SignatureStatus::UntrustedKey { key } => format!("is signed by {key}, which is not in `[plugins] trusted_keys`"),
            _ => "is unsigned".to_owned(),
        };
        issues.push(
            file,
            format!(
                "plugin {} {why}. Add its key to `[plugins] trusted_keys`, or set `[plugins] allow_unsigned = true` to load development plugins",
                plugin.manifest.plugin.id
            ),
        );
        return None;
    }
    let config = match serde_json::to_value(&spec.config) {
        Ok(v) => v,
        Err(e) => {
            issues.push(file, format!("[config] cannot be represented as JSON: {e}"));
            return None;
        }
    };
    if let Some(schema_rel) = &plugin.manifest.instance.config_schema {
        match read_schema(&plugin.dir, schema_rel) {
            Ok(schema) => {
                let errors = validate_against_schema(&schema, &config);
                if !errors.is_empty() {
                    for e in errors {
                        issues.push(file, format!("[config] {e}"));
                    }
                    return None;
                }
            }
            Err(e) => {
                issues.push(file, format!("plugin config schema: {e}"));
                return None;
            }
        }
    }
    let revision = revision(&spec, &plugin.manifest, &config);
    Some(DesiredInstance { file: file.to_path_buf(), spec, plugin, config, revision })
}

fn read_schema(dir: &Path, rel: &str) -> Result<Value, String> {
    let path = contained_path(dir, rel)?;
    let text = std::fs::read_to_string(&path).map_err(|e| format!("{}: {e}", path.display()))?;
    serde_json::from_str(&text).map_err(|e| format!("{}: {e}", path.display()))
}

/// Reads and verifies one plugin release directory: manifest, executable,
/// `[artifacts]` digests and `plugin.sig`. A signature that does not match
/// the files is an error whatever the trust settings.
pub fn read_plugin(dir: &Path, trusted_keys: &[ed25519_dalek::VerifyingKey]) -> Result<InstalledPlugin, String> {
    let manifest_path = dir.join("plugin.toml");
    let text = std::fs::read_to_string(&manifest_path).map_err(|e| match e.kind() {
        std::io::ErrorKind::NotFound => format!("not installed (no {})", manifest_path.display()),
        _ => format!("{}: {e}", manifest_path.display()),
    })?;
    let manifest: PluginManifest = toml::from_str(&text).map_err(|e| format!("plugin.toml: {}", e.message()))?;
    if manifest.manifest_version != MANIFEST_VERSION {
        return Err(format!("unsupported manifest_version {}", manifest.manifest_version));
    }
    validate_name("plugin id", &manifest.plugin.id).map_err(|e| e.to_string())?;
    let p = &manifest.protocol;
    if !(p.minimum..=p.maximum).contains(&portos_domain::protocol::PROTOCOL_VERSION) {
        return Err(format!(
            "plugin protocol {}..={} does not include host protocol {}",
            p.minimum,
            p.maximum,
            portos_domain::protocol::PROTOCOL_VERSION
        ));
    }
    if p.transport != "stdio-jsonrpc" {
        return Err(format!("unsupported transport {:?}", p.transport));
    }
    let executable = match manifest.runtime.kind {
        RuntimeKind::Native => {
            let rel = manifest.runtime.executable.as_deref().ok_or("native runtime needs `executable`")?;
            let rel = format!("{rel}{}", std::env::consts::EXE_SUFFIX);
            let path = contained_path(dir, &rel)?;
            if !path.is_file() {
                return Err(format!("executable {} not found", path.display()));
            }
            path
        }
        RuntimeKind::Python => {
            return Err("Python plugins need the managed Python runtime, which arrives in M6".to_owned());
        }
    };
    for (rel, expected) in &manifest.artifacts {
        let path = contained_path(dir, rel)?;
        let bytes = std::fs::read(&path).map_err(|e| format!("artifact {rel}: {e}"))?;
        let actual = format!("sha256:{}", hex(&Sha256::digest(&bytes)));
        if &actual != expected {
            return Err(format!("artifact {rel} digest mismatch: manifest {expected}, file {actual}"));
        }
    }
    let signature = signing::verify(dir, trusted_keys)?;
    Ok(InstalledPlugin { dir: dir.to_path_buf(), manifest, executable, signature })
}

/// Joins a manifest-relative path, rejecting absolute paths, `..`, and
/// symlinks that escape the plugin directory.
fn contained_path(dir: &Path, rel: &str) -> Result<PathBuf, String> {
    let rel_path = Path::new(rel);
    if rel.is_empty() || !rel_path.components().all(|c| matches!(c, Component::Normal(_))) {
        return Err(format!("path {rel:?} must be relative and stay inside the plugin directory"));
    }
    let joined = dir.join(rel_path);
    if joined.exists() {
        let root = dir.canonicalize().map_err(|e| format!("{}: {e}", dir.display()))?;
        let real = joined.canonicalize().map_err(|e| format!("{}: {e}", joined.display()))?;
        if !real.starts_with(&root) {
            return Err(format!("path {rel:?} resolves outside the plugin directory"));
        }
    }
    Ok(joined)
}

fn is_safe_component(s: &str) -> bool {
    s != "." && s != ".." && !s.contains(['/', '\\', ':']) && s.chars().all(|c| !c.is_control())
}

fn revision(spec: &InstanceFile, manifest: &PluginManifest, config: &Value) -> String {
    // serde_json maps are ordered (BTreeMap), so this encoding is canonical.
    let canonical = json!({
        "instance": spec.instance,
        "lifecycle": spec.lifecycle,
        "cloud": spec.cloud,
        "config": config,
        "manifest": manifest,
    });
    format!("sha256:{}", hex(&Sha256::digest(canonical.to_string().as_bytes())))
}

pub(crate) fn hex(bytes: &[u8]) -> String {
    use std::fmt::Write;
    bytes.iter().fold(String::with_capacity(bytes.len() * 2), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Hex-encoded SHA-256 of a file, as used in manifest `[artifacts]`.
pub fn artifact_digest(path: &Path) -> std::io::Result<String> {
    Ok(format!("sha256:{}", hex(&Sha256::digest(std::fs::read(path)?))))
}

#[cfg(test)]
mod tests;
