//! The droid's `generative-ui` surfaces end to end, with fakes: a daemon runs
//! the mock light and the droid (no window) on `portos-fake-codex`, and the
//! droid's avatar page runs in headless Chrome or Edge.
//!
//! - `show-surface` through the local API draws the card on the page;
//!   `get-surface` reads it back; `update-surface` changes what it shows.
//! - A component outside the catalog is refused with a typed error
//!   (`INVALID_PARAMS`, exit 2) and changes nothing. Closing a surface the
//!   droid does not hold is `CONFLICT` (exit 7).
//! - A click on the card's button becomes a brain turn ("Screen action
//!   ..."), and the fake Codex turns the kitchen light off as it says.
//! - `close-surface` takes the card away.
//! - Asked by text to show a card, the brain draws it with its
//!   `show_surface` tool.
//!
//! With no browser, the test fails in CI (`CI` set) and is skipped
//! elsewhere. Needs `cargo build --workspace` first.

#![allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]

use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::{Duration, Instant};

use portos_testkit::browser::{self, Browser, Cdp};
use portos_testkit::{TestHome, workspace_bin};
use serde_json::{Value, json};

const PORTOS: &str = env!("CARGO_BIN_EXE_portos");
const TARGET: &str = "agent/assistant";
const BASIC: &str = "https://a2ui.org/specification/v1_0/catalogs/basic/catalog.json";

fn portos(home: &Path) -> Command {
    let mut c = Command::new(PORTOS);
    c.arg("--home").arg(home).env("PORTOS_LOG", "warn");
    c
}

fn run(home: &Path, args: &[&str]) -> Output {
    portos(home).args(args).stdin(Stdio::null()).output().unwrap()
}

fn text(o: &Output) -> String {
    format!("{}{}", String::from_utf8_lossy(&o.stdout), String::from_utf8_lossy(&o.stderr))
}

struct Kill(Child);

impl Drop for Kill {
    fn drop(&mut self) {
        let _ = self.0.kill();
        let _ = self.0.wait();
    }
}

fn wait_for<T>(within: Duration, what: &str, mut check: impl FnMut() -> Option<T>) -> T {
    let deadline = Instant::now() + within;
    loop {
        if let Some(v) = check() {
            return v;
        }
        assert!(Instant::now() < deadline, "timed out waiting for {what}");
        std::thread::sleep(Duration::from_millis(100));
    }
}

/// A home with the mock light (`kitchen`, on) and the droid on the fake
/// Codex: no window, no voice, no wake word.
fn home_with_droid() -> TestHome {
    let th = TestHome::new();
    th.install_mock_light(&workspace_bin("portos-mock-light-worker"));
    th.add_mock_instance("lights", "");
    let rel = th.path().join("agent-release");
    std::fs::create_dir_all(rel.join("bin")).unwrap();
    let src = Path::new(env!("CARGO_MANIFEST_DIR")).join("../portos-agent/plugin");
    for f in ["plugin.toml", "config.schema.json"] {
        std::fs::copy(src.join(f), rel.join(f)).unwrap();
    }
    let exe = format!("portos-agent-worker{}", std::env::consts::EXE_SUFFIX);
    std::fs::copy(workspace_bin("portos-agent-worker"), rel.join("bin").join(exe)).unwrap();
    let o = run(th.path(), &["plugin", "install", "--from", rel.to_str().unwrap()]);
    assert!(o.status.success(), "{}", text(&o));
    let q = |p: &Path| toml::Value::String(p.display().to_string()).to_string();
    let body = format!(
        "schema_version = 1\n[instance]\nid = \"agent\"\nplugin = \"agent\"\nversion = \"0.1.0\"\n[config]\navatar = \"none\"\n\
         voice = \"off\"\nwake_engine = \"off\"\ncodex_path = {}\nportos_path = {}\n",
        q(&workspace_bin("portos-fake-codex")),
        q(Path::new(PORTOS)),
    );
    std::fs::write(th.home.instances_dir().join("agent.toml"), body).unwrap();
    th
}

fn start_daemon(home: &Path) -> Kill {
    let log = std::fs::File::create(home.join("daemon.log")).unwrap();
    let child =
        portos(home).arg("daemon").env("PORTOS_LOG", "info").stdin(Stdio::null()).stdout(Stdio::null()).stderr(log).spawn().unwrap();
    let d = Kill(child);
    wait_for(Duration::from_secs(60), "the daemon", || {
        let o = run(home, &["--no-ephemeral", "--json", "status"]);
        let v: Value = serde_json::from_slice(&o.stdout).ok()?;
        (v["starting"] == false && v["instances"]["ready"] == v["instances"]["configured"]).then_some(())
    });
    d
}

fn state(home: &Path) -> Value {
    let o = run(home, &["--no-ephemeral", "--json", "devices", "show", TARGET]);
    serde_json::from_slice::<Value>(&o.stdout).map_or(Value::Null, |v| v["attributes"]["state"].clone())
}

fn light(home: &Path) -> String {
    let o = run(home, &["--no-ephemeral", "devices", "show", "lights/kitchen"]);
    String::from_utf8_lossy(&o.stdout).trim().to_owned()
}

/// A `generative-ui` message to the droid through the local API.
fn surface(home: &Path, message: &str, body: &Value) -> Output {
    run(home, &["--no-ephemeral", "--json", "devices", "control", TARGET, "generative-ui", message, "--body", &body.to_string()])
}

/// The kitchen light's card: its status, bound to the data model, and a
/// button whose context names the `control` call it stands for.
fn kitchen_card() -> Value {
    json!({"surfaceId": "kitchen", "a2ui": [
        {"version": "1.0", "createSurface": {"surfaceId": "kitchen", "catalogId": BASIC}},
        {"version": "1.0", "updateComponents": {"surfaceId": "kitchen", "components": [
            {"id": "root", "component": "Card", "child": "body"},
            {"id": "body", "component": "Column", "children": ["title", "status", "off"]},
            {"id": "title", "component": "Text", "text": "## Kitchen light"},
            {"id": "status", "component": "Text", "text": {"@path": "/light/status"}},
            {"id": "off", "component": "Button", "variant": "primary", "child": "off-label",
                "action": {"event": {"name": "turn-off", "context": {"device": "kitchen", "message": "power/turn-off"}}}},
            {"id": "off-label", "component": "Text", "text": "Turn off"},
        ]}},
        {"version": "1.0", "updateDataModel": {"surfaceId": "kitchen", "path": "/light", "value": {"status": "On"}}},
    ]})
}

/// The text of component `id` on the page's open surface panel, if shown.
fn shown(page: &mut Cdp, id: &str) -> Option<String> {
    let js = format!("document.querySelector('#a2ui:not([hidden]) [data-a2ui-id=\"{id}\"]')?.textContent ?? null");
    page.eval(&js).ok()?.as_str().map(str::to_owned)
}

#[test]
#[allow(clippy::too_many_lines)] // one story, read top to bottom
fn surfaces_show_update_click_and_close() {
    let Some(exe) = browser::find_or_skip("surfaces_show_update_click_and_close") else { return };
    let th = home_with_droid();
    let h = th.path();
    let _daemon = start_daemon(h);
    wait_for(Duration::from_secs(30), "the droid", || (state(h) == "idle").then_some(()));
    assert_eq!(light(h), "power = on");

    let url = std::fs::read_to_string(th.home.instance_data_dir("agent").join("avatar-url")).unwrap();
    let browser = Browser::launch(&exe, &h.join("browser-profile"), &h.join("browser.log"), &[]);
    let mut page = browser.page();
    page.open_with("", url.trim()).unwrap();
    wait_for(Duration::from_secs(20), "the page's surface panel", || {
        page.eval("!!document.getElementById('a2ui')").ok()?.as_bool()?.then_some(())
    });

    // The route offers the interface.
    let o = run(h, &["--no-ephemeral", "--json", "devices", "list", "--interface", "generative-ui"]);
    assert!(o.status.success() && text(&o).contains("assistant"), "{}", text(&o));

    // Show: the card is drawn.
    let o = surface(h, "show-surface", &kitchen_card());
    assert!(o.status.success(), "{}", text(&o));
    let title = wait_for(Duration::from_secs(20), "the card", || shown(&mut page, "title"));
    assert_eq!(title, "Kitchen light");
    assert_eq!(shown(&mut page, "status").as_deref(), Some("On"));
    assert_eq!(shown(&mut page, "off").as_deref(), Some("Turn off"));
    assert_eq!(page.eval("document.querySelectorAll('#a2ui script, #a2ui iframe').length").unwrap(), json!(0));

    // Read back.
    let o = surface(h, "get-surface", &json!({}));
    assert!(o.status.success(), "{}", text(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let got = &v["response"]["body"];
    assert_eq!(v["response"]["header"]["name"], "get-surface-response", "{v}");
    assert_eq!((got["surfaceId"].as_str(), got["sequence"].as_u64(), got["visible"].as_bool()), (Some("kitchen"), Some(1), Some(true)));
    assert_eq!(got["dataModel"], json!({"light": {"status": "On"}}));
    assert_eq!(got["display"]["viewingDistance"], "TEN_FOOT");
    let o = surface(h, "get-components", &json!({}));
    assert!(o.status.success(), "{}", text(&o));
    let v: Value = serde_json::from_slice(&o.stdout).unwrap();
    let names: Vec<&str> = v["response"]["body"]["components"].as_array().unwrap().iter().filter_map(|c| c["name"].as_str()).collect();
    assert!(names.contains(&"Button") && names.contains(&"Text"), "{names:?}");

    // Update: what the card shows changes.
    let dim = json!({"surfaceId": "kitchen", "a2ui": [
        {"version": "1.0", "updateDataModel": {"surfaceId": "kitchen", "path": "/light/status", "value": "Dimmed"}},
    ]});
    let o = surface(h, "update-surface", &dim);
    assert!(o.status.success(), "{}", text(&o));
    wait_for(Duration::from_secs(10), "the update", || (shown(&mut page, "status")? == "Dimmed").then_some(()));

    // A component outside the catalog: a typed error, and nothing changes.
    let bad = json!({"surfaceId": "kitchen", "a2ui": [
        {"version": "1.0", "updateComponents": {"surfaceId": "kitchen", "components": [
            {"id": "status", "component": "TextField", "label": "Name"},
        ]}},
    ]});
    let o = surface(h, "update-surface", &bad);
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert!(text(&o).contains("TextField is not supported"), "{}", text(&o));
    let o = surface(h, "show-surface", &json!({"surfaceId": "x", "a2ui": [{"version": "1.0", "deleteSurface": {"surfaceId": "x"}}]}));
    assert_eq!(o.status.code(), Some(2), "{}", text(&o));
    assert_eq!(shown(&mut page, "status").as_deref(), Some("Dimmed"));

    // A click: a brain turn, which turns the light off as the button says.
    page.eval("document.querySelector('#a2ui [data-a2ui-id=\"off\"]').click(), true").unwrap();
    wait_for(Duration::from_secs(30), "the light to go off", || (light(h) == "power = off").then_some(()));
    let turns = std::fs::read_to_string(th.home.instance_data_dir("agent").join("codex/turns.log")).unwrap();
    let click = turns.lines().find(|l| l.starts_with("Screen action")).expect("the click's turn");
    assert!(click.starts_with("Screen action turn-off on surface kitchen. Context: "), "{click}");
    assert!(click.contains(r#""device":"kitchen""#) && click.contains(r#""status":"Dimmed""#), "{click}");

    // Close: the card goes.
    let o = surface(h, "close-surface", &json!({"surfaceId": "kitchen"}));
    assert!(o.status.success(), "{}", text(&o));
    wait_for(Duration::from_secs(10), "the card to go", || {
        page.eval("document.getElementById('a2ui').hidden").ok()?.as_bool()?.then_some(())
    });
    let o = surface(h, "close-surface", &json!({"surfaceId": "kitchen"}));
    assert_eq!(o.status.code(), Some(7), "{}", text(&o));

    // Asked by text, the brain shows the card itself.
    wait_for(Duration::from_secs(20), "the click's turn to end", || (state(h) != "thinking").then_some(()));
    let o = run(
        h,
        &[
            "--no-ephemeral",
            "devices",
            "control",
            TARGET,
            "assistant-session",
            "start-session",
            "--body",
            &json!({"initialText": "show me a card with the kitchen light status and a button to turn it off"}).to_string(),
        ],
    );
    assert!(o.status.success(), "{}", text(&o));
    let title = wait_for(Duration::from_secs(20), "the brain's card", || shown(&mut page, "title"));
    assert_eq!(title, "Kitchen light");
    let threads = std::fs::read_to_string(th.home.instance_data_dir("agent").join("codex/threads.log")).unwrap();
    assert!(threads.lines().all(|l| l.ends_with("tools: show_surface,update_surface,close_surface,gesture")), "{threads}");
}
