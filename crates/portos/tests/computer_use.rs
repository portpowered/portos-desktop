//! Phase A loop, locally (architecture plan §11a "Local MCP server
//! contract"): the real `portos mcp` and the real computer-use worker with
//! its fake backend. observe → act → observe, with MCP image blocks, and
//! desktop control refused to MCP until the local opt-in.
//!
//! Needs `cargo build --workspace` first.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Write};
use std::path::Path;
use std::process::{Child, ChildStdin, Command, Stdio};
use std::sync::mpsc;
use std::time::Duration;

use portos_testkit::{TestHome, workspace_bin};
use serde_json::{Value, json};

fn install_computer_use(th: &TestHome, extra_portos_toml: &str) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../portos-computer-use/plugin");
    let dir = th.home.plugin_dir("computer-use", "0.1.0");
    std::fs::create_dir_all(dir.join("bin")).unwrap();
    for f in ["plugin.toml", "config.schema.json"] {
        std::fs::copy(src.join(f), dir.join(f)).unwrap();
    }
    let exe = format!("portos-computer-use-worker{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(workspace_bin("portos-computer-use-worker"), dir.join("bin").join(exe)).unwrap();
    std::fs::write(
        th.home.instances_dir().join("computer.toml"),
        "schema_version = 1\n[instance]\nid = \"computer\"\nplugin = \"computer-use\"\nversion = \"0.1.0\"\n[config]\nbackend = \"fake\"\nallowed_apps = [\"fixture-app\"]\n",
    )
    .unwrap();
    if !extra_portos_toml.is_empty() {
        let text = std::fs::read_to_string(th.home.config_file()).unwrap();
        std::fs::write(th.home.config_file(), text.replace("allow_computer_use = false", extra_portos_toml)).unwrap();
    }
}

struct Mcp {
    child: Child,
    stdin: ChildStdin,
    lines: mpsc::Receiver<String>,
    next: i64,
}

impl Mcp {
    fn start(home: &Path) -> Self {
        let mut child = Command::new(env!("CARGO_BIN_EXE_portos"))
            .arg("--home")
            .arg(home)
            .arg("mcp")
            .env("PORTOS_LOG", "warn")
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .unwrap();
        let stdin = child.stdin.take().unwrap();
        let out = child.stdout.take().unwrap();
        let (tx, lines) = mpsc::channel();
        std::thread::spawn(move || {
            for l in BufReader::new(out).lines().map_while(Result::ok) {
                if tx.send(l).is_err() {
                    break;
                }
            }
        });
        let mut m = Self { child, stdin, lines, next: 0 };
        m.call("initialize", json!({"protocolVersion": "2025-06-18", "capabilities": {}, "clientInfo": {"name": "t", "version": "0"}}));
        m
    }

    fn call(&mut self, method: &str, params: Value) -> Value {
        self.next += 1;
        writeln!(self.stdin, "{}", json!({"jsonrpc": "2.0", "id": self.next, "method": method, "params": params})).unwrap();
        self.stdin.flush().unwrap();
        loop {
            let v: Value = serde_json::from_str(&self.lines.recv_timeout(Duration::from_secs(20)).unwrap()).unwrap();
            if v["id"] == self.next {
                return v["result"].clone();
            }
        }
    }

    fn control(&mut self, message: &str, body: Value) -> Value {
        self.call("tools/call", json!({"name": "control", "arguments": {"target": "computer/computer", "message": message, "body": body}}))
    }
}

impl Drop for Mcp {
    fn drop(&mut self) {
        let _ = self.child.kill();
        let _ = self.child.wait();
    }
}

#[test]
fn mcp_is_refused_desktop_control_without_local_opt_in() {
    let th = TestHome::new();
    install_computer_use(&th, "");
    let mut m = Mcp::start(th.home.root());
    let r = m.control("computer-use/start-session", json!({}));
    assert_eq!(r["isError"], true);
    assert_eq!(r["structuredContent"]["error"], "DENIED");
    assert!(r["content"][0]["text"].as_str().unwrap().contains("allow_computer_use"));
}

#[test]
fn mcp_observe_act_observe_with_image_blocks() {
    let th = TestHome::new();
    install_computer_use(&th, "allow_computer_use = true");
    let mut m = Mcp::start(th.home.root());

    let s = m.control("computer-use/start-session", json!({}));
    assert_eq!(s["isError"], false, "{s}");
    let sid = s["structuredContent"]["response"]["body"]["sessionId"].as_str().unwrap().to_owned();
    let target = json!({"appId": "fixture-app", "windowId": "win-1"});

    let o1 = m.control("computer-use/observe", json!({"sessionId": sid, "target": target, "responseFormat": "BASE64"}));
    let blocks = o1["content"].as_array().unwrap();
    let image = blocks.iter().find(|b| b["type"] == "image").expect("image content block");
    assert_eq!(image["mimeType"], "image/png");
    let body = &o1["structuredContent"]["response"]["body"];
    assert!(body["image"].get("data").is_none(), "bytes only in the image block");
    let obs = body["observationId"].as_str().unwrap().to_owned();
    let button = body["elements"][0]["elementId"].as_str().unwrap().to_owned();

    let c = m.control("computer-use/click", json!({"sessionId": sid, "observationId": obs, "target": target, "elementId": button}));
    assert_eq!(c["structuredContent"]["response"]["body"]["status"], "executed", "{c}");

    let o2 = m.control("computer-use/observe", json!({"sessionId": sid, "target": target}));
    let image2 = o2["content"].as_array().unwrap().iter().find(|b| b["type"] == "image").unwrap().clone();
    assert_ne!(image["data"], image2["data"], "the click is visible in the next observation");

    let attrs = m.call("tools/call", json!({"name": "endpoint_show", "arguments": {"target": "This computer"}}));
    assert_eq!(attrs["structuredContent"]["attributes"]["session-state"], "active");
    let r = m.control("computer-use/end-session", json!({"sessionId": sid}));
    assert_eq!(r["isError"], false);
}
