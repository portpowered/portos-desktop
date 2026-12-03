use std::sync::Arc;
use std::time::Duration;

use serde_json::{Value, json};
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;

/// Echoes `params`, sleeps for `params.sleepMs`, and for `ask-secret`
/// performs a reverse `secret/get` call before answering.
struct TestHandler;

impl Handler for TestHandler {
    fn request(&self, peer: Peer, method: String, params: Value) -> BoxFuture<Result<Value, RpcError>> {
        Box::pin(async move {
            match method.as_str() {
                "echo" => {
                    if let Some(ms) = params.get("sleepMs").and_then(Value::as_u64) {
                        tokio::time::sleep(Duration::from_millis(ms)).await;
                    }
                    Ok(params)
                }
                "ask-secret" => {
                    let secret = peer
                        .request("secret/get", json!({"name": "k"}), Some(Duration::from_secs(5)))
                        .await
                        .map_err(CallError::into_rpc_error)?;
                    Ok(json!({"gotSecret": secret}))
                }
                "secret/get" => Ok(json!("s3cret")),
                "fail" => Err(RpcError::new(error_codes::DENIED, "no")),
                _ => Err(RpcError::method_not_found(&method)),
            }
        })
    }
}

fn pair(limits: Limits) -> (Peer, Peer) {
    let (a, b) = tokio::io::duplex(64 * 1024);
    let (ar, aw) = tokio::io::split(a);
    let (br, bw) = tokio::io::split(b);
    let host = Peer::spawn(ar, aw, "host", Arc::new(TestHandler), limits);
    let worker = Peer::spawn(br, bw, "worker", Arc::new(TestHandler), limits);
    (host, worker)
}

#[tokio::test]
async fn round_trip_and_typed_error() {
    let (host, _worker) = pair(Limits::default());
    let v = host.request("echo", json!({"a": 1}), None).await.unwrap();
    assert_eq!(v, json!({"a": 1}));
    let err = host.request("fail", Value::Null, None).await.unwrap_err();
    let CallError::Rpc(e) = err else { panic!("{err:?}") };
    assert_eq!(e.kind(), Some("DENIED"));
    let err = host.request("nope", Value::Null, None).await.unwrap_err();
    assert!(matches!(err, CallError::Rpc(RpcError { code: error_codes::METHOD_NOT_FOUND, .. })));
}

#[tokio::test]
async fn reverse_request_does_not_deadlock() {
    let (host, _worker) = pair(Limits::default());
    let v =
        tokio::time::timeout(Duration::from_secs(5), host.request("ask-secret", Value::Null, None)).await.expect("no deadlock").unwrap();
    assert_eq!(v, json!({"gotSecret": "s3cret"}));
}

#[tokio::test]
async fn responses_correlate_out_of_order() {
    let (host, _worker) = pair(Limits::default());
    let slow = host.request("echo", json!({"sleepMs": 200, "n": 1}), None);
    let fast = host.request("echo", json!({"n": 2}), None);
    let fast_first = tokio::select! {
        biased;
        r = fast => r.unwrap(),
        () = tokio::time::sleep(Duration::from_millis(150)) => panic!("fast request blocked by slow one"),
    };
    assert_eq!(fast_first["n"], 2);
    assert_eq!(slow.await.unwrap()["n"], 1);
}

#[tokio::test]
async fn remote_close_fails_pending_calls() {
    let (host, worker) = pair(Limits::default());
    let call = tokio::spawn({
        let host = host.clone();
        async move { host.request("echo", json!({"sleepMs": 5000}), None).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    worker.close().await;
    let r = tokio::time::timeout(Duration::from_secs(5), call).await.unwrap().unwrap();
    assert!(matches!(r, Err(CallError::Closed | CallError::Rpc(_))), "{r:?}");
    tokio::time::timeout(Duration::from_secs(5), host.closed()).await.unwrap();
    // Never written, so retry-safe: UNAVAILABLE even for a side-effecting call.
    let err = host.request("echo", Value::Null, None).await.unwrap_err();
    assert_eq!(err, CallError::NotSent);
    assert_eq!(err.into_outcome_error().code, error_codes::UNAVAILABLE);
    assert_eq!(CallError::Closed.into_outcome_error().code, error_codes::OUTCOME_UNKNOWN);
}

#[tokio::test]
async fn timeout_is_reported_and_cleared() {
    let (host, _worker) = pair(Limits::default());
    let r = host.request("echo", json!({"sleepMs": 500}), Some(Duration::from_millis(20))).await;
    assert_eq!(r, Err(CallError::Timeout));
    assert_eq!(r.unwrap_err().into_outcome_error().kind(), Some("OUTCOME_UNKNOWN"));
    assert!(host.lock_pending().is_empty());
}

#[tokio::test]
async fn incoming_capacity_is_bounded() {
    let limits = Limits { max_incoming_inflight: 1, ..Limits::default() };
    let (host, _worker) = pair(limits);
    let first = tokio::spawn({
        let host = host.clone();
        async move { host.request("echo", json!({"sleepMs": 300}), None).await }
    });
    tokio::time::sleep(Duration::from_millis(50)).await;
    let second = host.request("echo", json!({}), None).await.unwrap_err();
    let CallError::Rpc(e) = second else { panic!() };
    assert_eq!(e.kind(), Some("OVERLOADED"));
    assert!(first.await.unwrap().is_ok());
}

#[tokio::test]
async fn raw_protocol_errors_get_replies_and_oversized_frame_closes() {
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (sr, sw) = tokio::io::split(server);
    let limits = Limits { max_frame_bytes: 256, ..Limits::default() };
    let peer = Peer::spawn(sr, sw, "host", Arc::new(TestHandler), limits);
    let (cr, mut cw) = tokio::io::split(client);
    let mut lines = BufReader::new(cr).lines();

    cw.write_all(b"[]\n").await.unwrap();
    let reply: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(reply["error"]["code"], error_codes::INVALID_REQUEST);
    assert_eq!(reply["id"], Value::Null);

    cw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":7,\"method\":\"echo\",\"params\":[1]}\n").await.unwrap();
    let reply: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(reply["id"], 7);
    assert_eq!(reply["result"], json!([1]));

    let big = format!("{}\n", "x".repeat(1000));
    cw.write_all(big.as_bytes()).await.unwrap();
    tokio::time::timeout(Duration::from_secs(5), peer.closed()).await.unwrap();
}
