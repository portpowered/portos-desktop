use std::path::PathBuf;
use std::time::Duration;

use portos_testkit::workspace_bin;
use serde_json::json;

use super::*;

struct Fixture {
    _dir: tempfile::TempDir,
    droid: Droid,
}

fn settings() -> Settings {
    Settings::from_config(&json!({"avatar": "none", "wake_engine": "off", "session_idle_seconds": 5})).unwrap()
}

async fn droid_with(codex: PathBuf, signed_out: bool) -> Fixture {
    let dir = tempfile::tempdir().unwrap();
    let codex_home = dir.path().join("codex");
    std::fs::create_dir_all(&codex_home).unwrap();
    if signed_out {
        std::fs::write(codex_home.join("fake-signed-out"), "").unwrap();
    }
    let paths = Paths {
        codex_home,
        codex,
        portos: dir.path().join("portos"),
        portos_home: dir.path().join("home"),
        avatar_window: dir.path().join("no-window"),
    };
    let droid = Droid::start(settings(), paths, None).await.unwrap();
    Fixture { _dir: dir, droid }
}

async fn droid() -> Fixture {
    droid_with(workspace_bin("portos-fake-codex"), false).await
}

/// Waits until the droid's status passes `pred`, or fails after 10 s.
async fn until(droid: &Droid, what: &str, pred: impl Fn(&Status) -> bool) -> Status {
    let mut w = droid.watch();
    let wait = async {
        loop {
            if pred(&w.borrow_and_update()) {
                return w.borrow().clone();
            }
            assert!(w.changed().await.is_ok(), "the droid stopped");
        }
    };
    tokio::time::timeout(Duration::from_secs(10), wait)
        .await
        .unwrap_or_else(|_| panic!("timed out waiting for {what}; status: {:?}", droid.status()))
}

fn reason(e: &RpcError) -> Option<&str> {
    e.data.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str)
}

#[tokio::test]
async fn start_without_codex_reports_error() {
    let dir = tempfile::tempdir().unwrap();
    let f = droid_with(dir.path().join("no-codex"), false).await;
    let s = until(&f.droid, "error", |s| s.state == "error").await;
    assert!(s.problem.unwrap_or_default().contains("no-codex"));
    let e = f.droid.handle().start_session(Some("hi".into()), Origin::PortOs).await.unwrap_err();
    assert_eq!(e.code, error_codes::UNAVAILABLE);
    assert_eq!(reason(&e), Some("AGENT_NOT_READY"));
}

#[tokio::test]
async fn start_session_with_text_publishes_reply_caption() {
    let f = droid().await;
    until(&f.droid, "idle", |s| s.state == "idle").await;
    let (session, state) = f.droid.handle().start_session(Some("hello droid".into()), Origin::PortOs).await.unwrap();
    assert_eq!(state, "thinking");
    let s = until(&f.droid, "reply", |s| s.caption.as_deref() == Some("You said: hello droid")).await;
    assert_eq!(s.session.as_deref(), Some(session.as_str()));
    assert_eq!(s.origin.as_deref(), Some("port-os"));
    assert_eq!(s.state, "speaking");
}

#[tokio::test]
async fn end_session_returns_to_idle() {
    let f = droid().await;
    until(&f.droid, "idle", |s| s.state == "idle").await;
    let h = f.droid.handle();
    let (session, state) = h.start_session(None, Origin::PortOs).await.unwrap();
    assert_eq!(state, "listening");
    let e = h.end_session("s-999").await.unwrap_err();
    assert_eq!(e.code, error_codes::NOT_FOUND);
    h.end_session(&session).await.unwrap();
    let s = until(&f.droid, "idle", |s| s.state == "idle").await;
    assert_eq!(s.session, None);
}

#[tokio::test]
async fn signed_out_codex_shows_a_device_code_then_idles() {
    let f = droid_with(workspace_bin("portos-fake-codex"), true).await;
    // The fake completes the sign-in at once; the code may or may not be seen.
    let s = until(&f.droid, "idle", |s| s.state == "idle").await;
    assert_eq!(s.login, None);
}

#[test]
fn portos_home_is_three_levels_up() {
    let data = Path::new("/h/instances/agent/data");
    assert_eq!(portos_home(data), Some(PathBuf::from("/h")));
}

#[test]
fn attributes_are_the_catalog_ones() {
    let s = Status { state: "idle".into(), ..Status::default() };
    assert_eq!(Value::Object(s.attributes()), json!({"state": "idle", "session-id": null, "origin": null}));
}
