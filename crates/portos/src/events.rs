//! `portos events`: prints the daemon's local events as they happen
//! (`events/subscribe`).

use std::sync::Arc;
use std::time::Duration;

use portos_config::Home;
use portos_jsonrpc::{BoxFuture, Handler, Peer, RpcError};
use portos_runtime::ipc;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::exit::{self, Failure};
use crate::output::Out;

/// Passes `events/event` notifications on.
struct Forward(mpsc::UnboundedSender<Value>);

impl Handler for Forward {
    fn request(&self, _peer: Peer, method: String, _params: Value) -> BoxFuture<Result<Value, RpcError>> {
        Box::pin(async move { Err(RpcError::method_not_found(&method)) })
    }

    fn notification(&self, _peer: Peer, method: String, params: Value) -> BoxFuture<()> {
        if method == "events/event" {
            let _ = self.0.send(params);
        }
        Box::pin(async {})
    }
}

/// Subscribes and prints each event until `count` were printed, the daemon
/// stops (exit code 1) or the user interrupts. Needs a running daemon: a
/// one-shot runtime has nothing to report.
pub async fn run(home: &Home, types: Vec<String>, count: Option<usize>, out: Out) -> Result<(), Failure> {
    let (tx, mut rx) = mpsc::unbounded_channel();
    let peer = ipc::connect_with(home, Arc::new(Forward(tx)))
        .await
        .map_err(|e| Failure::new(exit::FAILURE, format!("cannot reach the daemon: {e}")))?
        .ok_or_else(|| {
            Failure::new(
                exit::NO_DAEMON,
                format!("no Port OS daemon is running for {}; start one with `portos daemon`", home.root().display()),
            )
        })?;
    let params = if types.is_empty() { json!({}) } else { json!({"types": types}) };
    peer.request("events/subscribe", params, Some(Duration::from_secs(10))).await.map_err(|e| Failure::from(e.into_rpc_error()))?;
    eprintln!("Waiting for events; press Ctrl-C to stop.");
    let mut printed = 0;
    while count.is_none_or(|c| printed < c) {
        tokio::select! {
            n = rx.recv() => match n {
                Some(n) => {
                    out.event(&n["event"]);
                    printed += 1;
                }
                None => break,
            },
            () = peer.closed() => {
                // Print what arrived before the daemon went away.
                while let Ok(n) = rx.try_recv() {
                    out.event(&n["event"]);
                }
                return Err(Failure::new(exit::FAILURE, "the daemon closed the connection"));
            }
        }
    }
    peer.close().await;
    Ok(())
}
