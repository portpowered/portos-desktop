//! `portos events` and `portos logs`: print what the daemon sends a
//! subscriber (`events/subscribe`, `logs/subscribe`) as it happens.

use std::sync::Arc;
use std::time::Duration;

use portos_config::Home;
use portos_jsonrpc::{BoxFuture, Handler, Peer, RpcError};
use portos_runtime::ipc;
use serde_json::{Value, json};
use tokio::sync::mpsc;

use crate::exit::{self, Failure};
use crate::output::Out;

/// Passes the `.0` notifications' `.1` field on.
struct Forward(&'static str, &'static str, mpsc::UnboundedSender<Value>);

impl Handler for Forward {
    fn request(&self, _peer: Peer, method: String, _params: Value) -> BoxFuture<Result<Value, RpcError>> {
        Box::pin(async move { Err(RpcError::method_not_found(&method)) })
    }

    fn notification(&self, _peer: Peer, method: String, mut params: Value) -> BoxFuture<()> {
        if method == self.0 {
            let _ = self.2.send(params[self.1].take());
        }
        Box::pin(async {})
    }
}

/// `portos events`: prints each local event.
pub async fn run(home: &Home, types: Vec<String>, count: Option<usize>, out: Out) -> Result<(), Failure> {
    let params = if types.is_empty() { json!({}) } else { json!({"types": types}) };
    let sub = Subscription { method: "events/subscribe", params, notification: ("events/event", "event"), what: "events" };
    sub.print(home, count, |e| out.event(e)).await
}

/// `portos logs`: prints each line the daemon logs from now on.
pub async fn logs(home: &Home, count: Option<usize>, out: Out) -> Result<(), Failure> {
    let sub = Subscription { method: "logs/subscribe", params: json!({}), notification: ("logs/line", "line"), what: "log lines" };
    sub.print(home, count, |l| out.log_line(l)).await
}

struct Subscription {
    method: &'static str,
    params: Value,
    notification: (&'static str, &'static str),
    /// For "Waiting for …".
    what: &'static str,
}

impl Subscription {
    /// Subscribes and prints each item until `count` were printed, the
    /// daemon stops (exit code 1) or the user interrupts. Needs a running
    /// daemon: a one-shot runtime has nothing to report.
    async fn print(self, home: &Home, count: Option<usize>, print: impl Fn(&Value)) -> Result<(), Failure> {
        let (tx, mut rx) = mpsc::unbounded_channel();
        let (notification, key) = self.notification;
        let peer = ipc::connect_with(home, Arc::new(Forward(notification, key, tx)))
            .await
            .map_err(|e| Failure::new(exit::FAILURE, format!("cannot reach the daemon: {e}")))?
            .ok_or_else(|| {
                Failure::new(
                    exit::NO_DAEMON,
                    format!("no Port OS daemon is running for {}; start one with `portos daemon`", home.root().display()),
                )
            })?;
        peer.request(self.method, self.params, Some(Duration::from_secs(10))).await.map_err(|e| Failure::from(e.into_rpc_error()))?;
        eprintln!("Waiting for {}; press Ctrl-C to stop.", self.what);
        let mut printed = 0;
        while count.is_none_or(|c| printed < c) {
            tokio::select! {
                n = rx.recv() => match n {
                    Some(item) => {
                        print(&item);
                        printed += 1;
                    }
                    None => break,
                },
                () = peer.closed() => {
                    // Print what arrived before the daemon went away.
                    while let Ok(item) = rx.try_recv() {
                        print(&item);
                    }
                    return Err(Failure::new(exit::FAILURE, "the daemon closed the connection"));
                }
            }
        }
        peer.close().await;
        Ok(())
    }
}
