use std::path::{Path, PathBuf};

use portos_jsonrpc::error_codes;
use portos_testkit::workspace_bin;
use serde_json::json;
use tokio::sync::mpsc;

use super::*;
use crate::settings::Voice;

fn fake() -> PathBuf {
    workspace_bin("portos-fake-codex")
}

fn reason(e: &RpcError) -> Option<&str> {
    e.data.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str)
}

#[tokio::test]
async fn start_without_codex_reports_error() {
    let home = tempfile::tempdir().unwrap();
    let (tx, _rx) = mpsc::channel(8);
    let Err(e) = CodexBrain::start(&home.path().join("no-codex"), home.path(), tx).await else { panic!("started") };
    assert_eq!(e.code, error_codes::UNAVAILABLE);
    assert_eq!(reason(&e), Some("CODEX_NOT_FOUND"));
}

#[tokio::test]
async fn turn_returns_the_final_message() {
    let home = tempfile::tempdir().unwrap();
    let (tx, _rx) = mpsc::channel(8);
    let brain = CodexBrain::start(&fake(), home.path(), tx).await.unwrap();
    assert!(brain.signed_in().await.unwrap());
    assert_eq!(brain.turn("hello there").await.unwrap(), "You said: hello there");
    assert_eq!(brain.turn("again").await.unwrap(), "You said: again");
    let log = std::fs::read_to_string(home.path().join("turns.log")).unwrap();
    assert_eq!(log.lines().collect::<Vec<_>>(), ["hello there", "again"]);
    brain.stop().await;
}

#[tokio::test]
async fn signed_out_codex_offers_a_device_code() {
    let home = tempfile::tempdir().unwrap();
    std::fs::write(home.path().join("fake-signed-out"), "").unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    let brain = CodexBrain::start(&fake(), home.path(), tx).await.unwrap();
    assert!(!brain.signed_in().await.unwrap());
    let login = brain.login().await.unwrap();
    assert_eq!(login, Login { url: "https://auth.example.test/device".into(), code: "FAKE-CODE".into() });
    let event = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap();
    assert_eq!(event, Some(BrainEvent::LoginCompleted { success: true }));
    assert!(brain.signed_in().await.unwrap());
    brain.stop().await;
}

#[tokio::test]
async fn call_returns_the_sdp_answer_and_close_is_reported() {
    let home = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    let brain = CodexBrain::start(&fake(), home.path(), tx).await.unwrap();
    assert_eq!(brain.call("v=0 offer", Voice::Live).await.unwrap(), "v=0 fake-answer");
    brain.end_call().await;
    let event = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap();
    assert_eq!(event, Some(BrainEvent::CallClosed));
    brain.stop().await;
}

/// Waits until `turns.log` in `home` has the line `line`, or fails after 10 s.
async fn logged(home: &Path, line: &str) {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(10);
    loop {
        let log = std::fs::read_to_string(home.join("turns.log")).unwrap_or_default();
        if log.lines().any(|l| l == line) {
            return;
        }
        assert!(tokio::time::Instant::now() < deadline, "turns.log has no {line:?}: {log:?}");
        tokio::time::sleep(Duration::from_millis(20)).await;
    }
}

#[tokio::test]
async fn hanging_up_stops_a_running_turn() {
    let home = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    let brain = std::sync::Arc::new(CodexBrain::start(&fake(), home.path(), tx).await.unwrap());
    assert_eq!(brain.call("v=0 offer", Voice::Live).await.unwrap(), "v=0 fake-answer");
    let turn = tokio::spawn({
        let brain = brain.clone();
        async move { brain.turn("hold this").await }
    });
    logged(home.path(), "hold this").await;
    // The hang-up does not wait for the turn: it stops it.
    tokio::time::timeout(Duration::from_secs(10), brain.end_call()).await.unwrap();
    let e = turn.await.unwrap().unwrap_err();
    assert_eq!(e.code, error_codes::OUTCOME_UNKNOWN);
    assert_eq!(reason(&e), Some(TURN_CANCELLED));
    let event = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap();
    assert_eq!(event, Some(BrainEvent::CallClosed));
    logged(home.path(), "interrupted turn-1").await;
    // Codex is still there for the next turn.
    assert_eq!(brain.turn("again").await.unwrap(), "You said: again");
    brain.stop().await;
}

#[tokio::test]
async fn stopped_codex_is_reported() {
    let home = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    let brain = CodexBrain::start(&fake(), home.path(), tx).await.unwrap();
    brain.turn("first").await.unwrap();
    brain.stop().await;
    let event = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap();
    assert!(matches!(event, Some(BrainEvent::Exited(_))), "{event:?}");
    // Nothing is sent to a Codex that has exited, so nothing was done.
    let e = brain.turn("hi").await.unwrap_err();
    assert_eq!(reason(&e), Some("CODEX_EXITED"));
    // A new thread cannot start: nothing was sent.
    brain.new_thread().await;
    let e = brain.turn("hi").await.unwrap_err();
    assert_eq!(reason(&e), Some("CODEX_EXITED"));
}

fn note(raw: Value) -> Option<BrainEvent> {
    brain_event(&codex_jsonrpc::decode_value::<codex_jsonrpc::Codex>(raw).unwrap())
}

#[test]
fn transcript_and_login_notes_become_events() {
    assert_eq!(
        note(json!({"method": "thread/realtime/transcript/done", "params": {"threadId": "t", "role": "user", "text": "hi"}})),
        Some(BrainEvent::Transcript { role: "user".into(), text: "hi".into() })
    );
    assert_eq!(
        note(json!({"method": "account/login/completed", "params": {"success": false}})),
        Some(BrainEvent::LoginCompleted { success: false })
    );
    assert_eq!(note(json!({"method": "thread/realtime/closed", "params": {"threadId": "t"}})), Some(BrainEvent::CallClosed));
    assert_eq!(note(json!({"method": "item/started", "params": {}})), None);
}
