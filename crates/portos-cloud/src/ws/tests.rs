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
    assert_eq!((pending.route.as_str(), pending.name.as_str()), ("local:route-1", "turn-off"));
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
fn replies_and_events_use_the_uplink_envelope() {
    let pending = Pending { route: "local:route-1".into(), namespace: power(), name: "turn-off".into() };
    let ok = reply_body(&pending, "cmd-1", &Ok(json!({"done": true})));
    assert_eq!(
        ok,
        json!({
            "header": {"namespace": power(), "name": "turn-off", "version": "1.0"},
            "target": {"type": "ROUTE", "value": "local:route-1"},
            "payload": {"requestId": "cmd-1", "result": {"done": true}},
        })
    );
    let err = reply_body(&pending, "cmd-1", &Err(RpcError::new(error_codes::DENIED, "not published")));
    assert_eq!(err["payload"]["error"]["message"], "not published");

    let attr = Event::Attribute { route: "local:route-1".into(), name: "power/state".into(), value: json!("off") };
    let body = event_body(&attr).unwrap();
    assert_eq!(body["header"], json!({"namespace": power(), "name": "report-state", "version": "1.0"}));
    assert_eq!(body["payload"], json!({"state": "off"}));
    // A bare interface name reports the interface's value.
    let bare = |value| event_body(&Event::Attribute { route: "r".into(), name: "power".into(), value }).unwrap();
    assert_eq!(bare(json!("off"))["payload"], json!({"value": "off"}));
    assert_eq!(bare(json!({"value": "OFF"}))["payload"], json!({"value": "OFF"}));
    assert_eq!(bare(json!(1))["header"]["namespace"], power());
    assert!(event_body(&Event::Attribute { route: "r".into(), name: "/x".into(), value: json!(1) }).is_none());
    assert!(event_body(&Event::Important { route: "r".into(), name: "flat".into(), body: json!({}) }).is_none());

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
    assert_eq!(body["payload"], json!({"requestId": "cmd-1", "result": {"done": true}}));

    // A reply for a command this socket did not deliver goes nowhere.
    session.send(Outbound::Reply { correlation: "cmd-old".into(), result: Ok(json!(1)) }).await.unwrap();

    let attr = Event::Attribute { route: "local:route-1".into(), name: "power/state".into(), value: json!("off") };
    session.send(Outbound::Event { seq: 7, event: attr }).await.unwrap();
    let (_, body) = posted.recv().await.unwrap();
    assert_eq!(body["header"]["name"], "report-state", "the stale reply was not posted; the event was");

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
