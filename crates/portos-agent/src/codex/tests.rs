use std::path::PathBuf;

use portos_jsonrpc::error_codes;
use portos_testkit::workspace_bin;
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

#[tokio::test]
async fn stopped_codex_is_reported() {
    let home = tempfile::tempdir().unwrap();
    let (tx, mut rx) = mpsc::channel(8);
    let brain = CodexBrain::start(&fake(), home.path(), tx).await.unwrap();
    brain.turn("first").await.unwrap();
    brain.stop().await;
    let event = tokio::time::timeout(Duration::from_secs(10), rx.recv()).await.unwrap();
    assert!(matches!(event, Some(BrainEvent::Exited(_))), "{event:?}");
    // The thread exists, so the turn is sent and may have acted.
    let e = brain.turn("hi").await.unwrap_err();
    assert_eq!(e.code, error_codes::OUTCOME_UNKNOWN);
    // A new thread cannot start: nothing was sent.
    brain.new_thread().await;
    let e = brain.turn("hi").await.unwrap_err();
    assert_eq!(reason(&e), Some("CODEX_EXITED"));
}

#[test]
fn transcript_and_login_notes_become_events() {
    assert_eq!(
        brain_event("thread/realtime/transcript/done", &json!({"role": "user", "text": "hi"})),
        Some(BrainEvent::Transcript { role: "user".into(), text: "hi".into() })
    );
    assert_eq!(brain_event("account/login/completed", &json!({"success": false})), Some(BrainEvent::LoginCompleted { success: false }));
    assert_eq!(brain_event("item/started", &json!({})), None);
}
