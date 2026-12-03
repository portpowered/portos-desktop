//! The Philips Hue plugin end to end (architecture plan M7): the real
//! `portos` binary runs `plugins/philips-hue` with the system Python against
//! the fake bridge (`tests/fixtures/hue-bridge/fake_bridge.py`), which runs
//! in its own process. The plugin's own behaviour is covered in detail by
//! `tests/python/test_philips_hue.py`; this proves the pieces fit: install,
//! `portos secrets set`, instance config, the CLI and exit codes.
//!
//! Needs `python3` or `python` (3.9+) on PATH.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};

use portos_testkit::TestHome;
use serde_json::Value;

const KEY: &str = "test-application-key";
const LIVING: &str = "hue/00-17-88-01-00-aa-bb-01-0b";

/// The fake bridge process; killed on drop.
struct FakeBridge {
    child: Child,
    host: String,
}

impl FakeBridge {
    fn start() -> Self {
        let python = portos_config::find_system_python().expect("these tests need python3 or python on PATH");
        let script = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/fixtures/hue-bridge/fake_bridge.py");
        let mut child = Command::new(python)
            .args(["-E", "-s", "-B"])
            .arg(script)
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::inherit())
            .spawn()
            .unwrap();
        let mut host = String::new();
        BufReader::new(child.stdout.take().unwrap()).read_line(&mut host).unwrap();
        let host = host.trim().to_owned();
        assert!(host.starts_with("127.0.0.1:"), "fake bridge did not start: {host:?}");
        Self { child, host }
    }
}

impl Drop for FakeBridge {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

fn run_with_stdin(home: &Path, args: &[&str], stdin: &str) -> Output {
    let mut child = Command::new(env!("CARGO_BIN_EXE_portos"))
        .arg("--home")
        .arg(home)
        .args(args)
        .env_remove("PORTOS_HOME")
        .env("PORTOS_LOG", "warn")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    child.stdin.take().unwrap().write_all(stdin.as_bytes()).unwrap();
    let out = child.wait_with_output().unwrap();
    eprintln!(
        "$ portos {}\n[{:?}]\n{}{}",
        args.join(" "),
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn run(home: &Path, args: &[&str]) -> Output {
    run_with_stdin(home, args, "")
}

fn stdout(o: &Output) -> String {
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

fn home_with_hue(bridge: &FakeBridge) -> TestHome {
    let th = TestHome::new();
    th.install_philips_hue();
    let body = format!(
        "schema_version = 1\n[instance]\nid = \"hue\"\nplugin = \"philips-hue\"\nversion = \"0.1.0\"\n[config]\nbridge_host = \"{}\"\npoll_interval_ms = 0\n",
        bridge.host
    );
    std::fs::write(th.home.instances_dir().join("hue.toml"), body).unwrap();
    th
}

#[test]
fn hue_lights_are_controlled_from_the_cli() {
    let bridge = FakeBridge::start();
    let th = home_with_hue(&bridge);
    let h = th.home.root();
    assert!(run(h, &["config", "validate"]).status.success());
    assert!(run_with_stdin(h, &["secrets", "set", "hue", "application-key"], &format!("{KEY}\n")).status.success());

    let o = run(h, &["--json", "devices", "list"]);
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let names: Vec<&str> = v["routes"].as_array().unwrap().iter().map(|r| r["displayName"].as_str().unwrap()).collect();
    assert_eq!(names, ["Living room", "Hallway", "Desk"]);

    let o = run(h, &["devices", "control", "Living room", "power", "turn-off"]);
    assert!(o.status.success());
    assert_eq!(stdout(&o), "Living room: completed");
    let shown = stdout(&run(h, &["devices", "show", LIVING]));
    assert!(shown.lines().any(|l| l == "power = OFF"), "{shown}");

    let o = run(h, &["devices", "control", "Hallway", "brightness", "set-brightness", "--body", r#"{"brightness": 50}"#]);
    assert!(o.status.success());
    let shown = stdout(&run(h, &["devices", "show", "Hallway"]));
    assert!(shown.lines().any(|l| l == "power = ON") && shown.lines().any(|l| l == "brightness = 50"), "{shown}");

    // A light without color support refuses color, and nothing is sent.
    let body = r#"{"color": {"hue": 0, "saturation": 100, "brightness": 100}}"#;
    assert_eq!(run(h, &["devices", "control", "Hallway", "color", "set-color", "--body", body]).status.code(), Some(1));
}

/// Architecture plan M7: two configured bridges share the plugin but not
/// state or secrets.
#[test]
fn two_bridges_are_independent_instances() {
    let (first, second) = (FakeBridge::start(), FakeBridge::start());
    let th = home_with_hue(&first);
    let h = th.home.root();
    let body = format!(
        "schema_version = 1\n[instance]\nid = \"upstairs\"\nplugin = \"philips-hue\"\nversion = \"0.1.0\"\n[config]\nbridge_host = \"{}\"\npoll_interval_ms = 0\n",
        second.host
    );
    std::fs::write(th.home.instances_dir().join("upstairs.toml"), body).unwrap();
    for instance in ["hue", "upstairs"] {
        assert!(run_with_stdin(h, &["secrets", "set", instance, "application-key"], KEY).status.success());
    }

    let v: Value = serde_json::from_slice(&run(h, &["--json", "devices", "list"]).stdout).unwrap();
    assert_eq!(v["routes"].as_array().unwrap().len(), 6);
    // The same light name on both bridges is ambiguous (exit 7) ...
    assert_eq!(run(h, &["devices", "control", "Living room", "power", "turn-off"]).status.code(), Some(7));
    // ... and an instance-qualified target changes only that bridge.
    assert!(run(h, &["devices", "control", "upstairs/00-17-88-01-00-aa-bb-01-0b", "power", "turn-off"]).status.success());
    let shown = |target: &str| stdout(&run(h, &["devices", "show", target]));
    assert!(shown("upstairs/00-17-88-01-00-aa-bb-01-0b").lines().any(|l| l == "power = OFF"));
    assert!(shown(LIVING).lines().any(|l| l == "power = ON"));
}

#[test]
fn a_missing_application_key_tells_the_user_how_to_pair() {
    let bridge = FakeBridge::start();
    let th = home_with_hue(&bridge);
    // The instance cannot start, so its lights are not there (exit 7); the
    // warning says why and what to do.
    let o = run(th.home.root(), &["devices", "control", LIVING, "power", "turn-off"]);
    assert_eq!(o.status.code(), Some(7));
    let err = String::from_utf8_lossy(&o.stderr);
    assert!(err.contains("portos secrets set hue application-key"), "{err}");
}

#[test]
fn a_wrong_application_key_is_denied() {
    let bridge = FakeBridge::start();
    let th = home_with_hue(&bridge);
    let h = th.home.root();
    assert!(run_with_stdin(h, &["secrets", "set", "hue", "application-key"], "not-the-key").status.success());
    let o = run(h, &["devices", "control", LIVING, "power", "turn-off"]);
    assert_eq!(o.status.code(), Some(7));
    assert!(String::from_utf8_lossy(&o.stderr).contains("rejected the application key"));
}

#[test]
fn secrets_set_stores_stdin_without_printing_it() {
    let th = TestHome::new();
    let h = th.home.root();
    let o = run_with_stdin(h, &["--json", "secrets", "set", "hue", "application-key"], "s3cret\r\n");
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v, serde_json::json!({"instance": "hue", "name": "application-key", "stored": true}));
    assert!(!String::from_utf8_lossy(&o.stdout).contains("s3cret") && !String::from_utf8_lossy(&o.stderr).contains("s3cret"));
    let file = th.home.private_dir().join("secrets/hue/application-key");
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "s3cret");

    // Replacing works; bad input is a usage error.
    assert!(run_with_stdin(h, &["secrets", "set", "hue", "application-key"], "new").status.success());
    assert_eq!(std::fs::read_to_string(&file).unwrap(), "new");
    assert_eq!(run_with_stdin(h, &["secrets", "set", "hue", "application-key"], "").status.code(), Some(2));
    assert_eq!(run_with_stdin(h, &["secrets", "set", "hue", "../escape"], "x").status.code(), Some(2));
    assert_eq!(run_with_stdin(h, &["secrets", "set", "Bad Instance", "application-key"], "x").status.code(), Some(2));
}

#[test]
fn doctor_finds_a_missing_secret_without_printing_secrets() {
    let bridge = FakeBridge::start();
    let th = home_with_hue(&bridge);
    let h = th.home.root();
    let o = run(h, &["doctor"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stdout(&o).contains("fail  secrets: hue: application-key is not set; store it with `portos secrets set hue application-key`"));

    assert!(run_with_stdin(h, &["secrets", "set", "hue", "application-key"], "doctor-s3cret").status.success());
    let o = run(h, &["--json", "doctor"]);
    assert_eq!(o.status.code(), Some(0));
    assert!(!String::from_utf8_lossy(&o.stdout).contains("doctor-s3cret"));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["ok"], true);
    let statuses: Vec<(&str, &str)> =
        v["checks"].as_array().unwrap().iter().map(|c| (c["check"].as_str().unwrap(), c["status"].as_str().unwrap())).collect();
    assert_eq!(statuses, [("config", "ok"), ("secrets", "ok"), ("identity", "ok"), ("cloud", "ok"), ("daemon", "ok")]);

    // Invalid configuration is reported per file.
    std::fs::write(th.home.instances_dir().join("hue.toml"), "schema_version = 1\n[instance]\nid = \"hue\"\n").unwrap();
    let o = run(h, &["doctor"]);
    assert_eq!(o.status.code(), Some(1));
    assert!(stdout(&o).lines().any(|l| l.starts_with("fail  config: ") && l.contains("hue.toml")), "{}", stdout(&o));
}
