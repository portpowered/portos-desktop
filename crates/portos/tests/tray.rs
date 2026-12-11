//! The tray launcher (`portos-tray`) without its icon: `--check` runs the
//! tray's start in a test home. It starts the daemon the way the per-user
//! service does (`portosw` on Windows) when none runs, finds the droid's
//! instance, and `--show` brings the droid forward: the page's next frame
//! carries `show`. Fakes only: the droid has no window (`avatar = "none"`)
//! and a fake Codex. Needs `cargo build --workspace` first.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Read as _, Write};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};
use std::time::{Duration, Instant};

use portos_testkit::{TestHome, workspace_bin};
use serde_json::Value;

const PORTOS: &str = env!("CARGO_BIN_EXE_portos");

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(PORTOS).arg("--home").arg(home).args(args).stdin(Stdio::null()).output().unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

/// The agent plugin's release, as the packages lay it out.
fn agent_release(dir: &Path) -> PathBuf {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../portos-agent/plugin");
    let rel = dir.join("agent-release");
    std::fs::create_dir_all(rel.join("bin")).unwrap();
    for f in ["plugin.toml", "config.schema.json"] {
        std::fs::copy(src.join(f), rel.join(f)).unwrap();
    }
    let exe = format!("portos-agent-worker{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(workspace_bin("portos-agent-worker"), rel.join("bin").join(exe)).unwrap();
    rel
}

fn home_with_droid() -> TestHome {
    let th = TestHome::new();
    let rel = agent_release(th.path());
    let o = run(th.path(), &["plugin", "install", "--from", rel.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let toml_path = |p: &Path| toml::Value::String(p.display().to_string()).to_string();
    let body = format!(
        "schema_version = 1\n[instance]\nid = \"agent\"\nplugin = \"agent\"\nversion = \"0.1.0\"\n[config]\navatar = \"none\"\n\
         voice = \"off\"\nwake_engine = \"off\"\ncodex_path = {}\nportos_path = {}\n",
        toml_path(&workspace_bin("portos-fake-codex")),
        toml_path(Path::new(PORTOS)),
    );
    std::fs::write(th.home.instances_dir().join("agent.toml"), body).unwrap();
    th
}

/// Stops the daemon the tray started, and waits until it has exited (its
/// home lock is free), so no process outlives the test.
struct StopDaemon<'a>(&'a TestHome);

impl Drop for StopDaemon<'_> {
    fn drop(&mut self) {
        let _ = run(self.0.path(), &["stop"]);
        let deadline = Instant::now() + Duration::from_secs(30);
        while Instant::now() < deadline {
            if portos_runtime::HomeLock::try_acquire(&self.0.home).is_ok() {
                return;
            }
            std::thread::sleep(Duration::from_millis(100));
        }
    }
}

/// `portos-tray --home <home> --check [extra]`, with its output captured
/// to the end as a script's `$out = portos-tray --check` does: its JSON line
/// and exit code. The daemon it starts must not keep the pipes open (on
/// Windows it would inherit them), so the output ends when the tray exits.
fn check(home: &Path, extra: &[&str]) -> (Value, Option<i32>) {
    let child = Command::new(workspace_bin("portos-tray"))
        .arg("--home")
        .arg(home)
        .arg("--check")
        .args(extra)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .unwrap();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || tx.send(child.wait_with_output()));
    let out = rx.recv_timeout(Duration::from_secs(90)).expect("the output did not end: the daemon holds the tray's pipes").unwrap();
    let line = String::from_utf8_lossy(&out.stdout);
    (serde_json::from_str(line.trim()).unwrap_or_else(|e| panic!("not JSON ({e}): {line}")), out.status.code())
}

/// The droid page's event stream, read as its window does.
struct PageEvents(BufReader<std::net::TcpStream>);

impl PageEvents {
    fn open(home: &TestHome) -> Self {
        let url = std::fs::read_to_string(home.home.instance_data_dir("agent").join("avatar-url")).unwrap();
        let rest = url.trim().strip_prefix("http://").unwrap();
        let (host, query) = rest.split_once('/').unwrap();
        let token = query.split_once("t=").unwrap().1;
        let mut stream = std::net::TcpStream::connect(host).unwrap();
        stream.set_read_timeout(Some(Duration::from_secs(20))).unwrap();
        write!(stream, "GET /v1/events?t={token} HTTP/1.1\r\nHost: {host}\r\n\r\n").unwrap();
        let mut page = Self(BufReader::new(stream));
        page.next_where(|_| true);
        page
    }

    fn next_where(&mut self, pred: impl Fn(&Value) -> bool) -> Value {
        let mut line = String::new();
        loop {
            line.clear();
            assert!(self.0.read_line(&mut line).unwrap() > 0, "the page's event stream ended");
            if let Some(v) = line.trim_end().strip_prefix("data: ").and_then(|d| serde_json::from_str::<Value>(d).ok())
                && pred(&v)
            {
                return v;
            }
        }
    }
}

#[test]
fn the_tray_starts_port_os_and_brings_the_droid_forward() {
    let th = home_with_droid();
    let h = th.path();
    let _stop = StopDaemon(&th);
    assert_eq!(run(h, &["--no-ephemeral", "status"]).status.code(), Some(4), "no daemon yet");

    // Nothing runs: the tray starts the daemon, which starts the droid.
    let (v, code) = check(h, &[]);
    assert_eq!(code, Some(0), "{v}");
    assert_eq!(v["ok"], true);
    assert_eq!(v["daemon"], "started");
    assert_eq!(v["droid"]["instance"], "existing");
    assert_eq!(v["droid"]["status"], "ready", "{v}");
    assert_eq!(v["setupDone"], false, "the setup page has not been seen in this home");
    assert!(th.home.logs_dir().join("daemon.log").exists(), "the daemon logs to a file, as the service does");

    // Running: left alone. `--show` brings the droid forward.
    let mut page = PageEvents::open(&th);
    let (v, code) = check(h, &["--show"]);
    assert_eq!(code, Some(0), "{v}");
    assert_eq!((&v["daemon"], &v["shown"]), (&Value::from("running"), &Value::from(true)));
    let frame = page.next_where(|f| !f["show"].is_null());
    assert_eq!(frame["show"], 1);
}

#[test]
fn a_tray_without_portos_beside_it_says_so() {
    let th = TestHome::new();
    let dir = th.path().join("lonely");
    std::fs::create_dir_all(&dir).unwrap();
    let tray = dir.join(format!("portos-tray{}", std::env::consts::EXE_SUFFIX));
    std::fs::copy(workspace_bin("portos-tray"), &tray).unwrap();
    let mut child = Command::new(&tray)
        .arg("--home")
        .arg(th.path())
        .arg("--check")
        .env("PATH", &dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .unwrap();
    let mut out = String::new();
    child.stdout.take().unwrap().read_to_string(&mut out).unwrap();
    assert_eq!(child.wait().unwrap().code(), Some(1));
    let v: Value = serde_json::from_str(out.trim()).unwrap();
    assert_eq!((&v["ok"], &v["error"]["reason"]), (&Value::from(false), &Value::from("PORTOS_NOT_FOUND")));
}
