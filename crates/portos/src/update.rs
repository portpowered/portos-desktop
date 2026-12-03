//! `portos update --from <dir>` (release plan §3, test plan I19 and R09):
//! updates an archive install from a release directory.
//!
//! The directory holds `release.json`, its detached Ed25519 signature
//! `release.json.sig` (base64), and the archives it names. Nothing is
//! trusted before the signature verifies against a key built into this
//! binary. Then the metadata must not have expired, must name a newer
//! version (no silent downgrade or replay of an old release), and the
//! archive for this platform must match its signed SHA-256. Only then is
//! the archive unpacked next to the running binary and swapped in; the
//! previous binary stays beside it as `<name>.old`, the rollback path.
//!
//! Release builds carry their trusted keys from `PORTOS_RELEASE_PUBLIC_KEYS`
//! at compile time. A development build has none and trusts only a key in
//! the `PORTOS_UPDATE_TEST_PUBLIC_KEY` environment variable: the isolated
//! test trust of the `dev` channel, which never reaches customers.
//!
//! ```json
//! {"product": "portos", "version": "0.2.0", "expires": 1767225600,
//!  "archives": {"windows-x64": {"name": "portos-0.2.0-windows-x64.zip", "sha256": "…"}}}
//! ```

use std::cmp::Ordering;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use base64::Engine as _;
use ed25519_dalek::{Signature, Verifier as _, VerifyingKey};
use portos_jsonrpc::{RpcError, error_codes};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

/// Keys built into release binaries (base64, comma-separated).
const RELEASE_KEYS: Option<&str> = option_env!("PORTOS_RELEASE_PUBLIC_KEYS");
/// The development build's test trust (see the module docs).
pub const TEST_KEY_VAR: &str = "PORTOS_UPDATE_TEST_PUBLIC_KEY";
pub const METADATA: &str = "release.json";
pub const SIGNATURE: &str = "release.json.sig";

fn fail(code: i64, reason: &str, message: impl Into<String>) -> RpcError {
    RpcError::new(code, message).with_data("reason", json!(reason))
}

fn denied(reason: &str, message: impl Into<String>) -> RpcError {
    fail(error_codes::DENIED, reason, message)
}

/// The trusted keys, and whether they are the development test trust.
pub fn trusted_keys() -> Result<(Vec<VerifyingKey>, bool), RpcError> {
    let built_in = RELEASE_KEYS.filter(|k| !k.trim().is_empty());
    let (list, test) = match (built_in, std::env::var(TEST_KEY_VAR).ok().filter(|k| !k.trim().is_empty())) {
        (Some(keys), _) => (keys.to_owned(), false),
        (None, Some(keys)) => (keys, true),
        (None, None) => {
            return Err(fail(
                error_codes::UNSUPPORTED,
                "UPDATE_NO_TRUSTED_KEY",
                format!(
                    "this development build has no release key and cannot verify updates; install a release build (for testing, set {TEST_KEY_VAR})"
                ),
            ));
        }
    };
    let keys = list.split(',').map(|k| parse_key(k.trim())).collect::<Result<Vec<_>, _>>()?;
    Ok((keys, test))
}

fn parse_key(b64: &str) -> Result<VerifyingKey, RpcError> {
    let bad = || fail(error_codes::UNSUPPORTED, "UPDATE_NO_TRUSTED_KEY", "a trusted update key is not a base64 Ed25519 public key");
    let bytes: [u8; 32] = base64::engine::general_purpose::STANDARD.decode(b64).ok().and_then(|b| b.try_into().ok()).ok_or_else(bad)?;
    VerifyingKey::from_bytes(&bytes).map_err(|_| bad())
}

/// This platform's archive name part, as `scripts/package.py` writes it.
#[must_use]
pub fn platform() -> String {
    let os = std::env::consts::OS;
    let arch = match std::env::consts::ARCH {
        "x86_64" if os == "linux" => "amd64",
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}-{arch}")
}

/// A semantic version: `MAJOR.MINOR.PATCH[-PRE]`, build metadata ignored.
#[derive(Debug, PartialEq, Eq)]
struct Version {
    core: [u64; 3],
    pre: Vec<String>,
}

impl Version {
    fn parse(s: &str) -> Option<Self> {
        let s = s.split('+').next()?;
        let (core, pre) = s.split_once('-').map_or((s, None), |(c, p)| (c, Some(p)));
        let mut parts = core.split('.').map(|p| if p.is_empty() || !p.bytes().all(|b| b.is_ascii_digit()) { None } else { p.parse().ok() });
        let core = [parts.next()??, parts.next()??, parts.next()??];
        if parts.next().is_some() {
            return None;
        }
        let pre = pre.map_or_else(Vec::new, |p| p.split('.').map(str::to_owned).collect::<Vec<_>>());
        if pre.iter().any(String::is_empty) {
            return None;
        }
        Some(Self { core, pre })
    }
}

impl Ord for Version {
    fn cmp(&self, other: &Self) -> Ordering {
        self.core.cmp(&other.core).then_with(|| match (self.pre.is_empty(), other.pre.is_empty()) {
            (true, true) => Ordering::Equal,
            // A pre-release comes before its release.
            (true, false) => Ordering::Greater,
            (false, true) => Ordering::Less,
            (false, false) => {
                for (a, b) in self.pre.iter().zip(&other.pre) {
                    let o = match (a.parse::<u64>(), b.parse::<u64>()) {
                        (Ok(x), Ok(y)) => x.cmp(&y),
                        (Ok(_), Err(_)) => Ordering::Less,
                        (Err(_), Ok(_)) => Ordering::Greater,
                        (Err(_), Err(_)) => a.cmp(b),
                    };
                    if o != Ordering::Equal {
                        return o;
                    }
                }
                self.pre.len().cmp(&other.pre.len())
            }
        })
    }
}

impl PartialOrd for Version {
    fn partial_cmp(&self, other: &Self) -> Option<Ordering> {
        Some(self.cmp(other))
    }
}

/// A release that verified.
#[derive(Debug, PartialEq, Eq)]
pub struct Verified {
    pub version: String,
    /// The archive for this platform, checked against its signed hash.
    pub archive: PathBuf,
    /// The archive's top-level directory.
    pub root: String,
    /// The release is the version already running.
    pub current: bool,
}

/// Checks a release directory: signature, product, expiry, version and the
/// archive's hash. Pure apart from reading `dir`.
pub fn verify(dir: &Path, keys: &[VerifyingKey], running: &str, platform: &str, now_secs: u64) -> Result<Verified, RpcError> {
    let read = |name: &str| {
        fs::read(dir.join(name))
            .map_err(|e| fail(error_codes::NOT_FOUND, "UPDATE_NOT_A_RELEASE", format!("{}: {e}", dir.join(name).display())))
    };
    let metadata = read(METADATA)?;
    let signature = read(SIGNATURE)?;
    let signature = base64::engine::general_purpose::STANDARD
        .decode(String::from_utf8_lossy(&signature).trim())
        .ok()
        .and_then(|b| Signature::from_slice(&b).ok())
        .ok_or_else(|| denied("UPDATE_SIGNATURE_INVALID", format!("{SIGNATURE} is not a base64 Ed25519 signature")))?;
    if !keys.iter().any(|k| k.verify(&metadata, &signature).is_ok()) {
        return Err(denied("UPDATE_SIGNATURE_INVALID", format!("{METADATA} is not signed by a trusted release key")));
    }
    // Signed from here on; a malformed field is still refused, never guessed.
    let malformed = |what: &str| denied("UPDATE_SIGNATURE_INVALID", format!("signed {METADATA} has no valid {what}"));
    let m: Value = serde_json::from_slice(&metadata).map_err(|_| malformed("JSON"))?;
    if m["product"] != "portos" {
        return Err(malformed("product (expected \"portos\")"));
    }
    let version = m["version"].as_str().ok_or_else(|| malformed("version"))?;
    let expires = m["expires"].as_u64().ok_or_else(|| malformed("expires"))?;
    if expires <= now_secs {
        return Err(denied("UPDATE_EXPIRED", format!("the release metadata for {version} expired; get a current release")));
    }
    let new = Version::parse(version).ok_or_else(|| malformed("version"))?;
    let old = Version::parse(running).ok_or_else(|| RpcError::internal(format!("cannot parse the running version {running:?}")))?;
    if new < old {
        return Err(denied(
            "UPDATE_DOWNGRADE",
            format!("{version} is older than the running {running}; downgrades use the documented rollback path"),
        ));
    }
    let entry = &m["archives"][platform];
    let name = entry["name"]
        .as_str()
        .ok_or_else(|| fail(error_codes::NOT_FOUND, "UPDATE_NO_ARCHIVE", format!("release {version} has no archive for {platform}")))?;
    let expected = entry["sha256"].as_str().ok_or_else(|| malformed("sha256"))?;
    let root = name.strip_suffix(".zip").or_else(|| name.strip_suffix(".tar.gz")).ok_or_else(|| malformed("archive name"))?;
    if name.contains(['/', '\\']) || root.is_empty() || root.starts_with('.') {
        return Err(malformed("archive name"));
    }
    let archive = dir.join(name);
    let bytes = fs::read(&archive).map_err(|e| fail(error_codes::NOT_FOUND, "UPDATE_NO_ARCHIVE", format!("{}: {e}", archive.display())))?;
    let actual = Sha256::digest(&bytes).iter().fold(String::with_capacity(64), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    });
    if !actual.eq_ignore_ascii_case(expected) {
        return Err(denied("UPDATE_CHECKSUM_MISMATCH", format!("{name} does not match its signed SHA-256")));
    }
    Ok(Verified { version: version.to_owned(), archive, root: root.to_owned(), current: new == old })
}

/// Wall-clock seconds, only to compare with the signed `expires` stamp.
#[must_use]
pub fn now_secs() -> u64 {
    SystemTime::now().duration_since(SystemTime::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Where a binary keeps its predecessor.
#[must_use]
pub fn previous_path(exe: &Path) -> PathBuf {
    let mut name = exe.file_name().unwrap_or_default().to_os_string();
    name.push(".old");
    exe.with_file_name(name)
}

fn tar_program() -> PathBuf {
    // The system's bsdtar reads .zip on Windows; Git's GNU tar does not.
    if cfg!(windows) {
        let root = std::env::var_os("SystemRoot").unwrap_or_else(|| "C:\\Windows".into());
        Path::new(&root).join("System32").join("tar.exe")
    } else {
        PathBuf::from("tar")
    }
}

fn failed(what: &str, e: impl std::fmt::Display) -> RpcError {
    RpcError::internal(format!("update: {what}: {e}"))
}

/// Unpacks the verified archive beside `exe` and swaps the binary in.
/// Returns the path of the previous binary. On any failure the running
/// binary stays where it was.
pub fn install(verified: &Verified, exe: &Path) -> Result<PathBuf, RpcError> {
    let dir = exe.parent().ok_or_else(|| failed("the executable has no directory", exe.display()))?;
    // Beside the binary, so the final rename stays on one file system.
    let staging = dir.join(".portos-update");
    if staging.exists() {
        fs::remove_dir_all(&staging).map_err(|e| failed("cannot clear the previous staging directory", e))?;
    }
    fs::create_dir_all(&staging).map_err(|e| failed("cannot create the staging directory", e))?;
    let result = unpack_and_swap(verified, exe, &staging);
    let _ = fs::remove_dir_all(&staging);
    result
}

fn unpack_and_swap(verified: &Verified, exe: &Path, staging: &Path) -> Result<PathBuf, RpcError> {
    let tar = tar_program();
    let o = std::process::Command::new(&tar)
        .arg("-xf")
        .arg(&verified.archive)
        .arg("-C")
        .arg(staging)
        .output()
        .map_err(|e| failed(&format!("cannot run {}", tar.display()), e))?;
    if !o.status.success() {
        return Err(failed("cannot unpack the archive", String::from_utf8_lossy(&o.stderr).trim()));
    }
    let new = staging.join(&verified.root).join(format!("portos{}", std::env::consts::EXE_SUFFIX));
    let meta = fs::symlink_metadata(&new).map_err(|e| failed("the archive has no portos binary", e))?;
    if !meta.is_file() {
        return Err(failed("the archive's portos is not a regular file", new.display()));
    }
    let previous = previous_path(exe);
    if previous.exists() {
        fs::remove_file(&previous).map_err(|e| failed(&format!("cannot remove {}", previous.display()), e))?;
    }
    if cfg!(windows) {
        // A running .exe can be renamed but not replaced.
        fs::rename(exe, &previous).map_err(|e| failed("cannot move the running binary aside", e))?;
        if let Err(e) = fs::rename(&new, exe) {
            let _ = fs::rename(&previous, exe);
            return Err(failed("cannot put the new binary in place", e));
        }
    } else {
        // Keep a copy, then replace atomically: there is always a binary.
        fs::copy(exe, &previous).map_err(|e| failed("cannot keep the previous binary", e))?;
        fs::rename(&new, exe).map_err(|e| failed("cannot put the new binary in place", e))?;
    }
    Ok(previous)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn versions_order_like_semver() {
        let v = |s| Version::parse(s).unwrap();
        assert!(v("0.2.0") > v("0.1.9"));
        assert!(v("1.0.0") > v("1.0.0-rc.1"));
        assert!(v("1.0.0-rc.2") > v("1.0.0-rc.1"));
        assert!(v("1.0.0-rc.10") > v("1.0.0-rc.9"));
        assert!(v("1.0.0-beta") > v("1.0.0-1"), "alphanumeric after numeric");
        assert!(v("1.0.0-rc.1.1") > v("1.0.0-rc.1"));
        assert_eq!(v("1.2.3+build.5"), v("1.2.3"));
        for bad in ["1.2", "1.2.3.4", "v1.2.3", "1..3", "1.2.3-", "1.2.3-a..b", "x.y.z"] {
            assert!(Version::parse(bad).is_none(), "{bad}");
        }
    }

    #[test]
    fn the_platform_matches_the_archive_names() {
        let p = platform();
        assert!(["windows-x64", "windows-arm64", "macos-arm64", "macos-x64", "linux-amd64", "linux-arm64"].contains(&p.as_str()), "{p}");
    }

    #[test]
    fn the_previous_binary_sits_beside_it() {
        assert_eq!(previous_path(Path::new("/opt/portos/portos")), Path::new("/opt/portos/portos.old"));
        assert_eq!(previous_path(Path::new("C:/p/portos.exe")), Path::new("C:/p/portos.exe.old"));
    }
}
