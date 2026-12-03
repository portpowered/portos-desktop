//! The generic Python plugin path (architecture plan M1, "Python fixture path
//! tested early"): the real `portos` binary runs the Python mock light
//! fixture with the system Python and the in-repo SDK.
//!
//! Needs `python3` or `python` (3.9+) on PATH. The managed `uv` runtime is M6.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Command, Output};

use portos_testkit::TestHome;
use serde_json::Value;

fn run(home: &Path, args: &[&str]) -> Output {
    let out = Command::new(env!("CARGO_BIN_EXE_portos"))
        .arg("--home")
        .arg(home)
        .args(args)
        .env_remove("PORTOS_HOME")
        .env("PORTOS_LOG", "warn")
        .output()
        .unwrap();
    eprintln!(
        "$ portos {}\n[{:?}]\n{}{}",
        args.join(" "),
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr)
    );
    out
}

fn home_with_python_lights(extra: &str) -> TestHome {
    assert!(portos_config::find_system_python().is_some(), "these tests need python3 or python on PATH");
    let th = TestHome::new();
    th.install_python_mock_light();
    let body = format!("schema_version = 1\n[instance]\nid = \"py\"\nplugin = \"mock-light-python\"\nversion = \"0.1.0\"\n{extra}");
    std::fs::write(th.home.instances_dir().join("py.toml"), body).unwrap();
    th
}

#[test]
fn python_plugin_controls_devices_end_to_end() {
    let th = home_with_python_lights("");
    let h = th.home.root();
    assert!(run(h, &["config", "validate"]).status.success());

    let o = run(h, &["--json", "devices", "list"]);
    assert!(o.status.success());
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let names: Vec<&str> = v["routes"].as_array().unwrap().iter().map(|r| r["displayName"].as_str().unwrap()).collect();
    assert_eq!(names, ["Living room", "Kitchen"]);

    let o = run(h, &["devices", "control", "py/kitchen", "power", "turn-off"]);
    assert!(o.status.success());
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "Kitchen: completed");

    // State persisted by the Python worker in its data directory.
    let o = run(h, &["devices", "show", "py/kitchen"]);
    assert_eq!(String::from_utf8_lossy(&o.stdout).trim(), "power = off");

    // Typed worker errors keep their meaning across the process boundary.
    assert_eq!(run(h, &["devices", "control", "py/kitchen", "power", "blink"]).status.code(), Some(1));

    // -B: the worker never writes bytecode into the (signable) plugin directory.
    let pdir = th.home.plugin_dir("mock-light-python", "0.1.0");
    assert!(!pdir.join("__pycache__").exists() && !pdir.join("portos_sdk/__pycache__").exists());
}

#[test]
fn a_python_worker_crash_mid_command_is_outcome_unknown() {
    let th = home_with_python_lights("[config]\nexit_on_dispatch = true\n");
    let o = run(th.home.root(), &["devices", "control", "py/kitchen", "power", "turn-off"]);
    assert_eq!(o.status.code(), Some(6), "a crash after delivery must be OUTCOME_UNKNOWN, never retry-safe");
}

#[test]
fn python_plugins_are_refused_without_the_system_python_opt_in() {
    let th = home_with_python_lights("");
    let cfg = std::fs::read_to_string(th.home.config_file()).unwrap();
    std::fs::write(th.home.config_file(), cfg.replace("allow_system_python = true", "allow_system_python = false")).unwrap();
    let o = run(th.home.root(), &["config", "validate"]);
    assert_eq!(o.status.code(), Some(3));
    assert!(
        String::from_utf8_lossy(&o.stdout).contains("allow_system_python")
            || String::from_utf8_lossy(&o.stderr).contains("allow_system_python")
    );
}
