//! Codex app-server's wire: newline-delimited JSON-RPC without the
//! `"jsonrpc"` member (so not `portos-jsonrpc`, which requires it).
//! Requests the server makes of us are refused: the droid registers no
//! client-side tools and, unattended, gets no approval requests.

use std::collections::HashMap;
use std::sync::atomic::{AtomicBool, AtomicI64, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portos_jsonrpc::{RpcError, error_codes};
use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};
use tokio::sync::{broadcast, mpsc, oneshot};

/// The longest line read from Codex.
const MAX_LINE: usize = 16 * 1024 * 1024;

type Pending = Arc<Mutex<HashMap<i64, oneshot::Sender<Result<Value, RpcError>>>>>;

/// A notification from Codex: method and params.
pub type Note = (String, Value);

#[derive(Clone)]
pub struct Rpc {
    out: mpsc::Sender<String>,
    pending: Pending,
    next: Arc<AtomicI64>,
    /// Set when Codex closes its output, before the pending requests fail.
    closed: Arc<AtomicBool>,
    notes: broadcast::Sender<Note>,
}

fn lost() -> RpcError {
    RpcError::new(error_codes::UNAVAILABLE, "codex app-server closed").with_data("reason", json!("CODEX_EXITED"))
}

impl Rpc {
    /// Starts the reader and writer tasks. The returned receiver closes when
    /// Codex closes its output.
    pub fn spawn<R, W>(reader: R, mut writer: W) -> (Rpc, oneshot::Receiver<()>)
    where
        R: AsyncRead + Unpin + Send + 'static,
        W: AsyncWrite + Unpin + Send + 'static,
    {
        let (out, mut out_rx) = mpsc::channel::<String>(256);
        let (notes, _) = broadcast::channel(1024);
        let pending: Pending = Arc::default();
        let rpc = Rpc { out, pending: Arc::clone(&pending), next: Arc::new(AtomicI64::new(1)), closed: Arc::default(), notes };
        tokio::spawn(async move {
            while let Some(line) = out_rx.recv().await {
                if writer.write_all(line.as_bytes()).await.is_err() || writer.write_all(b"\n").await.is_err() {
                    break;
                }
                if writer.flush().await.is_err() {
                    break;
                }
            }
        });
        let (closed_tx, closed) = oneshot::channel();
        let me = rpc.clone();
        tokio::spawn(async move {
            let mut lines = BufReader::new(reader);
            let mut line = String::new();
            loop {
                line.clear();
                match lines.read_line(&mut line).await {
                    Ok(0) | Err(_) => break,
                    Ok(n) if n > MAX_LINE => break,
                    Ok(_) => me.incoming(line.trim()).await,
                }
            }
            me.closed.store(true, Ordering::SeqCst);
            let waiting: Vec<_> = me.pending.lock().map_or_else(|_| Vec::new(), |mut p| p.drain().map(|(_, tx)| tx).collect());
            for tx in waiting {
                let _ = tx.send(Err(lost()));
            }
            let _ = closed_tx.send(());
        });
        (rpc, closed)
    }

    async fn incoming(&self, line: &str) {
        let Ok(Value::Object(msg)) = serde_json::from_str::<Value>(line) else {
            return;
        };
        let id = msg.get("id").cloned();
        match (msg.get("method").and_then(Value::as_str), id) {
            // A request from Codex: refused.
            (Some(method), Some(id)) => {
                let reply =
                    json!({"id": id, "error": {"code": error_codes::METHOD_NOT_FOUND, "message": format!("not handled: {method}")}});
                let _ = self.out.send(reply.to_string()).await;
            }
            (Some(method), None) => {
                let _ = self.notes.send((method.to_owned(), msg.get("params").cloned().unwrap_or(Value::Null)));
            }
            (None, Some(id)) => {
                let Some(id) = id.as_i64() else { return };
                let tx = self.pending.lock().ok().and_then(|mut p| p.remove(&id));
                if let Some(tx) = tx {
                    let result = match msg.get("error") {
                        Some(e) => Err(serde_json::from_value::<RpcError>(e.clone())
                            .unwrap_or_else(|_| RpcError::new(error_codes::INTERNAL_ERROR, e.to_string()))),
                        None => Ok(msg.get("result").cloned().unwrap_or(Value::Null)),
                    };
                    let _ = tx.send(result);
                }
            }
            (None, None) => {}
        }
    }

    /// Subscribes to notifications from now on.
    pub fn subscribe(&self) -> broadcast::Receiver<Note> {
        self.notes.subscribe()
    }

    /// Sends a request and waits for its result.
    pub async fn request(&self, method: &str, params: Value, timeout: Duration) -> Result<Value, RpcError> {
        let id = self.next.fetch_add(1, Ordering::Relaxed);
        let (tx, rx) = oneshot::channel();
        if let Ok(mut p) = self.pending.lock() {
            p.insert(id, tx);
        }
        // Checked after the insert: the reader sets `closed` before it fails
        // what is pending, so a request is either failed there or here.
        if self.closed.load(Ordering::SeqCst) {
            if let Ok(mut p) = self.pending.lock() {
                p.remove(&id);
            }
            return Err(lost());
        }
        let line = json!({"id": id, "method": method, "params": params}).to_string();
        if self.out.send(line).await.is_err() {
            return Err(lost());
        }
        match tokio::time::timeout(timeout, rx).await {
            Ok(Ok(result)) => result,
            Ok(Err(_)) => Err(lost()),
            Err(_) => {
                if let Ok(mut p) = self.pending.lock() {
                    p.remove(&id);
                }
                Err(RpcError::new(error_codes::TIMEOUT, format!("codex did not answer {method} in time"))
                    .with_data("reason", json!("CODEX_TIMEOUT")))
            }
        }
    }

    pub async fn notify(&self, method: &str, params: Value) {
        let _ = self.out.send(json!({"method": method, "params": params}).to_string()).await;
    }
}
