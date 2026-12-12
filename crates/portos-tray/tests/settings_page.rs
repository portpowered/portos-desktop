//! The Droid settings window (`assets/settings.html` and `settings.js`) in
//! a headless browser, with the tray's own handlers for its commands
//! (`settings::load` and `settings::save`, which run `portos agent
//! settings`). As in `setup_page.rs`, only the window is stood in for: a
//! small HTTP server serves the page's files and takes its `window.ipc`
//! messages.
//!
//! The page shows the droid's settings, refuses a field that is wrong
//! where it is (saving nothing), and saves the rest in the droid's
//! instance. No daemon: `portos agent settings set` changes the instance
//! for the next start. Needs `cargo build --workspace` first, and Chrome
//! or Edge (skipped without one, except in CI).

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::path::Path;
use std::process::{Command, Output, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};
use std::time::{Duration, Instant};

use portos_config::Home;
use portos_testkit::browser::{self, Browser, Cdp};
use portos_testkit::{TestHome, workspace_bin};
use portos_tray::agents::Agents;
use portos_tray::first_run;
use portos_tray::page;
use portos_tray::portos::Cli;
use portos_tray::settings::{self, Command as SettingsCommand};
use serde_json::{Value, json};

const POLL: Duration = Duration::from_millis(100);

fn run(home: &Path, args: &[&str]) -> Output {
    Command::new(workspace_bin("portos")).arg("--home").arg(home).args(args).stdin(Stdio::null()).output().unwrap()
}

/// A home with the agent plugin installed and the droid's instance, with
/// its GPT-Live voice (the default) and no window.
fn home_with_droid() -> TestHome {
    let th = TestHome::new();
    let rel = th.path().join("agent-release");
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../portos-agent/plugin");
    std::fs::create_dir_all(rel.join("bin")).unwrap();
    for f in ["plugin.toml", "config.schema.json"] {
        std::fs::copy(src.join(f), rel.join(f)).unwrap();
    }
    let worker = format!("portos-agent-worker{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(workspace_bin("portos-agent-worker"), rel.join("bin").join(worker)).unwrap();
    let o = run(th.path(), &["plugin", "install", "--from", rel.to_str().unwrap()]);
    assert!(o.status.success(), "{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr));
    let body = "schema_version = 1\n[instance]\nid = \"agent\"\nplugin = \"agent\"\nversion = \"0.1.0\"\n[config]\navatar = \"none\"\n\
                wake_engine = \"off\"\nmodel = \"gpt-test\"\n";
    std::fs::write(th.home.instances_dir().join("agent.toml"), body).unwrap();
    th
}

/// What the tray does for the window, over HTTP.
struct Tray {
    cli: Cli,
    home: Home,
    agents: Agents,
    commands: Mutex<Vec<SettingsCommand>>,
}

impl Tray {
    fn command(&self, body: &str) -> Value {
        let Some(command) = SettingsCommand::parse(body) else { return json!({}) };
        self.commands.lock().unwrap().push(command.clone());
        match command {
            SettingsCommand::Load => settings::load(&self.cli, &self.home, &self.agents),
            SettingsCommand::Save(changes) => settings::save(&self.cli, &self.home, &self.agents, &changes),
            _ => json!({}),
        }
    }

    fn respond(&self, mut stream: TcpStream) {
        let mut reader = BufReader::new(stream.try_clone().unwrap());
        let mut line = String::new();
        if reader.read_line(&mut line).unwrap_or(0) == 0 {
            return;
        }
        let mut parts = line.split_whitespace();
        let (method, target) = (parts.next().unwrap_or("").to_owned(), parts.next().unwrap_or("/").to_owned());
        let mut length = 0;
        loop {
            let mut header = String::new();
            if reader.read_line(&mut header).unwrap_or(0) == 0 || header.trim().is_empty() {
                break;
            }
            if let Some((name, value)) = header.split_once(':')
                && name.eq_ignore_ascii_case("content-length")
            {
                length = value.trim().parse().unwrap_or(0);
            }
        }
        let mut body = vec![0; length];
        reader.read_exact(&mut body).unwrap();
        let path = target.split('?').next().unwrap_or("/");
        let (status, kind, bytes): (u16, &str, Vec<u8>) = if method == "POST" && path == "/ipc" {
            (200, "application/json", self.command(&String::from_utf8_lossy(&body)).to_string().into_bytes())
        } else {
            let file = page::serve(path, &self.agents);
            (file.status, file.kind, file.body.into_owned())
        };
        let head = format!("HTTP/1.1 {status} X\r\nContent-Type: {kind}\r\nContent-Length: {}\r\nConnection: close\r\n\r\n", bytes.len());
        let _ = stream.write_all(head.as_bytes()).and_then(|()| stream.write_all(&bytes));
    }
}

/// The page's server, on a loopback port; stops when dropped.
struct Server {
    port: u16,
    stop: Arc<AtomicBool>,
    thread: Option<std::thread::JoinHandle<()>>,
}

impl Server {
    fn start(tray: Arc<Tray>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stopping = stop.clone();
        let thread = std::thread::spawn(move || {
            for stream in listener.incoming() {
                if stopping.load(Ordering::SeqCst) {
                    return;
                }
                let Ok(stream) = stream else { continue };
                let tray = tray.clone();
                std::thread::spawn(move || tray.respond(stream));
            }
        });
        Self { port, stop, thread: Some(thread) }
    }
}

impl Drop for Server {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        let _ = TcpStream::connect(("127.0.0.1", self.port));
        if let Some(thread) = self.thread.take() {
            let _ = thread.join();
        }
    }
}

/// The window's `window.ipc`, answered as the tray's `evaluate_script` does.
const IPC: &str = r"
window.ipc = {
  postMessage(body) {
    fetch('/ipc', { method: 'POST', body })
      .then((r) => r.json())
      .then((state) => { if (Object.keys(state).length) window.portosSettings(state); });
  },
};
";

/// Waits until `expression` is true in the page, or fails after `within`.
fn until(page: &mut Cdp, expression: &str, within: Duration) {
    let deadline = Instant::now() + within;
    loop {
        if page.eval(expression).unwrap_or(Value::Null) == Value::Bool(true) {
            return;
        }
        assert!(Instant::now() < deadline, "the page never had {expression}");
        std::thread::sleep(POLL);
    }
}

/// Fails unless every piece of text the page shows is at a level of the
/// desktop's type scale (`assets/brand/type.css`), 12px or more, in the UI
/// or code face.
fn keeps_to_the_type_scale(page: &mut Cdp, at: &str) {
    let problems = browser::type_scale_problems(page, "");
    assert!(problems.is_empty(), "{at}:\n{}", problems.join("\n"));
}

fn eval(page: &mut Cdp, expression: &str) -> Value {
    page.eval(expression).unwrap()
}

/// Sets a field as a person would, so the page hears it.
fn set(page: &mut Cdp, id: &str, value: &Value) {
    let property = if value.is_boolean() { "checked" } else { "value" };
    eval(
        page,
        &format!(
            "(() => {{ const el = document.getElementById('{id}'); el.{property} = {value}; el.dispatchEvent(new Event('input', {{ bubbles: true }})); el.dispatchEvent(new Event('change', {{ bubbles: true }})); }})()"
        ),
    );
}

#[test]
fn the_settings_window_shows_refuses_and_saves_the_droids_settings() {
    let Some(exe) = browser::find_or_skip("the_settings_window_shows_refuses_and_saves_the_droids_settings") else { return };
    let th = home_with_droid();
    let cli = Cli { exe: workspace_bin("portos"), home_arg: Some(th.path().to_owned()), home: th.path().to_owned() };
    let tray = Arc::new(Tray { cli, home: th.home.clone(), agents: Agents::new(None), commands: Mutex::new(vec![]) });
    let server = Server::start(tray.clone());
    let dir = th.path().join("browser");
    let browser = Browser::launch(&exe, &dir.join("profile"), &dir.join("browser.log"), &[]);
    let mut page = browser.page();
    page.open_with(IPC, &format!("http://127.0.0.1:{}/settings.html", server.port)).unwrap();

    // The settings as they are: the droid's face, its account's voice, the
    // model it was given, nothing else set, and Save off until a change.
    until(&mut page, "document.getElementById('form').getAttribute('aria-busy') === 'false'", Duration::from_secs(30));
    assert_eq!(eval(&mut page, "document.getElementById('character-name').textContent"), "Droid");
    let voices = eval(&mut page, "[...document.getElementById('voice_name').options].map((o) => o.value)");
    assert_eq!(voices, json!(["", "arbor", "aube", "breeze", "cove", "ember", "juniper", "maple", "sol", "spruce", "vale"]));
    assert_eq!(eval(&mut page, "document.getElementById('model').value"), "gpt-test", "a model Codex does not list yet is kept");
    assert_eq!(eval(&mut page, "document.getElementById('live_instructions').value"), "");
    assert_eq!(eval(&mut page, "document.getElementById('live_instructions-count').textContent"), "0 / 4,000 characters");
    assert_eq!(eval(&mut page, "document.getElementById('camera').checked"), false);
    assert_eq!(eval(&mut page, "document.getElementById('sounds').checked"), true, "sounds are on by default");
    assert_eq!(eval(&mut page, "document.getElementById('session_idle_seconds').placeholder"), "30");
    assert_eq!(eval(&mut page, "document.getElementById('save').disabled"), true);
    let base = eval(&mut page, "document.getElementById('codex-base').textContent");
    assert!(base.as_str().unwrap().starts_with("# You are Droid"), "what Codex is told already: {base}");
    // A voice with a recording plays a sample; the account's voice has none.
    assert_eq!(eval(&mut page, "document.getElementById('voice-play').disabled"), true);
    set(&mut page, "voice_name", &json!("juniper"));
    assert_eq!(eval(&mut page, "document.getElementById('voice-play').disabled"), false);
    eval(&mut page, "document.getElementById('voice-play').click()");
    until(&mut page, "document.getElementById('voice-play').dataset.played === 'true'", Duration::from_secs(20));
    eval(&mut page, "document.getElementById('base').open = true");
    keeps_to_the_type_scale(&mut page, "the settings");

    // Too long, and too short a wait: each field says so, and nothing is saved.
    set(&mut page, "live_instructions", &json!("a".repeat(4001)));
    set(&mut page, "session_idle_seconds", &json!("3"));
    assert_eq!(eval(&mut page, "document.getElementById('live_instructions-count').classList.contains('over')"), true);
    assert_eq!(eval(&mut page, "document.getElementById('save').disabled"), false);
    eval(&mut page, "document.getElementById('save').click()");
    until(&mut page, "document.getElementById('live_instructions-error').textContent !== ''", Duration::from_secs(30));
    let error = eval(&mut page, "document.getElementById('live_instructions-error').textContent");
    assert_eq!(error, "live_instructions is 4001 characters; it may have at most 4000");
    assert_eq!(eval(&mut page, "document.getElementById('live_instructions').getAttribute('aria-invalid')"), "true");
    assert!(eval(&mut page, "document.getElementById('session_idle_seconds-error').textContent").as_str().unwrap().contains("3600"));
    assert_eq!(eval(&mut page, "document.getElementById('voice_name-error').textContent"), "", "only the wrong fields");
    assert_eq!(eval(&mut page, "document.activeElement.id"), "live_instructions", "the first wrong field has the focus");
    keeps_to_the_type_scale(&mut page, "the settings, with errors");
    let config = first_run::droid_config(&th.home).unwrap();
    assert!(config.get("live_instructions").is_none() && config.get("voice_name").is_none(), "nothing saved: {config:?}");

    // Put right, the settings are saved in the droid's instance.
    set(&mut page, "live_instructions", &json!("You are a pirate.\nSay ahoy."));
    set(&mut page, "session_idle_seconds", &json!("60"));
    set(&mut page, "codex_instructions", &json!("Never shut down the computer."));
    set(&mut page, "codex_reasoning_effort", &json!("high"));
    set(&mut page, "camera", &json!(true));
    set(&mut page, "sounds", &json!(false));
    eval(&mut page, "document.getElementById('save').click()");
    until(&mut page, "document.getElementById('status').textContent === 'Saved — applies to your next call'", Duration::from_secs(30));
    assert_eq!(eval(&mut page, "document.getElementById('save').disabled"), true);
    assert_eq!(eval(&mut page, "document.getElementById('live_instructions-error').textContent"), "");
    let config = first_run::droid_config(&th.home).unwrap();
    assert_eq!(config["live_instructions"], "You are a pirate.\nSay ahoy.");
    assert_eq!(config["codex_instructions"], "Never shut down the computer.");
    assert_eq!(config["codex_reasoning_effort"], "high");
    assert_eq!(config["voice_name"], "juniper");
    assert_eq!(config["camera"], true);
    assert_eq!(config["sounds"], false);
    assert_eq!(config["session_idle_seconds"], 60);
    assert_eq!(config["model"], "gpt-test", "the unchanged settings are kept");
    assert_eq!(config["avatar"], "none");

    // Reset to default, and the model back to Codex's: they are unset.
    eval(&mut page, "document.querySelector('[data-reset=live_instructions]').click()");
    set(&mut page, "model", &json!(""));
    eval(&mut page, "document.getElementById('save').click()");
    until(
        &mut page,
        "document.getElementById('status').textContent === 'Saved — applies to your next call' && document.getElementById('save').disabled",
        Duration::from_secs(30),
    );
    let config = first_run::droid_config(&th.home).unwrap();
    assert!(config.get("live_instructions").is_none() && config.get("model").is_none(), "{config:?}");
    assert_eq!(config["codex_instructions"], "Never shut down the computer.");

    // Choose agent… opens the agents picker; Cancel closes the window. The
    // page posts each on its own request, so either may reach the tray first.
    eval(&mut page, "document.getElementById('choose-agent').click()");
    eval(&mut page, "document.getElementById('cancel').click()");
    let deadline = Instant::now() + Duration::from_secs(10);
    loop {
        let commands = tray.commands.lock().unwrap();
        if commands.contains(&SettingsCommand::ChooseAgent) && commands.contains(&SettingsCommand::Close) {
            break;
        }
        assert!(Instant::now() < deadline, "{commands:?}");
        drop(commands);
        std::thread::sleep(POLL);
    }

    drop(page);
    drop(browser);
    drop(server);
}
