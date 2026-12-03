use std::sync::Mutex as StdMutex;

use base64::engine::general_purpose::URL_SAFE_NO_PAD;
use tokio::io::{AsyncBufReadExt as _, AsyncReadExt as _, AsyncWriteExt as _, BufReader};
use tokio::net::TcpListener;
use tokio::sync::mpsc;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

use super::*;

const LINK: &str = "port1/accounts/a1/auth-links/l 1";

fn jwt(claims: &Value) -> String {
    format!("e30.{}.c2ln", URL_SAFE_NO_PAD.encode(claims.to_string()))
}

fn token() -> String {
    jwt(&json!({ "sub": "u1", AUTH_LINK_CLAIM: LINK, "device_auth_id": "d1" }))
}

fn frame(id: &str, route: &str, namespace: &str, version: &str) -> String {
    json!({
        "header": {"namespace": namespace, "name": "turn-off", "version": version, "id": id},
        "body": {"x": 1},
        "context": {"deviceId": route, "sentAt": "2026-12-03T00:00:00Z"},
    })
    .to_string()
}

fn power() -> String {
    format!("{CAPABILITY_PREFIX}power")
}

#[test]
fn the_auth_link_comes_from_the_access_token() {
    assert_eq!(auth_link_of(&token()).as_deref(), Some(LINK));
    assert_eq!(auth_link_of(&jwt(&json!({"sub": "u1"}))), None, "a token without a device pairing");
    assert_eq!(auth_link_of(&jwt(&json!({ AUTH_LINK_CLAIM: "" }))), None);
    assert_eq!(auth_link_of("at-opaque"), None);
    assert_eq!(auth_link_of("a.!!!.c"), None);
}

#[test]
fn gateway_urls_are_checked_and_the_auth_link_is_percent_encoded() {
    let gw = WsGateway::new("wss://devices.example.com/devices/{authLinkId}", "https://api.example.com/").unwrap();
    assert_eq!(gw.url_for(LINK), "wss://devices.example.com/devices/port1%2Faccounts%2Fa1%2Fauth-links%2Fl%201");
    assert_eq!(gw.messages, "https://api.example.com/messages");
    assert!(WsGateway::new("ws://127.0.0.1:9/devices/{authLinkId}", "http://127.0.0.1:9").is_ok(), "plain on loopback");
    for (gateway, api) in [
        ("wss://devices.example.com/devices/", "https://api.example.com"),
        ("ws://devices.example.com/devices/{authLinkId}", "https://api.example.com"),
        ("https://devices.example.com/devices/{authLinkId}", "https://api.example.com"),
        ("wss://u:p@devices.example.com/devices/{authLinkId}", "https://api.example.com"),
        ("wss://devices.example.com/devices/{authLinkId}", "http://api.example.com"),
    ] {
        let e = WsGateway::new(gateway, api).err().unwrap_or_else(|| panic!("{gateway} {api} accepted"));
        assert_eq!(e.code, error_codes::INVALID_CONFIG, "{gateway}");
    }
}

#[test]
fn command_frames_become_remote_commands_and_others_are_dropped() {
    let (command, pending) = parse_command(&frame("cmd-1", "local:route-1", &power(), VERSION)).unwrap();
    assert_eq!(
        command,
        RemoteCommand {
            id: Some("cmd-1".into()),
            correlation: "cmd-1".into(),
            route: "local:route-1".into(),
            message: "power/turn-off".into(),
            body: json!({"x": 1}),
            expires_at: None,
        }
    );
    assert_eq!(pending.route, "local:route-1");
    for bad in [
        frame("cmd-1", "local:route-1", &power(), "2.0"),
        frame(" ", "local:route-1", &power(), VERSION),
        frame("cmd-1", "", &power(), VERSION),
        frame("cmd-1", "local:route-1", "acme/power", VERSION),
        frame("cmd-1", "local:route-1", CAPABILITY_PREFIX, VERSION),
        "pong".into(),
        "{}".into(),
    ] {
        assert!(parse_command(&bad).is_err(), "{bad}");
    }
}

#[test]
fn replies_follow_the_device_declared_routes_contract() {
    let pending = Pending { route: "local:route-1".into() };
    let provider = format!("{CAPABILITY_PREFIX}control-routes-provider");
    // A command that completed without a response message is answered with
    // the resulting state of its interface.
    let state = json!([{"name": "speaker/volume", "value": {"value": 20}}, {"name": "speaker/muted", "value": false}, {"name": "bad"}]);
    let ok = reply_body(&pending, "cmd-1", &Ok(json!({"dispatchId": "d1", "outcome": "completed", "state": state})));
    let speaker = format!("{CAPABILITY_PREFIX}speaker");
    assert_eq!(
        ok,
        json!({
            "header": {"namespace": provider, "name": "attribute-report", "version": "1.0"},
            "target": {"type": "ROUTE", "value": "local:route-1"},
            "context": {"correlationToken": "cmd-1"},
            "payload": {"items": [{"associatedPluginRouteId": "local:route-1", "attributes": [
                {"namespace": speaker, "name": "volume", "version": "1.0", "value": {"value": 20}},
                {"namespace": speaker, "name": "muted", "version": "1.0", "value": {"value": false}},
            ]}]},
        })
    );
    // Without state, the report is empty rather than a plain acknowledgement.
    let bare = reply_body(&pending, "cmd-1", &Ok(json!({"outcome": "completed"})));
    assert_eq!(bare["header"]["name"], "attribute-report");
    assert_eq!(bare["payload"]["items"][0]["attributes"], json!([]));
    // The plugin's response message is the reply.
    let snapshot = format!("{CAPABILITY_PREFIX}snapshot");
    let report = json!({"outcome": "completed", "response": {"header": {"namespace": snapshot, "name": "get-snapshot-response", "version": "1.0"}, "body": {"image": "x"}}});
    let response = reply_body(&pending, "cmd-2", &Ok(report));
    assert_eq!(response["header"], json!({"namespace": snapshot, "name": "get-snapshot-response", "version": "1.0"}));
    assert_eq!(response["payload"], json!({"image": "x"}));
    assert_eq!(response["context"], json!({"correlationToken": "cmd-2"}));

    // A failure is an error-dispatch with the catalog's type and family.
    let err = |e: RpcError| reply_body(&pending, "cmd-3", &Err(e));
    let denied = err(RpcError::new(error_codes::DENIED, "not published"));
    assert_eq!(denied["header"]["name"], "error-dispatch");
    assert_eq!(
        denied["payload"],
        json!({"error": {"type": "INSUFFICIENT_PERMISSIONS", "family": "PERMISSION", "code": "DENIED", "message": "not published"}})
    );
    let with_reason = |code, reason: &str| RpcError::new(code, "x").with_data("reason", json!(reason));
    for (e, kind, family, code) in [
        (with_reason(error_codes::UNAVAILABLE, "DEVICE_UNREACHABLE"), "ENDPOINT_UNREACHABLE", "ENDPOINT_UNAVAILABLE", "DEVICE_UNREACHABLE"),
        (with_reason(error_codes::UNAVAILABLE, "BRIDGE_UNREACHABLE"), "BRIDGE_UNREACHABLE", "ENDPOINT_UNAVAILABLE", "BRIDGE_UNREACHABLE"),
        (with_reason(error_codes::DENIED, "UNAUTHORIZED"), "AUTHORIZATION_CREDENTIAL_INVALID", "AUTHENTICATION", "UNAUTHORIZED"),
        (RpcError::new(error_codes::OUTCOME_UNKNOWN, "x"), "PROVIDER_TIMEOUT", "PROVIDER_TIMEOUT", "OUTCOME_UNKNOWN"),
        (RpcError::new(error_codes::NOT_FOUND, "x"), "ENDPOINT_UNREACHABLE", "ENDPOINT_NOT_FOUND", "NOT_FOUND"),
        (
            with_reason(error_codes::CONFLICT, "NO_MEDIA_SESSION"),
            "NOT_SUPPORTED_IN_CURRENT_MODE",
            "ENDPOINT_STATE_CONFLICT",
            "NO_MEDIA_SESSION",
        ),
        (RpcError::invalid_params("volume"), "INVALID_VALUE", "REQUEST_INVALID", "INVALID_VALUE"),
        (RpcError::internal("x"), "PROVIDER_INTERNAL_ERROR", "PROVIDER_BAD_RESPONSE", "PROVIDER_INTERNAL_ERROR"),
    ] {
        let error = &err(e)["payload"]["error"];
        assert_eq!((error["type"].as_str(), error["family"].as_str(), error["code"].as_str()), (Some(kind), Some(family), Some(code)));
    }
}

#[test]
fn events_are_attribute_reports_and_route_declarations() {
    let speaker = format!("{CAPABILITY_PREFIX}speaker");
    let attr = |name: &str, value, sampled_at: Option<&str>| {
        event_body(&Event::Attribute { route: "local:route-1".into(), name: name.into(), value, sampled_at: sampled_at.map(Into::into) })
    };
    let body = attr("speaker/volume", json!(20), Some("2026-12-03T10:00:00.000Z")).unwrap();
    assert_eq!(
        body,
        json!({
            "header": {"namespace": format!("{CAPABILITY_PREFIX}control-routes-provider"), "name": "attribute-report", "version": "1.0"},
            "target": {"type": "ROUTE", "value": "local:route-1"},
            "payload": {"items": [{
                "associatedPluginRouteId": "local:route-1",
                "attributes": [{"namespace": speaker, "name": "volume", "version": "1.0", "value": {"value": 20}, "sampledAt": "2026-12-03T10:00:00.000Z"}],
            }]},
        })
    );
    // An object value is sent as it is, and the time only when known.
    let playing = attr("media-player/now-playing", json!({"active": false}), None).unwrap();
    let item = &playing["payload"]["items"][0]["attributes"][0];
    assert_eq!(item["value"], json!({"active": false}));
    assert!(item.get("sampledAt").is_none());
    for bad in ["volume", "/volume", "speaker/"] {
        assert!(attr(bad, json!(1), None).is_none(), "{bad}");
    }

    let routes = vec![json!({"associatedPluginRouteId": "local:route-1"})];
    let declared = event_body(&Event::Routes { device: "device-1".into(), routes: routes.clone() }).unwrap();
    assert_eq!(declared["header"]["namespace"], format!("{CAPABILITY_PREFIX}route-discovery"));
    assert_eq!(declared["header"]["name"], "route-discovery-report");
    assert_eq!(declared["target"], json!({"type": "ROUTE", "value": "device-1"}));
    assert_eq!(declared["payload"], json!({ "routes": routes }));

    let alarm = event_body(&Event::Important { route: "r".into(), name: "alarm/triggered".into(), body: json!({"a": 1}) }).unwrap();
    assert_eq!((alarm["header"]["name"].as_str(), &alarm["payload"]), (Some("triggered"), &json!({"a": 1})));
    assert!(event_body(&Event::Important { route: "r".into(), name: "flat".into(), body: json!({}) }).is_none());
}

#[test]
fn idempotency_keys_are_stable() {
    let key = idempotency_key("reply", "cmd-1");
    assert_eq!(key.len(), 32);
    assert_eq!(key, idempotency_key("reply", "cmd-1"), "a retry has the same key");
    assert_ne!(key, idempotency_key("reply", "cmd-2"));
}

#[test]
fn gateway_close_codes_decide_what_happens_next() {
    assert_eq!(classify(Some(CLOSE_CYCLE)), Closed::Cycle);
    assert_eq!(classify(Some(CLOSE_UNAUTHORIZED)), Closed::Unauthorized);
    assert!(matches!(classify(Some(CLOSE_FORBIDDEN)), Closed::Refused(_)));
    assert!(matches!(classify(Some(CLOSE_REPLACED)), Closed::Refused(_)));
    assert_eq!(classify(Some(CLOSE_RETRY)), Closed::Lost);
    assert_eq!(classify(Some(1006)), Closed::Lost);
    assert_eq!(classify(None), Closed::Lost);
}

/// What the loopback gateway saw.
#[derive(Default)]
struct Seen {
    path: Option<String>,
    authorization: Option<String>,
}

/// A one-connection gateway on loopback: it answers the upgrade with
/// `status` (101 when `None`), then sends `script`'s frames, forwards what
/// the device sends to `from_device`, and closes with `close` when asked.
struct LoopbackGateway {
    url: String,
    seen: Arc<StdMutex<Seen>>,
    to_device: mpsc::UnboundedSender<Message>,
    from_device: mpsc::UnboundedReceiver<String>,
}

impl LoopbackGateway {
    async fn start(refuse: Option<u16>) -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("ws://{}/devices/{AUTH_LINK_MARKER}", listener.local_addr().unwrap());
        let seen = Arc::new(StdMutex::new(Seen::default()));
        let (to_device, mut outgoing) = mpsc::unbounded_channel::<Message>();
        let (device_tx, from_device) = mpsc::unbounded_channel();
        let s = seen.clone();
        tokio::spawn(async move {
            let (tcp, _) = listener.accept().await.unwrap();
            let callback = |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                let mut seen = s.lock().unwrap();
                seen.path = Some(req.uri().path().to_owned());
                seen.authorization = req.headers().get("authorization").map(|v| v.to_str().unwrap().to_owned());
                match refuse {
                    Some(status) => {
                        let mut e = ErrorResponse::new(None);
                        *e.status_mut() = tungstenite::http::StatusCode::from_u16(status).unwrap();
                        Err(e)
                    }
                    None => Ok(resp),
                }
            };
            let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(tcp, callback).await else { return };
            loop {
                tokio::select! {
                    out = outgoing.recv() => match out {
                        Some(m) => { if ws.send(m).await.is_err() { return } }
                        None => return,
                    },
                    got = ws.next() => match got {
                        Some(Ok(Message::Text(t))) => { let _ = device_tx.send(t.to_string()); }
                        Some(Ok(_)) => {}
                        _ => return,
                    },
                }
            }
        });
        Self { url, seen, to_device, from_device }
    }

    fn send(&self, text: &str) {
        self.to_device.send(Message::text(text)).unwrap();
    }

    fn close(&self, code: u16) {
        let frame = CloseFrame { code: CloseCode::from(code), reason: "".into() };
        self.to_device.send(Message::Close(Some(frame))).unwrap();
    }
}

/// A loopback `/messages` that answers 202 and records each request's
/// headers and body.
async fn messages_api() -> (String, mpsc::UnboundedReceiver<(Vec<String>, Value)>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let (tx, rx) = mpsc::unbounded_channel();
    tokio::spawn(async move {
        while let Ok((tcp, _)) = listener.accept().await {
            let tx = tx.clone();
            tokio::spawn(async move {
                let mut reader = BufReader::new(tcp);
                let mut headers = Vec::new();
                loop {
                    let mut line = String::new();
                    if reader.read_line(&mut line).await.unwrap_or(0) == 0 {
                        return;
                    }
                    let line = line.trim_end().to_owned();
                    if line.is_empty() {
                        break;
                    }
                    headers.push(line);
                }
                let len = headers
                    .iter()
                    .find_map(|h| h.to_ascii_lowercase().strip_prefix("content-length:").map(|v| v.trim().parse::<usize>().unwrap()))
                    .unwrap_or(0);
                let mut body = vec![0; len];
                reader.read_exact(&mut body).await.unwrap();
                let _ = tx.send((headers, serde_json::from_slice(&body).unwrap()));
                let _ = reader.get_mut().write_all(b"HTTP/1.1 202 Accepted\r\ncontent-length: 0\r\nconnection: close\r\n\r\n").await;
            });
        }
    });
    (url, rx)
}

fn header<'a>(headers: &'a [String], name: &str) -> Option<&'a str> {
    headers.iter().find_map(|h| {
        let (k, v) = h.split_once(':')?;
        k.eq_ignore_ascii_case(name).then(|| v.trim())
    })
}

#[tokio::test]
async fn a_session_takes_commands_keeps_alive_posts_replies_and_reports_the_close() {
    let mut gateway = LoopbackGateway::start(None).await;
    let (api, mut posted) = messages_api().await;
    let gw = WsGateway::new(&gateway.url, &api).unwrap().with_keepalive(Duration::from_millis(50));
    let token = token();
    let mut session = gw.connect(&token).await.unwrap();
    {
        let seen = gateway.seen.lock().unwrap();
        assert_eq!(seen.path.as_deref(), Some("/devices/port1%2Faccounts%2Fa1%2Fauth-links%2Fl%201"));
        assert_eq!(seen.authorization.as_deref(), Some(format!("Bearer {token}").as_str()));
    }

    // While the session waits for a command, it sends the keepalive.
    tokio::select! {
        cmd = session.next() => panic!("no command was sent, got {cmd:?}"),
        got = gateway.from_device.recv() => assert_eq!(got.as_deref(), Some("ping")),
    }

    // The gateway's pong and a frame that is not a command are skipped.
    gateway.send("pong");
    gateway.send("{\"hello\":1}");
    gateway.send(&frame("cmd-1", "local:route-1", &power(), VERSION));
    let command = session.next().await.unwrap();
    assert_eq!((command.correlation.as_str(), command.message.as_str()), ("cmd-1", "power/turn-off"));

    session.send(Outbound::Reply { correlation: "cmd-1".into(), result: Ok(json!({"done": true})) }).await.unwrap();
    let (headers, body) = posted.recv().await.unwrap();
    assert!(headers[0].starts_with("POST /messages "), "{headers:?}");
    assert_eq!(header(&headers, "authorization"), Some(format!("Bearer {token}").as_str()));
    assert_eq!(header(&headers, "idempotency-key"), Some(idempotency_key("reply", "cmd-1").as_str()));
    assert_eq!(body["header"]["name"], "attribute-report");
    assert_eq!(body["context"], json!({"correlationToken": "cmd-1"}));

    // A reply for a command this socket did not deliver goes nowhere.
    session.send(Outbound::Reply { correlation: "cmd-old".into(), result: Ok(json!(1)) }).await.unwrap();

    let attr = Event::Attribute { route: "local:route-1".into(), name: "power/power".into(), value: json!("OFF"), sampled_at: None };
    session.send(Outbound::Event { seq: 7, event: attr }).await.unwrap();
    let (_, body) = posted.recv().await.unwrap();
    assert_eq!(body["header"]["name"], "attribute-report", "the stale reply was not posted; the event was");

    gateway.close(CLOSE_REPLACED);
    assert!(session.next().await.is_none());
    assert!(matches!(session.closed(), Closed::Refused(_)));
}

#[tokio::test]
async fn the_upgrade_status_decides_retry_refresh_or_stop() {
    let (api, _posted) = messages_api().await;
    for (status, expected) in [(401, "unauthorized"), (404, "refused"), (503, "unavailable")] {
        let gateway = LoopbackGateway::start(Some(status)).await;
        let gw = WsGateway::new(&gateway.url, &api).unwrap();
        let got = match gw.connect(&token()).await {
            Err(ConnectError::Unauthorized) => "unauthorized",
            Err(ConnectError::Refused(_)) => "refused",
            Err(ConnectError::Unavailable(_)) => "unavailable",
            Ok(_) => "connected",
        };
        assert_eq!(got, expected, "HTTP {status}");
    }

    // No auth link in the token: nothing is opened.
    let gateway = LoopbackGateway::start(None).await;
    let gw = WsGateway::new(&gateway.url, &api).unwrap();
    assert!(matches!(gw.connect("at-opaque").await, Err(ConnectError::Refused(_))));
    assert!(gateway.seen.lock().unwrap().path.is_none());

    // Nothing listening: unavailable, retried later.
    let closed = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("ws://{}/devices/{AUTH_LINK_MARKER}", closed.local_addr().unwrap());
    drop(closed);
    let gw = WsGateway::new(&url, &api).unwrap();
    assert!(matches!(gw.connect(&token()).await, Err(ConnectError::Unavailable(_))));
}
