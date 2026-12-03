//! `portos update --from` on an archive install (test plan I19 and R09):
//! a signed release replaces the binary and keeps the previous one; a bad
//! signature, expired metadata, a downgrade or a tampered archive changes
//! nothing. Runs a copy of the built binary, so the swap is real.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use base64::Engine as _;
use ed25519_dalek::{Signer as _, SigningKey};
use portos_testkit::{TestHome, workspace_bin};
use serde_json::{Value, json};
use sha2::{Digest, Sha256};

const EXE: &str = std::env::consts::EXE_SUFFIX;

fn b64(bytes: &[u8]) -> String {
    base64::engine::general_purpose::STANDARD.encode(bytes)
}

fn platform() -> String {
    let os = std::env::consts::OS;
    let arch = match std::env::consts::ARCH {
        "x86_64" if os == "linux" => "amd64",
        "x86_64" => "x64",
        "aarch64" => "arm64",
        other => other,
    };
    format!("{os}-{arch}")
}

struct Release {
    _dir: tempfile::TempDir,
    path: PathBuf,
    key: SigningKey,
    /// What the release's `portos` is: a different binary, so a swap shows.
    payload: Vec<u8>,
}

impl Release {
    fn new(version: &str) -> Self {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().to_path_buf();
        let root = format!("portos-{version}-{}", platform());
        let tree = path.join("tree").join(&root);
        std::fs::create_dir_all(&tree).unwrap();
        let payload = std::fs::read(workspace_bin("portos-mock-light-worker")).unwrap();
        std::fs::write(tree.join(format!("portos{EXE}")), &payload).unwrap();
        let (name, tar, args): (String, PathBuf, Vec<&str>) = if cfg!(windows) {
            let sys = std::env::var_os("SystemRoot").unwrap();
            (format!("{root}.zip"), Path::new(&sys).join("System32").join("tar.exe"), vec!["-a", "-cf"])
        } else {
            (format!("{root}.tar.gz"), PathBuf::from("tar"), vec!["-czf"])
        };
        let status = Command::new(tar).args(args).arg(path.join(&name)).arg("-C").arg(path.join("tree")).arg(&root).status().unwrap();
        assert!(status.success());
        std::fs::remove_dir_all(path.join("tree")).unwrap();
        let key = SigningKey::from_bytes(&[7; 32]);
        let release = Self { _dir: dir, path, key, payload };
        let sha = hex(&Sha256::digest(std::fs::read(release.path.join(&name)).unwrap()));
        release.sign(&json!({
            "product": "portos",
            "version": version,
            "expires": 4_102_444_800_u64, // 2100
            "archives": {platform(): {"name": name, "sha256": sha}},
        }));
        release
    }

    fn sign(&self, metadata: &Value) {
        let bytes = serde_json::to_vec_pretty(metadata).unwrap();
        std::fs::write(self.path.join("release.json"), &bytes).unwrap();
        std::fs::write(self.path.join("release.json.sig"), b64(&self.key.sign(&bytes).to_bytes())).unwrap();
    }

    fn metadata(&self) -> Value {
        serde_json::from_slice(&std::fs::read(self.path.join("release.json")).unwrap()).unwrap()
    }

    fn public_key(&self) -> String {
        b64(self.key.verifying_key().as_bytes())
    }
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut s, b| {
        use std::fmt::Write as _;
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// A copy of the built `portos`, as an archive install.
struct Install {
    _dir: tempfile::TempDir,
    exe: PathBuf,
    original: Vec<u8>,
    home: TestHome,
}

impl Install {
    fn new() -> Self {
        let dir = tempfile::tempdir().unwrap();
        let exe = dir.path().join(format!("portos{EXE}"));
        std::fs::copy(workspace_bin("portos"), &exe).unwrap();
        let original = std::fs::read(&exe).unwrap();
        Self { _dir: dir, exe, original, home: TestHome::new() }
    }

    fn update(&self, release: &Release, key: Option<&str>, extra: &[&str]) -> Output {
        let mut c = Command::new(&self.exe);
        c.arg("--home").arg(self.home.path()).arg("--json").arg("update").arg("--from").arg(&release.path).args(extra);
        match key {
            Some(k) => c.env("PORTOS_UPDATE_TEST_PUBLIC_KEY", k),
            None => c.env_remove("PORTOS_UPDATE_TEST_PUBLIC_KEY"),
        };
        c.output().unwrap()
    }

    fn unchanged(&self) {
        assert_eq!(std::fs::read(&self.exe).unwrap(), self.original, "the installed binary is untouched");
        assert!(!self.exe.with_file_name(format!("portos{EXE}.old")).exists());
    }
}

fn stderr(o: &Output) -> String {
    String::from_utf8_lossy(&o.stderr).into_owned()
}

#[test]
fn i19_a_signed_release_replaces_the_binary_and_keeps_the_previous_one() {
    let install = Install::new();
    let release = Release::new("99.0.0");
    let key = release.public_key();

    let dry = install.update(&release, Some(&key), &["--dry-run"]);
    assert!(dry.status.success(), "{}", stderr(&dry));
    let report: Value = serde_json::from_slice(&dry.stdout).unwrap();
    assert_eq!(
        (report["to"].as_str(), report["dryRun"].as_bool(), report["testTrust"].as_bool()),
        (Some("99.0.0"), Some(true), Some(true))
    );
    install.unchanged();

    let o = install.update(&release, Some(&key), &[]);
    assert!(o.status.success(), "{}", stderr(&o));
    assert!(stderr(&o).contains("test key"), "a development build says it uses test trust");
    let report: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(report["updated"], true);
    assert_eq!(report["from"], env!("CARGO_PKG_VERSION"));
    assert_eq!(std::fs::read(&install.exe).unwrap(), release.payload, "the new binary is in place");
    let previous = PathBuf::from(report["previous"].as_str().unwrap());
    assert_eq!(std::fs::read(&previous).unwrap(), install.original, "the previous binary is kept for rollback");
    assert!(!install.exe.with_file_name(".portos-update").exists(), "no staging left behind");
}

#[test]
fn r09_an_untrusted_expired_older_or_tampered_release_changes_nothing() {
    let install = Install::new();
    let release = Release::new("99.0.0");
    let key = release.public_key();
    let refused = |o: Output, reason: &str| {
        assert_eq!(o.status.code(), Some(8), "DENIED: {}", stderr(&o));
        assert!(stderr(&o).contains(reason), "{reason}: {}", stderr(&o));
        install.unchanged();
    };

    // No trusted key at all.
    let o = install.update(&release, None, &[]);
    assert_eq!(o.status.code(), Some(1), "{}", stderr(&o));
    assert!(stderr(&o).contains("no release key"), "{}", stderr(&o));
    install.unchanged();

    // Another key.
    let other = b64(SigningKey::from_bytes(&[9; 32]).verifying_key().as_bytes());
    refused(install.update(&release, Some(&other), &[]), "not signed by a trusted release key");

    // Edited after signing.
    let good = std::fs::read(release.path.join("release.json")).unwrap();
    let edited = String::from_utf8(good.clone()).unwrap().replace("99.0.0", "99.0.1");
    std::fs::write(release.path.join("release.json"), edited).unwrap();
    refused(install.update(&release, Some(&key), &[]), "not signed by a trusted release key");
    std::fs::write(release.path.join("release.json"), &good).unwrap();

    // Expired, older, or an archive that does not match its signed hash.
    let mut m = release.metadata();
    m["expires"] = json!(1);
    release.sign(&m);
    refused(install.update(&release, Some(&key), &[]), "expired");

    let mut m = release.metadata();
    m["expires"] = json!(4_102_444_800_u64);
    m["version"] = json!("0.0.1");
    release.sign(&m);
    refused(install.update(&release, Some(&key), &[]), "older than the running");

    let mut m = release.metadata();
    m["version"] = json!("99.0.0");
    m["archives"][platform()]["sha256"] = json!("0".repeat(64));
    release.sign(&m);
    refused(install.update(&release, Some(&key), &[]), "does not match its signed SHA-256");

    // No archive for this platform.
    let mut m = release.metadata();
    m["archives"] = json!({"plan9-mips": m["archives"][platform()].clone()});
    release.sign(&m);
    let o = install.update(&release, Some(&key), &[]);
    assert_eq!(o.status.code(), Some(7), "NOT_FOUND: {}", stderr(&o));
    install.unchanged();
}

#[test]
fn the_running_version_is_already_up_to_date() {
    let install = Install::new();
    let release = Release::new(env!("CARGO_PKG_VERSION"));
    let o = install.update(&release, Some(&release.public_key()), &[]);
    assert!(o.status.success(), "{}", stderr(&o));
    let report: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(report["updated"], false);
    install.unchanged();
}
