//! A fake Port OS device gateway: a WebSocket server on `127.0.0.1`, for
//! testing the daemon's cloud connection end to end without the internet.
//! It accepts every upgrade, records its path and `Authorization`, answers
//! the device's `ping` with `pong`, and sends the frames and closes a test
//! asks for to the newest connection. Replies go to `POST /messages`, which
//! [`crate::FakeTokenService`] takes.
//!
//! It runs on its own thread, so both async tests and tests of the `portos`
//! binary can use it; its methods never block.

use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use base64::Engine as _;
use futures_util::{SinkExt as _, StreamExt as _};
use serde_json::{Value, json};
use tokio::sync::{mpsc, oneshot};
use tokio_tungstenite::tungstenite::Message;
use tokio_tungstenite::tungstenite::handshake::server::{ErrorResponse, Request, Response};
use tokio_tungstenite::tungstenite::protocol::CloseFrame;
use tokio_tungstenite::tungstenite::protocol::frame::coding::CloseCode;

/// The auth link the tokens from [`device_token`] name.
pub const FAKE_AUTH_LINK: &str = "port1/accounts/test/auth-links/desktop-1";

/// An access token shaped like a device-code token: an unsigned JWT whose
/// claims name [`FAKE_AUTH_LINK`]. The client does not verify it; the real
/// gateway does.
#[must_use]
pub fn device_token() -> String {
    let claims = json!({"sub": "test-user", "device_auth_id": "test-device", "https://portpowered.com/auth-link": FAKE_AUTH_LINK});
    let b64 = base64::engine::general_purpose::URL_SAFE_NO_PAD;
    format!("{}.{}.c2ln", b64.encode(r#"{"alg":"none"}"#), b64.encode(claims.to_string()))
}

/// One accepted upgrade.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Upgrade {
    pub path: String,
    pub authorization: Option<String>,
}

#[derive(Default)]
struct State {
    upgrades: Vec<Upgrade>,
    /// Text frames the device sent, `ping`s excluded.
    received: Vec<String>,
    pings: usize,
    /// Whether a connection is open now.
    open: bool,
}

/// The running gateway; stopped when dropped.
pub struct FakeGateway {
    url: String,
    state: Arc<Mutex<State>>,
    to_device: mpsc::UnboundedSender<Message>,
    shutdown: Option<oneshot::Sender<()>>,
    thread: Option<JoinHandle<()>>,
}

impl FakeGateway {
    /// Listens on an ephemeral port.
    ///
    /// # Panics
    /// If it cannot bind.
    #[must_use]
    #[allow(clippy::panic)] // a test fixture that cannot start fails the test
    pub fn start() -> Self {
        let listener = std::net::TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("bind: {e}"));
        listener.set_nonblocking(true).unwrap_or_else(|e| panic!("nonblocking: {e}"));
        let addr = listener.local_addr().unwrap_or_else(|e| panic!("addr: {e}"));
        let state = Arc::new(Mutex::new(State::default()));
        let (to_device, outgoing) = mpsc::unbounded_channel();
        let (shutdown, stopped) = oneshot::channel();
        let thread = {
            let state = state.clone();
            std::thread::spawn(move || {
                let Ok(rt) = tokio::runtime::Builder::new_current_thread().enable_all().build() else { return };
                rt.block_on(async move {
                    let Ok(listener) = tokio::net::TcpListener::from_std(listener) else { return };
                    tokio::select! {
                        () = accept(listener, state, outgoing) => {}
                        _ = stopped => {}
                    }
                });
            })
        };
        Self { url: format!("ws://{addr}/devices/{{authLinkId}}"), state, to_device, shutdown: Some(shutdown), thread: Some(thread) }
    }

    /// `ws://127.0.0.1:<port>/devices/{authLinkId}`, for
    /// `[device_client] gateway_url`.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    /// Points the home's `[device_client] gateway_url` here.
    ///
    /// # Panics
    /// If `portos.toml` cannot be read or written, or has no `[device_client]`.
    #[allow(clippy::panic)]
    pub fn configure(&self, home: &crate::TestHome) {
        let file = home.home.config_file();
        let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let text = text.replacen("[device_client]\n", &format!("[device_client]\ngateway_url = \"{}\"\n", self.url), 1);
        assert!(text.contains(&self.url), "portos.toml has no [device_client] table");
        std::fs::write(&file, text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    }

    #[must_use]
    pub fn upgrades(&self) -> Vec<Upgrade> {
        lock(&self.state).upgrades.clone()
    }

    /// Whether a device is connected now.
    #[must_use]
    pub fn is_open(&self) -> bool {
        lock(&self.state).open
    }

    /// Text frames the device sent, keepalives excluded.
    #[must_use]
    pub fn received(&self) -> Vec<String> {
        lock(&self.state).received.clone()
    }

    #[must_use]
    pub fn pings(&self) -> usize {
        lock(&self.state).pings
    }

    /// Sends a text frame to the newest connection (or the next one).
    pub fn send(&self, text: &str) {
        let _ = self.to_device.send(Message::text(text));
    }

    /// Sends a command frame for `route` (`interface/name`, e.g.
    /// `power/turn-off`) with command ID `id`.
    pub fn send_command(&self, id: &str, route: &str, message: &str, body: &Value) {
        let (interface, name) = message.split_once('/').unwrap_or((message, ""));
        let frame = json!({
            "header": {"namespace": format!("port1/systems/zero/capability-interfaces/{interface}"), "name": name,
                       "version": "1.0", "id": id},
            "body": body,
            "context": {"deviceId": route},
        });
        self.send(&frame.to_string());
    }

    /// Closes the newest connection with `code` (4000 cycle, 4401, 4409, ...).
    pub fn close(&self, code: u16) {
        let _ = self.to_device.send(Message::Close(Some(CloseFrame { code: CloseCode::from(code), reason: "".into() })));
    }
}

impl Drop for FakeGateway {
    fn drop(&mut self) {
        if let Some(s) = self.shutdown.take() {
            let _ = s.send(());
        }
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Serves one connection at a time; the newest waits for the older to end.
async fn accept(listener: tokio::net::TcpListener, state: Arc<Mutex<State>>, outgoing: mpsc::UnboundedReceiver<Message>) {
    let outgoing = Arc::new(tokio::sync::Mutex::new(outgoing));
    while let Ok((tcp, _)) = listener.accept().await {
        let (state, outgoing) = (state.clone(), outgoing.clone());
        tokio::spawn(async move {
            let s = state.clone();
            let callback = move |req: &Request, resp: Response| -> Result<Response, ErrorResponse> {
                let authorization = req.headers().get("authorization").and_then(|v| v.to_str().ok()).map(str::to_owned);
                lock(&s).upgrades.push(Upgrade { path: req.uri().path().to_owned(), authorization });
                Ok(resp)
            };
            let Ok(mut ws) = tokio_tungstenite::accept_hdr_async(tcp, callback).await else { return };
            let mut outgoing = outgoing.lock().await;
            lock(&state).open = true;
            loop {
                tokio::select! {
                    out = outgoing.recv() => {
                        let Some(m) = out else { break };
                        let closing = matches!(m, Message::Close(_));
                        if ws.send(m).await.is_err() || closing {
                            break;
                        }
                    }
                    got = ws.next() => match got {
                        Some(Ok(Message::Text(t))) if t.as_str() == "ping" => {
                            lock(&state).pings += 1;
                            if ws.send(Message::text("pong")).await.is_err() {
                                break;
                            }
                        }
                        Some(Ok(Message::Text(t))) => lock(&state).received.push(t.to_string()),
                        Some(Ok(Message::Close(_)) | Err(_)) | None => break,
                        Some(Ok(_)) => {}
                    },
                }
            }
            lock(&state).open = false;
        });
    }
}
