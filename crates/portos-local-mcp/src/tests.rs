use std::sync::{Arc, Mutex};
use std::time::Duration;

use portos_jsonrpc::{NoopHandler, error_codes};
use serde_json::json;
use tokio::io::{AsyncBufReadExt, AsyncWriteExt, BufReader};

use super::*;

type Calls = Arc<Mutex<Vec<(String, Value)>>>;

fn fake() -> (McpServer, Calls) {
    let calls: Calls = Arc::default();
    let seen = calls.clone();
    let server = McpServer::new(backend(move |method: String, params: Value| {
        seen.lock().unwrap().push((method.clone(), params.clone()));
        async move {
            match method.as_str() {
                "endpoints/query" => Ok(json!({"routes": [{"displayName": "Kitchen"}]})),
                "attributes/query" => Ok(json!({"attributes": {"power": "on"}})),
                "message/dispatch" if params["target"] == "garage" => {
                    Err(RpcError::new(error_codes::NOT_FOUND, "no device or route matches \"garage\""))
                }
                "message/dispatch" => Ok(json!({"outcome": "completed", "response": {
                    "body": {"image": {"mimeType": "image/png", "byteLength": 3, "data": "QUJD"}}
                }})),
                _ => Err(RpcError::method_not_found(&method)),
            }
        }
    }));
    (server, calls)
}

#[tokio::test]
async fn initialize_negotiates_a_supported_version() {
    let (s, _) = fake();
    let r = s.call("initialize", json!({"protocolVersion": "2025-03-26"})).await.unwrap();
    assert_eq!(r["protocolVersion"], "2025-03-26");
    assert_eq!(r["serverInfo"]["name"], "portos");
    let r = s.call("initialize", json!({"protocolVersion": "1999-01-01"})).await.unwrap();
    assert_eq!(r["protocolVersion"], SUPPORTED_PROTOCOL_VERSIONS[0]);
}

#[tokio::test]
async fn tools_are_listed_with_schemas() {
    let (s, _) = fake();
    let r = s.call("tools/list", Value::Null).await.unwrap();
    let names: Vec<&str> = r["tools"].as_array().unwrap().iter().map(|t| t["name"].as_str().unwrap()).collect();
    assert_eq!(names, ["endpoint_query", "endpoint_show", "control"]);
    for t in r["tools"].as_array().unwrap() {
        assert_eq!(t["inputSchema"]["type"], "object");
    }
}

#[tokio::test]
async fn control_dispatches_with_mcp_origin_and_maps_media() {
    let (s, calls) = fake();
    let r = s
        .call("tools/call", json!({"name": "control", "arguments": {"target": "Kitchen", "message": "snapshot/get-snapshot"}}))
        .await
        .unwrap();
    assert_eq!(r["isError"], false);
    let (method, params) = calls.lock().unwrap()[0].clone();
    assert_eq!(method, "message/dispatch");
    assert_eq!(params["origin"], "mcp");
    assert!(params.get("body").is_none());
    let content = r["content"].as_array().unwrap();
    assert_eq!(content[1], json!({"type": "image", "data": "QUJD", "mimeType": "image/png"}));
    // The bytes are delivered once, as the block, not inside the JSON.
    let image = &r["structuredContent"]["response"]["body"]["image"];
    assert!(image.get("data").is_none());
    assert_eq!(image["mimeType"], "image/png");
}

#[tokio::test]
async fn tool_errors_are_results_not_protocol_errors() {
    let (s, _) = fake();
    let r = s.call("tools/call", json!({"name": "control", "arguments": {"target": "garage", "message": "power/turn-off"}})).await.unwrap();
    assert_eq!(r["isError"], true);
    assert_eq!(r["structuredContent"]["error"], "NOT_FOUND");
    // A malformed call is a protocol error.
    let e = s.call("tools/call", json!({"name": "control", "arguments": {"target": "x"}})).await.unwrap_err();
    assert_eq!(e.code, error_codes::INVALID_PARAMS);
    let e = s.call("tools/call", json!({"name": "nope"})).await.unwrap_err();
    assert_eq!(e.code, error_codes::INVALID_PARAMS);
}

#[tokio::test]
async fn query_and_show_map_to_local_api() {
    let (s, calls) = fake();
    s.call("tools/call", json!({"name": "endpoint_query", "arguments": {"interface": "power"}})).await.unwrap();
    let r = s.call("tools/call", json!({"name": "endpoint_show", "arguments": {"target": "Kitchen"}})).await.unwrap();
    assert_eq!(r["structuredContent"]["attributes"]["power"], "on");
    let calls = calls.lock().unwrap();
    assert_eq!(calls[0], ("endpoints/query".to_owned(), json!({"interface": "power"})));
    assert_eq!(calls[1], ("attributes/query".to_owned(), json!({"target": "Kitchen"})));
}

#[test]
fn non_media_lookalikes_and_urls_stay_in_place() {
    let r = tool_result(json!({"doc": {"mimeType": "text/html", "data": "QUJD"}, "clip": {"mimeType": "audio/wav", "url": "https://x"}}));
    assert_eq!(r["content"].as_array().unwrap().len(), 1);
    assert_eq!(r["structuredContent"]["doc"]["data"], "QUJD");
    assert_eq!(r["structuredContent"]["clip"]["url"], "https://x");
}

/// Raw MCP wire session: numeric client IDs, a notification, and a request.
#[tokio::test]
async fn speaks_newline_delimited_json_rpc_with_numeric_ids() {
    let (s, _) = fake();
    let (client, server) = tokio::io::duplex(64 * 1024);
    let (sr, sw) = tokio::io::split(server);
    let _peer = s.serve(sr, sw);
    let (cr, mut cw) = tokio::io::split(client);
    let mut lines = BufReader::new(cr).lines();
    cw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"initialize\",\"params\":{\"protocolVersion\":\"2025-06-18\",\"capabilities\":{},\"clientInfo\":{\"name\":\"t\",\"version\":\"0\"}}}\n").await.unwrap();
    let first: Value = serde_json::from_str(&lines.next_line().await.unwrap().unwrap()).unwrap();
    assert_eq!(first["id"], 1);
    assert_eq!(first["result"]["protocolVersion"], "2025-06-18");
    cw.write_all(b"{\"jsonrpc\":\"2.0\",\"method\":\"notifications/initialized\"}\n").await.unwrap();
    cw.write_all(b"{\"jsonrpc\":\"2.0\",\"id\":2,\"method\":\"tools/list\"}\n").await.unwrap();
    let second: Value =
        serde_json::from_str(&tokio::time::timeout(Duration::from_secs(5), lines.next_line()).await.unwrap().unwrap().unwrap()).unwrap();
    assert_eq!(second["id"], 2);
    assert_eq!(second["result"]["tools"].as_array().unwrap().len(), 3);
    let _ = NoopHandler;
}
