//! The droid's brain: a `codex app-server` child process with its own
//! `CODEX_HOME` ([`home`]). Text turns run as Codex turns; a voice call is
//! Codex's realtime call (GPT-Live), whose WebRTC media the avatar page
//! holds, as Echo's bridge holds it on the Echo.

pub mod home;
mod rpc;

use std::path::{Path, PathBuf};
use std::process::Stdio;
use std::sync::Mutex;
use std::time::Duration;

use portos_jsonrpc::{RpcError, error_codes};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, BufReader};
use tokio::process::{Child, Command};
use tokio::sync::{broadcast, mpsc};

use crate::settings::{Voice, typed};
use rpc::Rpc;

const START_TIMEOUT: Duration = Duration::from_secs(30);
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// Agent turns can run tools for a long time (a build, a hand-off).
const TURN_TIMEOUT: Duration = Duration::from_mins(15);

/// What Codex tells the droid between calls.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum BrainEvent {
    /// A line of the voice call's transcript, by `role` (`user`, `assistant`).
    Transcript {
        role: String,
        text: String,
    },
    CallClosed,
    LoginCompleted {
        success: bool,
    },
    /// Codex exited; the reason.
    Exited(String),
}

/// A `ChatGPT` device-code sign-in in progress.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Login {
    pub url: String,
    pub code: String,
}

pub struct CodexBrain {
    rpc: Rpc,
    child: Mutex<Option<Child>>,
    thread: tokio::sync::Mutex<Option<String>>,
    cwd: PathBuf,
}

fn not_found(program: &Path, why: &str) -> RpcError {
    typed(error_codes::UNAVAILABLE, "CODEX_NOT_FOUND", format!("cannot start Codex at {}: {why}", program.display()))
}

/// The user's home directory: where the droid's shell commands start.
fn user_home() -> PathBuf {
    std::env::var_os(if cfg!(windows) { "USERPROFILE" } else { "HOME" }).map_or_else(|| PathBuf::from("."), PathBuf::from)
}

impl CodexBrain {
    /// Starts `program app-server` with `CODEX_HOME=codex_home` and
    /// initializes it. Events go to `events` until Codex exits.
    pub async fn start(program: &Path, codex_home: &Path, events: mpsc::Sender<BrainEvent>) -> Result<CodexBrain, RpcError> {
        if !program.is_file() {
            return Err(not_found(program, "no such file"));
        }
        let mut cmd = Command::new(program);
        cmd.arg("app-server")
            .env("CODEX_HOME", codex_home)
            .current_dir(user_home())
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .stderr(Stdio::piped())
            .kill_on_drop(true);
        #[cfg(windows)]
        {
            const CREATE_NO_WINDOW: u32 = 0x0800_0000;
            cmd.creation_flags(CREATE_NO_WINDOW);
        }
        let mut child = cmd.spawn().map_err(|e| not_found(program, &e.to_string()))?;
        let (Some(stdin), Some(stdout)) = (child.stdin.take(), child.stdout.take()) else {
            return Err(not_found(program, "no stdio"));
        };
        if let Some(stderr) = child.stderr.take() {
            tokio::spawn(async move {
                let mut lines = BufReader::new(stderr).lines();
                while let Ok(Some(line)) = lines.next_line().await {
                    eprintln!("codex: {line}");
                }
            });
        }
        let (rpc, closed) = Rpc::spawn(stdout, stdin);
        let mut notes = rpc.subscribe();
        let tx = events.clone();
        tokio::spawn(async move {
            loop {
                match notes.recv().await {
                    Ok((method, params)) => {
                        // The call's lifecycle, for the daemon log; never
                        // the params, which can name the account.
                        if method.starts_with("thread/realtime/") && !method.contains("delta") {
                            let role = params.get("role").and_then(Value::as_str).unwrap_or_default();
                            eprintln!("codex note: {method} {role}");
                        }
                        if let Some(event) = brain_event(&method, &params) {
                            let _ = tx.send(event).await;
                        }
                    }
                    Err(broadcast::error::RecvError::Lagged(_)) => {}
                    Err(broadcast::error::RecvError::Closed) => break,
                }
            }
        });
        tokio::spawn(async move {
            let _ = closed.await;
            let _ = events.send(BrainEvent::Exited("codex app-server closed its output".into())).await;
        });
        let brain = CodexBrain { rpc, child: Mutex::new(Some(child)), thread: tokio::sync::Mutex::new(None), cwd: user_home() };
        let init = json!({
            "clientInfo": {"name": "portos_agent", "title": "Port OS agent", "version": env!("CARGO_PKG_VERSION")},
            "capabilities": {"experimentalApi": true}
        });
        brain.rpc.request("initialize", init, START_TIMEOUT).await?;
        brain.rpc.notify("initialized", json!({})).await;
        Ok(brain)
    }

    /// Whether Codex has a signed-in account.
    pub async fn signed_in(&self) -> Result<bool, RpcError> {
        let r = self.rpc.request("account/read", json!({"refreshToken": false}), START_TIMEOUT).await?;
        Ok(r.get("account").is_some_and(|a| !a.is_null()))
    }

    /// Starts a `ChatGPT` device-code sign-in; `LoginCompleted` follows.
    pub async fn login(&self) -> Result<Login, RpcError> {
        let r = self.rpc.request("account/login/start", json!({"type": "chatgptDeviceCode"}), START_TIMEOUT).await?;
        match (r.get("verificationUrl").and_then(Value::as_str), r.get("userCode").and_then(Value::as_str)) {
            (Some(url), Some(code)) => Ok(Login { url: url.to_owned(), code: code.to_owned() }),
            _ => Err(typed(error_codes::INTERNAL_ERROR, "CODEX_LOGIN_UNEXPECTED", format!("unexpected sign-in reply: {r}"))),
        }
    }

    /// Forgets the conversation: the next turn or call starts a new thread.
    pub async fn new_thread(&self) {
        *self.thread.lock().await = None;
    }

    async fn thread(&self) -> Result<String, RpcError> {
        let mut slot = self.thread.lock().await;
        if let Some(id) = slot.as_ref() {
            return Ok(id.clone());
        }
        let r = self.rpc.request("thread/start", json!({"ephemeral": true, "cwd": self.cwd}), START_TIMEOUT).await?;
        let id = r
            .pointer("/thread/id")
            .and_then(Value::as_str)
            .ok_or_else(|| typed(error_codes::INTERNAL_ERROR, "CODEX_THREAD_UNEXPECTED", format!("unexpected thread/start reply: {r}")))?
            .to_owned();
        *slot = Some(id.clone());
        Ok(id)
    }

    /// Runs one agent turn and returns its final message.
    pub async fn turn(&self, text: &str) -> Result<String, RpcError> {
        let thread = self.thread().await?;
        let mut notes = self.rpc.subscribe();
        self.rpc
            .request("turn/start", json!({"threadId": thread, "input": [{"type": "text", "text": text}]}), START_TIMEOUT)
            .await
            .map_err(outcome_unknown)?;
        let wait = async {
            let mut deltas = String::new();
            let mut last: Option<String> = None;
            loop {
                let (method, params) = match notes.recv().await {
                    Ok(note) => note,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => {
                        return Err(outcome_unknown(RpcError::new(error_codes::UNAVAILABLE, "codex closed")));
                    }
                };
                if params.get("threadId").and_then(Value::as_str) != Some(thread.as_str()) {
                    continue;
                }
                match method.as_str() {
                    "item/agentMessage/delta" => deltas.push_str(params.get("delta").and_then(Value::as_str).unwrap_or_default()),
                    "item/completed" if params.pointer("/item/type").and_then(Value::as_str) == Some("agentMessage") => {
                        last = params.pointer("/item/text").and_then(Value::as_str).map(str::to_owned);
                    }
                    "turn/completed" => {
                        if params.pointer("/turn/status").and_then(Value::as_str) == Some("failed") {
                            let why = params.pointer("/turn/error/message").and_then(Value::as_str).unwrap_or("the turn failed");
                            return Err(typed(error_codes::OUTCOME_UNKNOWN, "TURN_FAILED", why));
                        }
                        return Ok(last.unwrap_or(deltas));
                    }
                    _ => {}
                }
            }
        };
        tokio::time::timeout(TURN_TIMEOUT, wait)
            .await
            .map_err(|_| typed(error_codes::OUTCOME_UNKNOWN, "TURN_TIMEOUT", "the agent turn did not finish in time"))?
    }

    /// Starts a realtime call with the page's SDP offer; returns the answer.
    pub async fn call(&self, offer: &str, voice: Voice) -> Result<String, RpcError> {
        let thread = self.thread().await?;
        let mut params = json!({
            "threadId": thread,
            "outputModality": "audio",
            "transport": {"type": "webrtc", "sdp": offer},
            "version": "v3",
            "includeStartupContext": false,
            "clientManagedHandoffs": false,
        });
        if voice == Voice::Realtime {
            // The Realtime API on the Platform route: Echo's patch 0005.
            params["version"] = json!("v2");
            params["model"] = json!("gpt-realtime-2.1");
            params["voice"] = json!("marin");
            params["reasoningEffort"] = json!("low");
        }
        let mut notes = self.rpc.subscribe();
        self.rpc.request("thread/realtime/start", params, CALL_TIMEOUT).await?;
        let wait = async {
            loop {
                let (method, params) = match notes.recv().await {
                    Ok(note) => note,
                    Err(broadcast::error::RecvError::Lagged(_)) => continue,
                    Err(broadcast::error::RecvError::Closed) => return Err(RpcError::new(error_codes::UNAVAILABLE, "codex closed")),
                };
                if params.get("threadId").and_then(Value::as_str) != Some(thread.as_str()) {
                    continue;
                }
                match method.as_str() {
                    "thread/realtime/sdp" => {
                        if let Some(sdp) = params.get("sdp").and_then(Value::as_str) {
                            return Ok(sdp.to_owned());
                        }
                    }
                    "thread/realtime/error" | "thread/realtime/closed" => {
                        let why = params.get("message").and_then(Value::as_str).unwrap_or("the call was refused");
                        return Err(typed(error_codes::UNAVAILABLE, "CALL_FAILED", why));
                    }
                    _ => {}
                }
            }
        };
        tokio::time::timeout(CALL_TIMEOUT, wait)
            .await
            .map_err(|_| typed(error_codes::TIMEOUT, "CALL_TIMEOUT", "Codex did not answer the call in time"))?
    }

    /// Ends the voice call, if one is up.
    pub async fn end_call(&self) {
        if let Some(thread) = self.thread.lock().await.clone() {
            let _ = self.rpc.request("thread/realtime/stop", json!({"threadId": thread}), CALL_TIMEOUT).await;
        }
    }

    /// Stops Codex.
    pub async fn stop(&self) {
        let child = self.child.lock().ok().and_then(|mut c| c.take());
        if let Some(mut child) = child {
            let _ = child.start_kill();
            let _ = tokio::time::timeout(Duration::from_secs(5), child.wait()).await;
        }
    }
}

/// A sent turn that failed may still have acted.
fn outcome_unknown(e: RpcError) -> RpcError {
    if e.code == error_codes::UNAVAILABLE || e.code == error_codes::TIMEOUT {
        typed(error_codes::OUTCOME_UNKNOWN, "CODEX_LOST", format!("{}; the agent may or may not have acted", e.message))
    } else {
        e
    }
}

fn brain_event(method: &str, params: &Value) -> Option<BrainEvent> {
    match method {
        "thread/realtime/transcript/done" => Some(BrainEvent::Transcript {
            role: params.get("role").and_then(Value::as_str).unwrap_or("assistant").to_owned(),
            text: params.get("text").and_then(Value::as_str).unwrap_or_default().to_owned(),
        }),
        "thread/realtime/closed" => Some(BrainEvent::CallClosed),
        "account/login/completed" => {
            Some(BrainEvent::LoginCompleted { success: params.get("success").and_then(Value::as_bool) == Some(true) })
        }
        _ => None,
    }
}

#[cfg(test)]
mod tests;
