//! Character packs: a 2D (or, later, other) character for the droid, as a
//! folder with a manifest, `character.json` (format 1). See
//! `docs/reference/character-pack.md`.
//!
//! A pack names its renderer (`kind`): `"script"`, a script the page loads
//! and drives through the character interface (interface 1), is the only
//! kind so far; `"layered"` and `"live2d"` are reserved. It lists every file
//! it uses (`assets`, with size and SHA-256), the art's size and the part to
//! show in the window (`frame`), and which of its animations plays for each
//! of the droid's states and gestures (`states`, `gestures`).
//!
//! A `"script"` pack runs code in the droid's window, so the droid loads one
//! only from where Port OS put it: the agents installed with Port OS, or the
//! droid's data folder, where `portos agent avatar --trust` copies one.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read;
use std::path::{Path, PathBuf};

use portos_jsonrpc::{RpcError, error_codes};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use crate::settings::typed;

/// The manifest's file name.
pub const MANIFEST: &str = "character.json";
/// The manifest format this droid reads.
pub const FORMAT: u64 = 1;
/// The page's character interface for `"script"` packs.
pub const INTERFACE: u64 = 1;
/// The largest pack (all its assets): as a VRM model.
pub const MAX_BYTES: u64 = crate::vrm::MAX_BYTES;
/// The most assets a pack may list.
pub const MAX_ASSETS: usize = 64;
/// The largest manifest.
const MAX_MANIFEST: u64 = 64 * 1024;
/// The droid's states a pack maps (`waking` is the way out of `asleep`).
/// `idle` is required.
pub const STATES: &[&str] = &["idle", "asleep", "listening", "thinking", "speaking", "error", "setup", "waking"];
/// The renderers a manifest may name; only `script` is supported so far.
pub const KINDS: &[&str] = &["script", "layered", "live2d"];
/// The pack folder `portos agent avatar` copies a pack to, in the droid's data.
pub const DATA_DIR: &str = "character";

/// A checked pack: its folder and manifest.
#[derive(Debug, Clone, PartialEq)]
pub struct Pack {
    pub dir: PathBuf,
    pub manifest: Manifest,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Manifest {
    pub format: u64,
    pub name: String,
    pub kind: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub entry: Option<String>,
    pub assets: Vec<Asset>,
    pub frame: Frame,
    pub states: BTreeMap<String, String>,
    #[serde(default)]
    pub gestures: BTreeMap<String, String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub voice: Option<String>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub lines: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Asset {
    pub path: String,
    pub bytes: u64,
    pub sha256: String,
}

#[derive(Debug, Clone, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Frame {
    pub width: u32,
    pub height: u32,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub crop: Option<Rect>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub framing: Option<Framing>,
}

/// How the window frames the character as its height changes (the window's
/// width sets the character's scale; its height how much of the body shows).
/// Lines across the art, as fractions of `frame.height` from its top.
#[derive(Debug, Clone, Copy, PartialEq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Framing {
    /// The lowest line every framing shows: the chin, so the face and its
    /// expressions are always in view.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub chin: Option<f64>,
    /// Where the figure ends: the tallest window shows down to here.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub bottom: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
pub struct Rect {
    pub x: u32,
    pub y: u32,
    pub width: u32,
    pub height: u32,
}

impl Pack {
    /// Every file of the pack, the manifest first, as paths inside it.
    #[must_use]
    pub fn files(&self) -> Vec<String> {
        std::iter::once(MANIFEST.to_owned()).chain(self.manifest.assets.iter().map(|a| a.path.clone())).collect()
    }

    /// Whether `path` (a path inside the pack, as the page asks for it) is
    /// one of its files.
    #[must_use]
    pub fn has(&self, path: &str) -> bool {
        path == MANIFEST || self.manifest.assets.iter().any(|a| a.path == path)
    }

    /// All its assets' bytes.
    #[must_use]
    pub fn bytes(&self) -> u64 {
        self.manifest.assets.iter().map(|a| a.bytes).sum()
    }
}

fn invalid(message: impl Into<String>) -> RpcError {
    typed(error_codes::INVALID_CONFIG, "CHARACTER_INVALID", message)
}

fn unsupported(message: impl Into<String>) -> RpcError {
    typed(error_codes::UNSUPPORTED, "CHARACTER_UNSUPPORTED", message)
}

/// The pack folder for `path`: the folder itself, or the folder of a
/// `character.json` given directly.
#[must_use]
pub fn pack_dir(path: &Path) -> PathBuf {
    if path.file_name().is_some_and(|n| n == MANIFEST) && !path.is_dir() {
        path.parent().map_or_else(|| PathBuf::from("."), Path::to_owned)
    } else {
        path.to_owned()
    }
}

/// Whether `path` is a pack's file name: `/`-separated parts of letters,
/// digits, `-`, `_` and `.`, none empty or starting with a dot, at most 128
/// characters, and not the manifest.
#[must_use]
pub fn plain_path(path: &str) -> bool {
    !path.is_empty()
        && path.len() <= 128
        && path != MANIFEST
        && path.split('/').all(|part| {
            !part.is_empty() && !part.starts_with('.') && part.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        })
}

fn animation_name(name: &str) -> bool {
    (1..=64).contains(&name.len()) && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | ' '))
}

/// Reads and checks the pack at `path` (its folder, or its manifest): the
/// manifest, and that every asset is there with the size and SHA-256 it
/// names.
///
/// # Errors
/// `CHARACTER_NOT_FOUND` (no manifest), `CHARACTER_INVALID` (a manifest or
/// an asset that breaks the rules), `CHARACTER_TOO_LARGE` (over 48 MiB), or
/// `CHARACTER_UNSUPPORTED` (a newer format, or a renderer this droid does
/// not have).
pub fn check(path: &Path) -> Result<Pack, RpcError> {
    let dir = pack_dir(path);
    let file = dir.join(MANIFEST);
    let text = read_manifest(&file)?;
    let value: Value = serde_json::from_str(&text).map_err(|e| invalid(format!("{}: not JSON: {e}", file.display())))?;
    let manifest = parse(&value).map_err(|e| prefixed(e, &file))?;
    check_assets(&dir, &manifest)?;
    Ok(Pack { dir, manifest })
}

fn prefixed(mut e: RpcError, file: &Path) -> RpcError {
    e.message = format!("{}: {}", file.display(), e.message);
    e
}

fn read_manifest(file: &Path) -> Result<String, RpcError> {
    let not_found =
        |e: std::io::Error| typed(error_codes::INVALID_CONFIG, "CHARACTER_NOT_FOUND", format!("cannot read {}: {e}", file.display()));
    let f = std::fs::File::open(file).map_err(not_found)?;
    let mut text = String::new();
    f.take(MAX_MANIFEST + 1).read_to_string(&mut text).map_err(|e| invalid(format!("cannot read {}: {e}", file.display())))?;
    if text.len() as u64 > MAX_MANIFEST {
        return Err(invalid(format!("{} is larger than {MAX_MANIFEST} bytes", file.display())));
    }
    Ok(text)
}

/// Checks a manifest's contents (not its assets).
///
/// # Errors
/// As [`check`], without `CHARACTER_NOT_FOUND`.
pub fn parse(value: &Value) -> Result<Manifest, RpcError> {
    // The format and the kind first: a newer manifest, or one for another
    // renderer, may have fields this droid does not know.
    match value.get("format").map(Value::as_u64) {
        Some(Some(FORMAT)) => {}
        Some(Some(n)) if n > FORMAT => return Err(unsupported(format!("character pack format {n} is newer than this droid's ({FORMAT})"))),
        _ => return Err(invalid(format!("`format` must be {FORMAT}"))),
    }
    let kind = value.get("kind").and_then(Value::as_str).ok_or_else(|| invalid("`kind` must be a string"))?;
    match kind {
        "script" => {}
        "layered" | "live2d" => return Err(unsupported(format!("`kind` {kind:?} is reserved; this droid draws only \"script\" packs"))),
        other => return Err(unsupported(format!("`kind` {other:?} is not a renderer this droid has (\"script\")"))),
    }
    let m: Manifest = serde_json::from_value(value.clone()).map_err(|e| invalid(e.to_string()))?;
    if m.name.trim().is_empty() || m.name.chars().count() > 64 || m.name.chars().any(char::is_control) {
        return Err(invalid("`name` must be 1 to 64 characters"));
    }
    if m.assets.is_empty() || m.assets.len() > MAX_ASSETS {
        return Err(invalid(format!("`assets` must list 1 to {MAX_ASSETS} files")));
    }
    let mut seen = BTreeSet::new();
    for a in &m.assets {
        if !plain_path(&a.path) {
            return Err(invalid(format!("asset {:?} is not a plain relative path", a.path)));
        }
        if !seen.insert(a.path.to_ascii_lowercase()) {
            return Err(invalid(format!("asset {:?} is listed twice", a.path)));
        }
        if a.sha256.len() != 64 || !a.sha256.bytes().all(|b| b.is_ascii_digit() || (b'a'..=b'f').contains(&b)) {
            return Err(invalid(format!("asset {:?}: `sha256` must be 64 lowercase hex digits", a.path)));
        }
    }
    let total: u64 = m.assets.iter().map(|a| a.bytes).fold(0, u64::saturating_add);
    if total > MAX_BYTES {
        return Err(typed(
            error_codes::INVALID_CONFIG,
            "CHARACTER_TOO_LARGE",
            format!("the pack's assets are {total} bytes; a pack may be at most {MAX_BYTES}"),
        ));
    }
    let entry = m.entry.as_deref().ok_or_else(|| invalid("a \"script\" pack needs `entry`"))?;
    if Path::new(entry).extension().is_none_or(|e| e != "js") || !m.assets.iter().any(|a| a.path == entry) {
        return Err(invalid(format!("`entry` {entry:?} must be a .js file listed in `assets`")));
    }
    let f = &m.frame;
    if !(1..=8192).contains(&f.width) || !(1..=8192).contains(&f.height) {
        return Err(invalid("`frame` width and height must be 1 to 8192"));
    }
    if let Some(c) = f.crop {
        let inside = c.width > 0 && c.height > 0 && c.x.saturating_add(c.width) <= f.width && c.y.saturating_add(c.height) <= f.height;
        if !inside {
            return Err(invalid("`frame.crop` must be a non-empty rectangle inside the art"));
        }
    }
    if let Some(framing) = f.framing {
        check_framing(f, framing)?;
    }
    if !m.states.contains_key("idle") {
        return Err(invalid("`states` must map at least `idle`"));
    }
    for (state, animation) in &m.states {
        if !STATES.contains(&state.as_str()) {
            return Err(invalid(format!("`states` has {state:?}, which is not a droid state ({})", STATES.join(", "))));
        }
        if !animation_name(animation) {
            return Err(invalid(format!("`states.{state}` must be an animation name (1 to 64 letters, digits, `-`, `_`, spaces)")));
        }
    }
    for (gesture, animation) in &m.gestures {
        if !crate::gestures::valid_name(gesture) {
            return Err(invalid(format!("`gestures` has {gesture:?}, which is not a gesture name")));
        }
        if !animation_name(animation) {
            return Err(invalid(format!("`gestures.{gesture}` must be an animation name (1 to 64 letters, digits, `-`, `_`, spaces)")));
        }
    }
    if let Some(v) = &m.voice
        && (v.is_empty() || v.len() > 32 || !v.bytes().all(|b| b.is_ascii_lowercase()))
    {
        return Err(invalid("`voice` must be 1 to 32 lowercase letters"));
    }
    if m.lines.len() > 3 || m.lines.iter().any(|l| l.trim().is_empty() || l.chars().count() > 200) {
        return Err(invalid("`lines` must be up to 3 lines of 1 to 200 characters"));
    }
    Ok(m)
}

/// `frame.framing`: fractions of the art's height, below the crop's top
/// (where the window's top stays), the chin above the bottom.
fn check_framing(f: &Frame, framing: Framing) -> Result<(), RpcError> {
    let top = f.crop.map_or(0.0, |c| f64::from(c.y) / f64::from(f.height));
    let line = |name: &str, v: Option<f64>| match v {
        Some(v) if !(v.is_finite() && v > top && v <= 1.0) => {
            Err(invalid(format!("`frame.framing.{name}` must be a fraction of the art's height below the crop's top, at most 1")))
        }
        _ => Ok(()),
    };
    line("chin", framing.chin)?;
    line("bottom", framing.bottom)?;
    if let (Some(chin), Some(bottom)) = (framing.chin, framing.bottom)
        && chin > bottom
    {
        return Err(invalid("`frame.framing.chin` must not be below `frame.framing.bottom`"));
    }
    Ok(())
}

fn check_assets(dir: &Path, m: &Manifest) -> Result<(), RpcError> {
    for a in &m.assets {
        let path = dir.join(&a.path);
        // Not a link: the pack is copied and served as plain files.
        let meta = std::fs::symlink_metadata(&path).map_err(|e| invalid(format!("asset {}: {e}", path.display())))?;
        if !meta.is_file() {
            return Err(invalid(format!("asset {} is not a file", path.display())));
        }
        if meta.len() != a.bytes {
            return Err(invalid(format!("asset {} is {} bytes, not the {} the manifest names", path.display(), meta.len(), a.bytes)));
        }
        if sha256_file(&path).map_err(|e| invalid(format!("cannot read {}: {e}", path.display())))? != a.sha256 {
            return Err(invalid(format!("asset {} is not the file the manifest names (its SHA-256 differs)", path.display())));
        }
    }
    Ok(())
}

/// The lowercase hex SHA-256 of a file.
///
/// # Errors
/// The file cannot be read.
pub fn sha256_file(path: &Path) -> std::io::Result<String> {
    let mut file = std::fs::File::open(path)?;
    let mut hash = Sha256::new();
    let mut buf = vec![0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hash.update(&buf[..n]);
    }
    Ok(hash.finalize().iter().fold(String::with_capacity(64), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    }))
}

/// The refusal of a `"script"` pack installed without `--trust`:
/// `DENIED`, `CHARACTER_UNTRUSTED`.
#[must_use]
pub fn untrusted(pack: &Pack) -> RpcError {
    typed(
        error_codes::DENIED,
        "CHARACTER_UNTRUSTED",
        format!(
            "{:?} is a \"script\" character pack: its code runs in the droid's window. If you trust where it came from, install it with `portos agent avatar --trust`",
            pack.manifest.name
        ),
    )
}

/// Copies `pack` (its manifest and assets) to `dest`, replacing what was
/// there: the copy is made beside it first, so a failure leaves the old one.
///
/// # Errors
/// A file cannot be copied, or `dest` cannot be replaced.
pub fn install(pack: &Pack, dest: &Path) -> std::io::Result<()> {
    let name = dest.file_name().map_or_else(|| DATA_DIR.to_owned(), |n| n.to_string_lossy().into_owned());
    let parent = dest.parent().map_or_else(|| PathBuf::from("."), Path::to_owned);
    let staging = parent.join(format!(".{name}.new"));
    let old = parent.join(format!(".{name}.old"));
    let _ = std::fs::remove_dir_all(&staging);
    std::fs::create_dir_all(&staging)?;
    for file in pack.files() {
        let to = staging.join(&file);
        if let Some(p) = to.parent() {
            std::fs::create_dir_all(p)?;
        }
        std::fs::copy(pack.dir.join(&file), to)?;
    }
    let _ = std::fs::remove_dir_all(&old);
    if dest.exists() {
        std::fs::rename(dest, &old)?;
    }
    if let Err(e) = std::fs::rename(&staging, dest) {
        let _ = std::fs::rename(&old, dest);
        return Err(e);
    }
    let _ = std::fs::remove_dir_all(&old);
    Ok(())
}

/// Whether the droid may load the pack at `dir`: one installed with Port
/// OS (under `bundled`, the agents folder beside `portos`) or the one in its
/// data folder (`<data>/character`, which `portos agent avatar` writes).
#[must_use]
pub fn trusted_location(dir: &Path, bundled: Option<&Path>, data: &Path) -> bool {
    let Ok(dir) = dir.canonicalize() else { return false };
    let inside = |root: &Path| root.canonicalize().is_ok_and(|root| dir.starts_with(root));
    bundled.is_some_and(inside) || inside(&data.join(DATA_DIR))
}

/// The pack the droid loads for its `character` setting: none when unset;
/// otherwise checked, and only from a trusted location
/// ([`trusted_location`]). `Err` says why it is not loaded.
///
/// # Errors
/// The reason, for the droid's status.
pub fn resolve(configured: Option<&Path>, bundled: Option<&Path>, data: &Path) -> Result<Option<Pack>, String> {
    let Some(path) = configured else { return Ok(None) };
    let dir = pack_dir(path);
    if !trusted_location(&dir, bundled, data) {
        return Err(format!(
            "character pack {} not loaded: the droid loads a pack only from the agents installed with Port OS \
             or the one `portos agent avatar --trust` installed",
            dir.display()
        ));
    }
    check(&dir).map(Some).map_err(|e| format!("character pack not loaded: {}", e.message))
}

/// A manifest for the files in `dir` (tests and tools): each of `assets`
/// with its size and SHA-256. Tests only.
#[doc(hidden)]
#[must_use]
pub fn manifest_for(dir: &Path, name: &str, entry: &str, assets: &[&str], states: &[(&str, &str)], gestures: &[(&str, &str)]) -> Value {
    let assets: Vec<Value> = assets
        .iter()
        .map(|p| {
            let path = dir.join(p);
            let bytes = std::fs::metadata(&path).map_or(0, |m| m.len());
            let sha256 = sha256_file(&path).unwrap_or_default();
            serde_json::json!({"path": p, "bytes": bytes, "sha256": sha256})
        })
        .collect();
    let states: serde_json::Map<String, Value> = states.iter().map(|(k, v)| ((*k).to_owned(), Value::from(*v))).collect();
    let gestures: serde_json::Map<String, Value> = gestures.iter().map(|(k, v)| ((*k).to_owned(), Value::from(*v))).collect();
    serde_json::json!({
        "format": FORMAT, "name": name, "kind": "script", "entry": entry, "assets": assets,
        "frame": {"width": 100, "height": 100}, "states": states, "gestures": gestures,
    })
}

#[cfg(test)]
mod tests;
