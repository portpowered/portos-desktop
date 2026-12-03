//! The Port OS device gateway over WebSocket (architecture plan §8,
//! plan-validation §3): the real [`Gateway`].
//!
//! The wire contract is the existing gateway's, as Echo and `portos-rs`
//! use it:
//!
//! - One socket per auth link at `{gateway_url}` with `{authLinkId}`
//!   replaced by the percent-encoded auth link the access token names (its
//!   `https://portpowered.com/auth-link` claim), authorized with the access
//!   token as a Bearer token.
//! - Commands arrive as text frames
//!   `{header: {namespace, name, version: "1.0", id}, body, context: {deviceId}}`;
//!   `context.deviceId` is the ID the route was declared with and
//!   `header.id` the command ID.
//! - The device sends the text `ping` every 45 seconds; the gateway answers
//!   `pong`. Nothing else goes up the socket yet (plan-validation §4a).
//! - Everything the device says goes to `POST {api_url}/messages` with an
//!   `Idempotency-Key`, outside the socket, in the envelope
//!   `{header: {namespace, name, version}, target: {type: "ROUTE", value}, context?: {correlationToken}, payload}`.
//!   This is the backend's device-declared routes contract (phase 1),
//!   served by its Port OS Device plugin:
//!   - A reply is a response message of the command, with
//!     `context.correlationToken` set to the command ID: the plugin's own
//!     response (`snapshot/get-snapshot-response`); without one, a
//!     `control-routes-provider/attribute-report` of the resulting state of
//!     the command's interface (the dispatcher's `state`); or
//!     `control-routes-provider/error-dispatch` with a catalog
//!     `DispatchError`. Port OS Cloud refuses anything else, and there is
//!     no plain acknowledgement.
//!   - State is `control-routes-provider/attribute-report` for the route.
//!   - The routes are declared with `route-discovery/route-discovery-report`
//!     for the paired device ID.
//! - Close codes: 4000 cycle, 4401 unauthorized, 4403 forbidden, 4409
//!   replaced, 4503 retry later.
//!
//! The bodies are built only in [`reply_body`] and [`event_body`].

use std::collections::HashMap;
use std::fmt::Write as _;
use std::sync::Arc;
use std::time::Duration;

use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use portos_jsonrpc::{RpcError, error_codes};
use serde::Deserialize;
use serde_json::{Value, json};
use sha2::Digest as _;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest as _;
use tokio_tungstenite::tungstenite::http::{HeaderValue, header::AUTHORIZATION};
use tokio_tungstenite::tungstenite::protocol::WebSocketConfig;
use tokio_tungstenite::tungstenite::{self, Message};
use tokio_tungstenite::{Connector, MaybeTlsStream, WebSocketStream};

use crate::{Closed, ConnectError, Event, Gateway, GatewaySession, Outbound, RemoteCommand};

/// The marker in `[device_client] gateway_url` for the auth link.
pub const AUTH_LINK_MARKER: &str = "{authLinkId}";
/// The access-token claim that names the auth link a device acts through.
pub const AUTH_LINK_CLAIM: &str = "https://portpowered.com/auth-link";
/// The message envelope version, both ways.
pub const VERSION: &str = "1.0";
/// Capability interface namespaces carry this prefix.
pub const CAPABILITY_PREFIX: &str = "port1/systems/zero/capability-interfaces/";

pub const CLOSE_CYCLE: u16 = 4000;
pub const CLOSE_UNAUTHORIZED: u16 = 4401;
pub const CLOSE_FORBIDDEN: u16 = 4403;
pub const CLOSE_REPLACED: u16 = 4409;
pub const CLOSE_RETRY: u16 = 4503;

/// The device's keepalive; the gateway answers each with `pong`.
pub const KEEPALIVE: Duration = Duration::from_secs(45);
const PING: &str = "ping";
const PONG: &str = "pong";
const HANDSHAKE_TIMEOUT: Duration = Duration::from_secs(10);
/// A command frame is at most this big.
const MAX_COMMAND: usize = 64 * 1024;
/// `POST /messages` takes at most 8 MiB.
const MAX_MESSAGE: usize = 8 * 1024 * 1024;
const POST_TIMEOUT: Duration = Duration::from_secs(10);
const POST_ATTEMPTS: u32 = 3;
const POST_RETRY_PAUSE: Duration = Duration::from_millis(250);

type Socket = WebSocketStream<MaybeTlsStream<TcpStream>>;

/// The gateway at `[device_client] gateway_url`, with replies to
/// `[device_client] api_url`.
#[derive(Clone)]
pub struct WsGateway {
    /// The gateway URL up to [`AUTH_LINK_MARKER`].
    prefix: String,
    messages: String,
    http: reqwest::Client,
    connector: Option<Connector>,
    keepalive: Duration,
}

impl WsGateway {
    /// `gateway_url` must be `wss://…/{authLinkId}` (plain `ws://` only on a
    /// loopback address), and `api_url` `https://` (plain `http://` only on
    /// loopback).
    pub fn new(gateway_url: &str, api_url: &str) -> Result<Self, RpcError> {
        let invalid = |m: String| RpcError::new(error_codes::INVALID_CONFIG, m);
        let prefix = gateway_url
            .strip_suffix(AUTH_LINK_MARKER)
            .ok_or_else(|| invalid(format!("[device_client] gateway_url must end with {AUTH_LINK_MARKER}, not {gateway_url:?}")))?;
        let parsed =
            reqwest::Url::parse(prefix).map_err(|e| invalid(format!("[device_client] gateway_url {gateway_url:?} is not a URL: {e}")))?;
        let encrypted = match parsed.scheme() {
            "wss" => true,
            "ws" if is_loopback(&parsed) => false,
            _ => {
                return Err(invalid(format!(
                    "[device_client] gateway_url must be a wss:// URL (plain ws only on a loopback address), not {gateway_url:?}"
                )));
            }
        };
        if !parsed.username().is_empty() || parsed.password().is_some() || parsed.query().is_some() || parsed.fragment().is_some() {
            return Err(invalid(format!("[device_client] gateway_url {gateway_url:?} must have no user, query or fragment")));
        }
        let api = reqwest::Url::parse(api_url).map_err(|e| invalid(format!("[device_client] api_url {api_url:?} is not a URL: {e}")))?;
        if api.scheme() != "https" && !(api.scheme() == "http" && is_loopback(&api)) {
            return Err(invalid(format!(
                "[device_client] api_url must be an https:// URL (plain http only on a loopback address), not {api_url:?}"
            )));
        }
        let http = reqwest::Client::builder()
            .user_agent(concat!("portos/", env!("CARGO_PKG_VERSION")))
            .redirect(reqwest::redirect::Policy::none())
            .connect_timeout(HANDSHAKE_TIMEOUT)
            .timeout(POST_TIMEOUT)
            .build()
            .map_err(|e| RpcError::internal(format!("cannot set up HTTPS: {e}")))?;
        let connector = if encrypted { Some(Connector::Rustls(Arc::new(tls_config()?))) } else { None };
        Ok(Self {
            prefix: prefix.to_owned(),
            messages: format!("{}/messages", api_url.trim_end_matches('/')),
            http,
            connector,
            keepalive: KEEPALIVE,
        })
    }

    /// Sends the keepalive this often instead of every [`KEEPALIVE`].
    #[must_use]
    pub fn with_keepalive(mut self, every: Duration) -> Self {
        self.keepalive = every;
        self
    }

    /// The gateway in `[device_client]`.
    pub fn from_config(c: &portos_config::model::DeviceClientSection) -> Result<Self, RpcError> {
        Self::new(&c.gateway_url, &c.api_url)
    }

    /// The socket URL for `auth_link`.
    #[must_use]
    pub fn url_for(&self, auth_link: &str) -> String {
        let mut url = self.prefix.clone();
        for byte in auth_link.bytes() {
            if byte.is_ascii_alphanumeric() || matches!(byte, b'-' | b'_' | b'~' | b'.') {
                url.push(char::from(byte));
            } else {
                let _ = write!(url, "%{byte:02X}");
            }
        }
        url
    }
}

fn is_loopback(url: &reqwest::Url) -> bool {
    let host = url.host_str().unwrap_or("");
    host == "localhost" || host.trim_start_matches('[').trim_end_matches(']').parse::<std::net::IpAddr>().is_ok_and(|a| a.is_loopback())
}

/// rustls with ring and the OS trust store, as reqwest uses.
fn tls_config() -> Result<rustls::ClientConfig, RpcError> {
    let mut roots = rustls::RootCertStore::empty();
    let found = rustls_native_certs::load_native_certs();
    for cert in found.certs {
        // A certificate the store holds but rustls cannot parse is skipped,
        // as reqwest does.
        let _ = roots.add(cert);
    }
    if roots.is_empty() {
        return Err(RpcError::internal("no trusted root certificates were found in the operating system's store"));
    }
    rustls::ClientConfig::builder_with_provider(Arc::new(rustls::crypto::ring::default_provider()))
        .with_safe_default_protocol_versions()
        .map(|b| b.with_root_certificates(roots).with_no_client_auth())
        .map_err(|e| RpcError::internal(format!("cannot set up TLS: {e}")))
}

/// The auth link an access token acts through: its
/// [`AUTH_LINK_CLAIM`]. The token is not verified here; the gateway does
/// that. `None` when the token is not a JWT or has no auth link.
#[must_use]
pub fn auth_link_of(access_token: &str) -> Option<String> {
    let payload = access_token.split('.').nth(1)?;
    let bytes = base64::engine::general_purpose::URL_SAFE_NO_PAD.decode(payload.trim_end_matches('=')).ok()?;
    let claims: Value = serde_json::from_slice(&bytes).ok()?;
    claims.get(AUTH_LINK_CLAIM)?.as_str().filter(|s| !s.is_empty()).map(str::to_owned)
}

impl Gateway for WsGateway {
    type Session = WsSession;

    async fn connect(&self, access_token: &str) -> Result<WsSession, ConnectError> {
        let Some(auth_link) = auth_link_of(access_token) else {
            return Err(ConnectError::Refused(
                "the link has no auth link to connect through; Port OS Cloud cannot reach this computer yet".into(),
            ));
        };
        let mut request =
            self.url_for(&auth_link).into_client_request().map_err(|e| ConnectError::Refused(format!("bad gateway URL: {e}")))?;
        let mut bearer = HeaderValue::from_str(&format!("Bearer {access_token}"))
            .map_err(|_| ConnectError::Refused("the access token is not a valid header value".into()))?;
        bearer.set_sensitive(true);
        request.headers_mut().insert(AUTHORIZATION, bearer);
        let config = WebSocketConfig::default().max_frame_size(Some(MAX_COMMAND)).max_message_size(Some(MAX_COMMAND));
        let connect = tokio_tungstenite::connect_async_tls_with_config(request, Some(config), false, self.connector.clone());
        let socket = match tokio::time::timeout(HANDSHAKE_TIMEOUT, connect).await {
            Ok(Ok((socket, _))) => socket,
            Ok(Err(tungstenite::Error::Http(response))) => {
                let status = response.status().as_u16();
                return Err(match status {
                    401 => ConnectError::Unauthorized,
                    400..=499 => ConnectError::Refused(format!("the gateway answered HTTP {status}")),
                    _ => ConnectError::Unavailable(format!("the gateway answered HTTP {status}")),
                });
            }
            Ok(Err(e)) => return Err(ConnectError::Unavailable(e.to_string())),
            Err(_) => return Err(ConnectError::Unavailable("the gateway did not answer in time".into())),
        };
        let start = tokio::time::Instant::now() + self.keepalive;
        let mut keepalive = tokio::time::interval_at(start, self.keepalive);
        keepalive.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
        Ok(WsSession {
            socket,
            keepalive,
            closed: Closed::Lost,
            token: access_token.to_owned(),
            messages: self.messages.clone(),
            http: self.http.clone(),
            commands: HashMap::new(),
        })
    }
}

/// One open gateway socket.
pub struct WsSession {
    socket: Socket,
    keepalive: tokio::time::Interval,
    closed: Closed,
    /// The token the socket opened with. The gateway closes the socket by
    /// the token's expiry, so replies never outlive it.
    token: String,
    messages: String,
    http: reqwest::Client,
    /// Commands waiting for a reply, by correlation.
    commands: HashMap<String, Pending>,
}

struct Pending {
    route: String,
}

/// One gateway command frame.
#[derive(Deserialize)]
struct Frame {
    header: FrameHeader,
    #[serde(default)]
    body: Value,
    context: FrameContext,
}

#[derive(Deserialize)]
struct FrameHeader {
    namespace: String,
    name: String,
    version: String,
    id: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
struct FrameContext {
    device_id: String,
}

/// A command frame as a [`RemoteCommand`], or why it is dropped.
fn parse_command(text: &str) -> Result<(RemoteCommand, Pending), &'static str> {
    let frame: Frame = serde_json::from_str(text).map_err(|_| "not a command frame")?;
    let h = &frame.header;
    if h.version != VERSION {
        return Err("another envelope version");
    }
    if h.id.trim().is_empty() || h.name.trim().is_empty() || frame.context.device_id.trim().is_empty() {
        return Err("no command ID, name or route");
    }
    let interface = h.namespace.strip_prefix(CAPABILITY_PREFIX).filter(|i| !i.is_empty() && !i.contains('/'));
    let Some(interface) = interface else { return Err("not a capability interface") };
    let command = RemoteCommand {
        id: Some(h.id.clone()),
        correlation: h.id.clone(),
        route: frame.context.device_id.clone(),
        message: format!("{interface}/{}", h.name),
        body: frame.body,
        expires_at: None,
    };
    let pending = Pending { route: frame.context.device_id };
    Ok((command, pending))
}

/// A capability interface's full namespace.
fn namespace(interface: &str) -> String {
    format!("{CAPABILITY_PREFIX}{interface}")
}

/// One `POST /messages` envelope.
fn envelope(namespace: &str, name: &str, version: &str, target: &str, correlation: Option<&str>, payload: Value) -> Value {
    let mut body = json!({
        "header": {"namespace": namespace, "name": name, "version": version},
        "target": {"type": "ROUTE", "value": target},
        "payload": payload,
    });
    if let Some(token) = correlation {
        body["context"] = json!({ "correlationToken": token });
    }
    body
}

/// A response message in a dispatch report (`result.response`).
#[derive(Deserialize)]
struct Response {
    header: ResponseHeader,
    #[serde(default)]
    body: Value,
}

#[derive(Deserialize)]
struct ResponseHeader {
    namespace: String,
    name: String,
    #[serde(default)]
    version: Option<String>,
}

/// The `POST /messages` body for a command's reply: the plugin's response
/// message when it gave one, an `attribute-report` of the `state` the
/// dispatcher read after the command when it did not, and `error-dispatch`
/// when the command failed.
fn reply_body(pending: &Pending, correlation: &str, result: &Result<Value, RpcError>) -> Value {
    let provider = namespace("control-routes-provider");
    let (route, token) = (pending.route.as_str(), Some(correlation));
    let report = match result {
        Ok(report) => report,
        Err(e) => return envelope(&provider, "error-dispatch", VERSION, route, token, json!({ "error": dispatch_error(e) })),
    };
    if let Some(Ok(r)) = report.get("response").cloned().map(serde_json::from_value::<Response>) {
        let body = if r.body.is_null() { json!({}) } else { r.body };
        let version = r.header.version.as_deref().unwrap_or(VERSION);
        return envelope(&r.header.namespace, &r.header.name, version, route, token, body);
    }
    // No response of its own: the resulting state of the command's
    // interface, which the dispatcher put in `state`, with when each value
    // was read.
    let attributes = report["state"]
        .as_array()
        .into_iter()
        .flatten()
        .filter_map(|a| attribute_item(a["name"].as_str()?, &a["value"], a["sampledAt"].as_str()))
        .collect();
    envelope(&provider, "attribute-report", VERSION, route, token, attribute_report(route, attributes))
}

/// A local error as the catalog's `DispatchError`: the `type` and
/// `family` of the backend's plugin dispatch errors, with the error's
/// reason (or its local type) as `code`.
fn dispatch_error(e: &RpcError) -> Value {
    use error_codes as c;
    let reason = e.data.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str);
    let (kind, family) = match e.code {
        c::UNAVAILABLE if reason == Some("BRIDGE_UNREACHABLE") => ("BRIDGE_UNREACHABLE", "ENDPOINT_UNAVAILABLE"),
        c::UNAVAILABLE => ("ENDPOINT_UNREACHABLE", "ENDPOINT_UNAVAILABLE"),
        c::OVERLOADED => ("ENDPOINT_BUSY", "ENDPOINT_UNAVAILABLE"),
        c::DENIED if reason == Some("UNAUTHORIZED") => ("AUTHORIZATION_CREDENTIAL_INVALID", "AUTHENTICATION"),
        c::DENIED => ("INSUFFICIENT_PERMISSIONS", "PERMISSION"),
        c::TIMEOUT | c::OUTCOME_UNKNOWN => ("PROVIDER_TIMEOUT", "PROVIDER_TIMEOUT"),
        c::NOT_FOUND => ("ENDPOINT_UNREACHABLE", "ENDPOINT_NOT_FOUND"),
        c::UNSUPPORTED | c::METHOD_NOT_FOUND => ("INVALID_DIRECTIVE", "REQUEST_INVALID"),
        c::CONFLICT => ("NOT_SUPPORTED_IN_CURRENT_MODE", "ENDPOINT_STATE_CONFLICT"),
        c::INVALID_PARAMS => ("INVALID_VALUE", "REQUEST_INVALID"),
        _ => ("PROVIDER_INTERNAL_ERROR", "PROVIDER_BAD_RESPONSE"),
    };
    let code = reason.or_else(|| e.kind()).unwrap_or(kind);
    json!({"type": kind, "family": family, "code": code, "message": e.message})
}

/// The `POST /messages` body for an event, `None` for one that cannot be
/// sent. An attribute (`interface/attribute`) is an `attribute-report` of
/// its route; a value that is not an object is sent as `{"value": value}`.
/// A route declaration is a `route-discovery-report` of the paired device.
/// An important event (`interface/message`) is that message of the route.
fn event_body(event: &Event) -> Option<Value> {
    match event {
        Event::Attribute { route, name, value, sampled_at } => {
            let item = attribute_item(name, value, sampled_at.as_deref())?;
            Some(envelope(
                &namespace("control-routes-provider"),
                "attribute-report",
                VERSION,
                route,
                None,
                attribute_report(route, vec![item]),
            ))
        }
        Event::Routes { device, routes } => {
            let payload = json!({ "routes": routes });
            Some(envelope(&namespace("route-discovery"), "route-discovery-report", VERSION, device, None, payload))
        }
        Event::Important { route, name, body } => {
            let (interface, message) = name.split_once('/').filter(|(i, m)| !i.is_empty() && !m.is_empty())?;
            Some(envelope(&namespace(interface), message, VERSION, route, None, body.clone()))
        }
    }
}

/// One attribute (`interface/attribute`) as an `attribute-report` item; a
/// value that is not an object is sent as `{"value": value}`.
fn attribute_item(name: &str, value: &Value, sampled_at: Option<&str>) -> Option<Value> {
    let (interface, attribute) = name.split_once('/').filter(|(i, a)| !i.is_empty() && !a.is_empty())?;
    let value = if value.is_object() { value.clone() } else { json!({ "value": value }) };
    let mut item = json!({"namespace": namespace(interface), "name": attribute, "version": VERSION, "value": value});
    if let Some(at) = sampled_at {
        item["sampledAt"] = json!(at);
    }
    Some(item)
}

/// An `attribute-report` payload for one route.
fn attribute_report(route: &str, attributes: Vec<Value>) -> Value {
    json!({"items": [{"associatedPluginRouteId": route, "attributes": attributes}]})
}

/// A stable `Idempotency-Key` for one message, so a retry is applied once.
fn idempotency_key(kind: &str, id: &str) -> String {
    let digest = sha2::Sha256::digest(format!("portos-desktop:{kind}:{id}").as_bytes());
    digest[..16].iter().fold(String::with_capacity(32), |mut s, b| {
        let _ = write!(s, "{b:02x}");
        s
    })
}

/// Whether a `POST /messages` was answered, and how.
enum Posted {
    /// The API took it, or refused it for good (a 4xx: sending it again
    /// would not help).
    Answered(u16),
    /// No answer, or a server error, after every attempt.
    Unanswered(String),
}

impl WsSession {
    async fn post(&self, body: &Value, key: &str) -> Posted {
        let bytes = match serde_json::to_vec(body) {
            Ok(b) if b.len() <= MAX_MESSAGE => b,
            Ok(b) => {
                tracing::warn!(bytes = b.len(), "a message for Port OS Cloud is over 8 MiB and was dropped");
                return Posted::Answered(413);
            }
            Err(e) => return Posted::Unanswered(e.to_string()),
        };
        let mut last = String::new();
        for attempt in 0..POST_ATTEMPTS {
            if attempt > 0 {
                tokio::time::sleep(POST_RETRY_PAUSE).await;
            }
            let sent = self
                .http
                .post(&self.messages)
                .bearer_auth(&self.token)
                .header("Idempotency-Key", key)
                .header("Content-Type", "application/json")
                .body(bytes.clone())
                .send()
                .await;
            match sent {
                Ok(r) if !r.status().is_server_error() => return Posted::Answered(r.status().as_u16()),
                Ok(r) => last = format!("HTTP {}", r.status().as_u16()),
                Err(e) => last = e.to_string(),
            }
        }
        Posted::Unanswered(last)
    }
}

fn classify(code: Option<u16>) -> Closed {
    match code {
        Some(CLOSE_CYCLE) => Closed::Cycle,
        Some(CLOSE_UNAUTHORIZED) => Closed::Unauthorized,
        Some(CLOSE_FORBIDDEN) => Closed::Refused("the gateway does not allow this computer (4403)".into()),
        Some(CLOSE_REPLACED) => Closed::Refused("another connection for this link replaced this one (4409)".into()),
        // 4503 asks for a later retry; anything else is a dropped connection.
        Some(CLOSE_RETRY) => Closed::Lost,
        _ => Closed::Lost,
    }
}

impl GatewaySession for WsSession {
    async fn next(&mut self) -> Option<RemoteCommand> {
        loop {
            tokio::select! {
                message = self.socket.next() => match message {
                    Some(Ok(Message::Text(text))) => {
                        if text.as_str() == PONG {
                            continue;
                        }
                        match parse_command(text.as_str()) {
                            Ok((command, pending)) => {
                                self.commands.insert(command.correlation.clone(), pending);
                                return Some(command);
                            }
                            Err(why) => tracing::debug!(reason = why, "dropping a gateway frame"),
                        }
                    }
                    Some(Ok(Message::Ping(_))) => {
                        // tungstenite queued the pong; send it now.
                        if self.socket.flush().await.is_err() {
                            self.closed = Closed::Lost;
                            return None;
                        }
                    }
                    Some(Ok(Message::Close(frame))) => {
                        self.closed = classify(frame.map(|f| u16::from(f.code)));
                        return None;
                    }
                    Some(Ok(_)) => {}
                    Some(Err(e)) => {
                        tracing::debug!(error = %e, "gateway connection ended");
                        self.closed = Closed::Lost;
                        return None;
                    }
                    None => {
                        self.closed = Closed::Lost;
                        return None;
                    }
                },
                _ = self.keepalive.tick() => {
                    if self.socket.send(Message::text(PING)).await.is_err() {
                        self.closed = Closed::Lost;
                        return None;
                    }
                }
            }
        }
    }

    async fn send(&mut self, out: Outbound) -> Result<(), String> {
        match out {
            Outbound::Reply { correlation, result } => {
                // A reply for a command of an earlier socket has nowhere to go.
                let Some(pending) = self.commands.remove(&correlation) else { return Ok(()) };
                let body = reply_body(&pending, &correlation, &result);
                match self.post(&body, &idempotency_key("reply", &correlation)).await {
                    Posted::Answered(status) if status >= 400 => {
                        tracing::warn!(status, "Port OS Cloud did not take a command's reply");
                    }
                    Posted::Answered(_) => {}
                    // The command's result is recorded; a redelivery gets it.
                    Posted::Unanswered(e) => tracing::warn!(error = %e, "cannot send a command's reply to Port OS Cloud"),
                }
                Ok(())
            }
            Outbound::Event { seq, event } => {
                let Some(body) = event_body(&event) else {
                    tracing::debug!("dropping an event that names no interface");
                    return Ok(());
                };
                // The body is part of the key: sequence numbers start again
                // after a relink.
                match self.post(&body, &idempotency_key("event", &format!("{seq}:{body}"))).await {
                    Posted::Answered(status) if status >= 400 => {
                        tracing::warn!(status, "Port OS Cloud did not take an event");
                        Ok(())
                    }
                    Posted::Answered(_) => Ok(()),
                    // Kept in the outbox; the next connection sends it again.
                    Posted::Unanswered(e) => Err(format!("cannot send an event to Port OS Cloud: {e}")),
                }
            }
        }
    }

    fn closed(&self) -> Closed {
        self.closed.clone()
    }
}

#[cfg(test)]
#[path = "ws/tests.rs"]
mod tests;
