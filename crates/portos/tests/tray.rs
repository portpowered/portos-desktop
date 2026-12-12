//! The tray launcher (`portos-tray`) without its icon: `--check` runs the
//! tray's start in a test home. It starts the daemon the way the per-user
//! service does (`portosw` on Windows) when none runs, finds the droid's
//! instance, and `--show` brings the droid forward: the page's next frame
//! carries `show`. Fakes only: the droid has no window (`avatar = "none"`)
//! and a fake Codex. Needs `cargo build --workspace` first.
//!
//! An installation laid out as the MSI lays it out runs its bundled droid
//! in a home with `portos init`'s settings: no `allow_unsigned`.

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
    let rel = dir.join("agent-release");
    write_agent_release(&rel);
    rel
}

fn write_agent_release(rel: &Path) {
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../portos-agent/plugin");
    std::fs::create_dir_all(rel.join("bin")).unwrap();
    for f in ["plugin.toml", "config.schema.json"] {
        std::fs::copy(src.join(f), rel.join(f)).unwrap();
    }
    let exe = format!("portos-agent-worker{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(workspace_bin("portos-agent-worker"), rel.join("bin").join(exe)).unwrap();
}

/// The droid's instance file: no window, a fake Codex, and `portos` the
/// given executable.
fn write_droid_instance(th: &TestHome, portos: &Path) {
    let toml_path = |p: &Path| toml::Value::String(p.display().to_string()).to_string();
    let body = format!(
        "schema_version = 1\n[instance]\nid = \"agent\"\nplugin = \"agent\"\nversion = \"0.1.0\"\n[config]\navatar = \"none\"\n\
         voice = \"off\"\nwake_engine = \"off\"\ncodex_path = {}\nportos_path = {}\n",
        toml_path(&workspace_bin("portos-fake-codex")),
        toml_path(portos),
    );
    std::fs::write(th.home.instances_dir().join("agent.toml"), body).unwrap();
}

fn home_with_droid() -> TestHome {
    let th = TestHome::new();
    let rel = agent_release(th.path());
    let o = run(th.path(), &["plugin", "install", "--from", rel.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    write_droid_instance(&th, Path::new(PORTOS));
    th
}

fn exe(name: &str) -> String {
    format!("{name}{}", std::env::consts::EXE_SUFFIX)
}

/// An installation as the MSI lays it out: `portos`, `portosw` (Windows)
/// and `portos-tray` side by side, the agent plugin in `plugins/agent`.
/// Hard links where the file system allows them, copies otherwise.
fn installation(dir: &Path) -> PathBuf {
    let bin = dir.join("PortOS");
    std::fs::create_dir_all(&bin).unwrap();
    let names: &[&str] = if cfg!(windows) { &["portos", "portosw", "portos-tray"] } else { &["portos", "portos-tray"] };
    for name in names {
        let (from, to) = (workspace_bin(name), bin.join(exe(name)));
        if std::fs::hard_link(&from, &to).is_err() {
            std::fs::copy(&from, &to).unwrap();
        }
    }
    write_agent_release(&bin.join("plugins").join("agent"));
    bin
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
    check_with(&workspace_bin("portos-tray"), home, extra)
}

fn check_with(tray: &Path, home: &Path, extra: &[&str]) -> (Value, Option<i32>) {
    let child = Command::new(tray)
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

/// `portos --home <home> --json <args>` from an installation, parsed.
fn json_from(portos: &Path, home: &Path, args: &[&str]) -> Value {
    let o = Command::new(portos).arg("--home").arg(home).arg("--json").args(args).stdin(Stdio::null()).output().unwrap();
    assert!(o.status.success(), "{args:?}: {}", text(&o));
    serde_json::from_slice(&o.stdout).unwrap_or_else(|e| panic!("{args:?} printed no JSON ({e}): {}", text(&o)))
}

#[test]
fn an_installation_runs_its_bundled_droid_without_allow_unsigned() {
    let th = TestHome::as_initialized();
    let h = th.path();
    let config = std::fs::read_to_string(th.home.config_file()).unwrap();
    assert!(config.contains("allow_unsigned = false"), "{config}");
    let bin = installation(h.parent().unwrap());
    let portos = bin.join(exe("portos"));
    let bundled = bin.join("plugins").join("agent");

    let v = json_from(&portos, h, &["plugin", "install", "--from", bundled.to_str().unwrap()]);
    assert_eq!((&v["signature"], &v["trust"]), (&Value::from("unsigned"), &Value::from("bundled")), "{v}");
    write_droid_instance(&th, &portos);
    let _stop = StopDaemon(&th);

    let (v, code) = check_with(&bin.join(exe("portos-tray")), h, &[]);
    assert_eq!(code, Some(0), "{v}");
    assert_eq!((&v["daemon"], &v["droid"]["status"]), (&Value::from("started"), &Value::from("ready")), "{v}");

    let list = json_from(&portos, h, &["plugin", "list"]);
    assert_eq!(list["plugins"][0]["trust"], "bundled", "{list}");
    let doctor = json_from(&portos, h, &["agent", "doctor"]);
    assert_eq!(doctor["plugin"]["trust"], "bundled", "{doctor}");

    // The development build has no bundle: there the same release is
    // unsigned and refused.
    let list = json_from(Path::new(PORTOS), h, &["plugin", "list"]);
    assert_eq!(list["plugins"][0]["trust"], "refused", "{list}");
}

#[test]
fn an_upgraded_bundle_replaces_the_home_copy_of_the_droid() {
    let th = TestHome::as_initialized();
    let h = th.path();
    let bin = installation(h.parent().unwrap());
    let portos = bin.join(exe("portos"));
    let bundled = bin.join("plugins").join("agent");
    json_from(&portos, h, &["plugin", "install", "--from", bundled.to_str().unwrap()]);
    write_droid_instance(&th, &portos);

    // An upgrade brings other files under the same version: the home's copy
    // is no longer the bundled one, and is refused until it is replaced.
    let schema = bundled.join("config.schema.json");
    let text = std::fs::read_to_string(&schema).unwrap();
    std::fs::write(&schema, format!("{text}\n")).unwrap();
    let doctor = Command::new(&portos).arg("--home").arg(h).args(["--json", "agent", "doctor"]).output().unwrap();
    let doctor: Value = serde_json::from_slice(&doctor.stdout).unwrap();
    assert_eq!((&doctor["ready"], &doctor["plugin"]["trust"]), (&Value::from(false), &Value::from("refused")), "{doctor}");

    // The tray's start sets the droid up again from the bundle.
    let _stop = StopDaemon(&th);
    let (v, code) = check_with(&bin.join(exe("portos-tray")), h, &[]);
    assert_eq!(code, Some(0), "{v}");
    assert_eq!(v["droid"]["status"], "ready", "{v}");
    let installed = th.home.plugin_dir("agent", "0.1.0").join("config.schema.json");
    assert_eq!(std::fs::read_to_string(installed).unwrap(), format!("{text}\n"));
}

/// `--choose-agent` hands its request to the tray already running for the
/// home, and `--settings` and `--status` (with the home in `PORTOS_HOME`, as
/// the droid's window menu runs them) reach that tray. A stand-in listens on the tray's
/// endpoint and holds its lock, so no real tray starts.
#[cfg(any(windows, target_os = "macos"))]
#[test]
fn choose_agent_and_status_reach_the_running_tray() {
    use std::sync::{Arc, Mutex};
    use tokio::io::{AsyncBufReadExt as _, AsyncWriteExt as _};

    let th = TestHome::new();
    std::fs::create_dir_all(th.home.state_dir()).unwrap();
    let lock = std::fs::OpenOptions::new().create(true).truncate(false).write(true).open(th.home.state_dir().join("tray.lock")).unwrap();
    lock.try_lock().unwrap();
    let rt = tokio::runtime::Builder::new_multi_thread().worker_threads(1).enable_all().build().unwrap();
    let got = Arc::new(Mutex::new(Vec::<String>::new()));
    let seen = Arc::clone(&got);
    let on: portos_runtime::ipc::OnConnection = Arc::new(move |stream, _| {
        let seen = Arc::clone(&seen);
        tokio::spawn(async move {
            let (r, mut w) = tokio::io::split(stream);
            let mut line = String::new();
            if tokio::io::BufReader::new(r).read_line(&mut line).await.is_ok() {
                seen.lock().unwrap().push(line.trim().to_owned());
                let _ = w.write_all(b"ok\n").await;
                let _ = w.flush().await;
            }
        });
    });
    let stop = tokio_util::sync::CancellationToken::new();
    let _server = {
        let _in = rt.enter();
        portos_runtime::ipc::listen(&portos_runtime::ipc::tray_endpoint(&th.home), on, stop.clone()).unwrap()
    };

    let tray = workspace_bin("portos-tray");
    let o = Command::new(&tray).arg("--home").arg(th.path()).arg("--choose-agent").stdin(Stdio::null()).output().unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let o = Command::new(&tray).arg("--settings").env("PORTOS_HOME", th.path()).stdin(Stdio::null()).output().unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let o = Command::new(&tray).arg("--status").env("PORTOS_HOME", th.path()).stdin(Stdio::null()).output().unwrap();
    assert!(o.status.success(), "{}", text(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    assert_eq!(v["running"], true, "{v}");
    assert!(v["startAtSignIn"].is_boolean(), "{v}");
    assert_eq!(*got.lock().unwrap(), ["choose", "settings", "ping"]);
    stop.cancel();
}
