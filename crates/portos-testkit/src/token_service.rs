//! A fake Port OS token service over real HTTP on `127.0.0.1`, for testing
//! the `portos` binary's cloud commands end to end without the internet.
//! It approves the device code on the first poll and records every
//! request. It also takes `POST /messages` (the API's uplink) with 202, and
//! the pairing exchange (`POST /plugin-auth-code-exchanges`) with 200, after
//! which a refresh issues the paired access token. DPoP proofs and form
//! rules are verified by `portos-cloud`'s own scripted service; this one
//! checks only what the binary must send.

use std::collections::BTreeMap;
use std::io::{BufRead, BufReader, Read, Write};
use std::net::{TcpListener, TcpStream};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};
use std::thread::JoinHandle;

use serde_json::{Value, json};

/// One request the service received.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Request {
    pub path: String,
    pub form: BTreeMap<String, String>,
    pub dpop: bool,
    /// The raw body (JSON for `/messages` and the pairing exchange).
    pub body: String,
    pub authorization: Option<String>,
    pub idempotency_key: Option<String>,
}

#[derive(Default)]
struct State {
    requests: Vec<Request>,
    revoke_status: Option<u16>,
    device_code_error: Option<String>,
    access_token: Option<String>,
    paired_access_token: Option<String>,
    paired: bool,
}

/// The running service; stopped when dropped.
pub struct FakeTokenService {
    url: String,
    state: Arc<Mutex<State>>,
    stop: Arc<AtomicBool>,
    thread: Option<JoinHandle<()>>,
}

impl FakeTokenService {
    /// Listens on an ephemeral port.
    ///
    /// # Panics
    /// If it cannot bind.
    #[must_use]
    #[allow(clippy::panic)] // a test fixture that cannot start fails the test
    pub fn start() -> Self {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap_or_else(|e| panic!("bind: {e}"));
        let url = format!("http://{}", listener.local_addr().unwrap_or_else(|e| panic!("addr: {e}")));
        let state = Arc::new(Mutex::new(State::default()));
        let stop = Arc::new(AtomicBool::new(false));
        let thread = {
            let (state, stop, url) = (state.clone(), stop.clone(), url.clone());
            std::thread::spawn(move || {
                for stream in listener.incoming() {
                    if stop.load(Ordering::SeqCst) {
                        break;
                    }
                    if let Ok(stream) = stream {
                        let _ = serve(stream, &state, &url);
                    }
                }
            })
        };
        Self { url, state, stop, thread: Some(thread) }
    }

    /// `http://127.0.0.1:<port>`, for `[device_client] auth_url`.
    #[must_use]
    pub fn url(&self) -> &str {
        &self.url
    }

    #[must_use]
    pub fn requests(&self) -> Vec<Request> {
        lock(&self.state).requests.clone()
    }

    /// Points the home's `[device_client] auth_url` and `api_url` here.
    ///
    /// # Panics
    /// If `portos.toml` cannot be read or written, or has no `[device_client]`.
    #[allow(clippy::panic)]
    pub fn configure(&self, home: &crate::TestHome) {
        let file = home.home.config_file();
        let text = std::fs::read_to_string(&file).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
        let url = &self.url;
        let text = text.replacen(
            "[device_client]
",
            &format!(
                "[device_client]
auth_url = \"{url}\"
api_url = \"{url}\"
"
            ),
            1,
        );
        assert!(text.contains(url.as_str()), "portos.toml has no [device_client] table");
        std::fs::write(&file, text).unwrap_or_else(|e| panic!("{}: {e}", file.display()));
    }

    /// How `/auth/token` answers a poll for the device code: `None` (the
    /// default) approves it; otherwise an OAuth error such as
    /// `authorization_pending` or `access_denied`.
    pub fn set_device_code_error(&self, error: Option<&str>) {
        lock(&self.state).device_code_error = error.map(str::to_owned);
    }

    /// The access token `/auth/token` issues (default `at-test`).
    pub fn set_access_token(&self, token: &str) {
        lock(&self.state).access_token = Some(token.to_owned());
    }

    /// The access token a refresh issues once the pairing exchange was
    /// made (default: the same as before it). The exchange answers with
    /// [`FAKE_AUTH_LINK`](crate::FAKE_AUTH_LINK), which [`device_token`](crate::device_token) names.
    pub fn set_paired_access_token(&self, token: &str) {
        lock(&self.state).paired_access_token = Some(token.to_owned());
    }

    /// The `POST /messages` bodies received so far, as JSON.
    #[must_use]
    pub fn messages(&self) -> Vec<Value> {
        self.requests().iter().filter(|r| r.path == "/messages").filter_map(|r| serde_json::from_str(&r.body).ok()).collect()
    }

    /// The status `/auth/revoke` answers with (default 200).
    pub fn set_revoke_status(&self, status: u16) {
        lock(&self.state).revoke_status = Some(status);
    }
}

impl Drop for FakeTokenService {
    fn drop(&mut self) {
        self.stop.store(true, Ordering::SeqCst);
        // Wake the accept loop so it sees `stop`.
        let _ = TcpStream::connect(self.url.trim_start_matches("http://"));
        if let Some(t) = self.thread.take() {
            let _ = t.join();
        }
    }
}

fn lock(state: &Mutex<State>) -> MutexGuard<'_, State> {
    state.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn serve(stream: TcpStream, state: &Mutex<State>, url: &str) -> std::io::Result<()> {
    let mut reader = BufReader::new(stream.try_clone()?);
    let mut line = String::new();
    reader.read_line(&mut line)?;
    let path = line.split_whitespace().nth(1).unwrap_or("").to_owned();
    let (mut length, mut dpop) = (0usize, false);
    let (mut authorization, mut idempotency_key) = (None, None);
    loop {
        let mut header = String::new();
        if reader.read_line(&mut header)? == 0 || header.trim().is_empty() {
            break;
        }
        let (name, value) = header.split_once(':').unwrap_or((&header, ""));
        match name.trim().to_ascii_lowercase().as_str() {
            "content-length" => length = value.trim().parse().unwrap_or(0),
            "dpop" => dpop = true,
            "authorization" => authorization = Some(value.trim().to_owned()),
            "idempotency-key" => idempotency_key = Some(value.trim().to_owned()),
            _ => {}
        }
    }
    let mut body = vec![0; length];
    reader.read_exact(&mut body)?;
    let body = String::from_utf8_lossy(&body).into_owned();
    let json = path == "/messages" || path == EXCHANGES;
    let form = if json { BTreeMap::new() } else { parse_form(&body) };
    let (status, reply) = respond(&path, &form, state, url);
    lock(state).requests.push(Request { path, form, dpop, body, authorization, idempotency_key });
    let text = reply.to_string();
    let mut stream = stream;
    write!(
        stream,
        "HTTP/1.1 {status} X\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{text}",
        text.len()
    )?;
    stream.flush()
}

const EXCHANGES: &str = "/plugin-auth-code-exchanges";

fn respond(path: &str, form: &BTreeMap<String, String>, state: &Mutex<State>, url: &str) -> (u16, Value) {
    let access_token = {
        let s = lock(state);
        let paired = if s.paired { s.paired_access_token.clone() } else { None };
        paired.or_else(|| s.access_token.clone()).unwrap_or_else(|| "at-test".to_owned())
    };
    let tokens = || {
        json!({"access_token": access_token, "refresh_token": "rt-test", "token_type": "Bearer", "expires_in": 3600,
               "scope": "endpoint:read endpoint:write message:read message:send"})
    };
    match path {
        "/auth/device-authorization" => (
            200,
            json!({"device_code": "dc-test", "user_code": "TEST-CODE", "verification_uri": format!("{url}/device"),
                   "expires_in": 600, "interval": 1}),
        ),
        "/auth/token" if form.get("device_code").map(String::as_str) == Some("dc-test") => match lock(state).device_code_error.clone() {
            Some(error) => (400, json!({"error": error})),
            None => (200, tokens()),
        },
        "/auth/token" if form.get("grant_type").map(String::as_str) == Some("refresh_token") => (200, tokens()),
        "/auth/token" => (400, json!({"error": "invalid_grant"})),
        "/auth/revoke" => (lock(state).revoke_status.unwrap_or(200), json!({})),
        "/messages" => (202, json!({"receiptId": "receipt-test"})),
        EXCHANGES => {
            lock(state).paired = true;
            (
                200,
                json!({"id": "port1/principals/p/plugin-auth-code-exchanges/e1", "etag": "\"1\"", "status": "SUCCEEDED",
                         "authLinkId": crate::FAKE_AUTH_LINK}),
            )
        }
        _ => (404, json!({"error": "not_found"})),
    }
}

fn parse_form(body: &str) -> BTreeMap<String, String> {
    body.split('&').filter(|p| !p.is_empty()).map(|p| p.split_once('=').unwrap_or((p, ""))).map(|(k, v)| (decode(k), decode(v))).collect()
}

fn decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        match bytes[i] {
            b'+' => out.push(b' '),
            b'%' if i + 2 < bytes.len() => {
                let hex = std::str::from_utf8(&bytes[i + 1..i + 3]).ok().and_then(|h| u8::from_str_radix(h, 16).ok());
                if let Some(b) = hex {
                    out.push(b);
                    i += 2;
                } else {
                    out.push(b'%');
                }
            }
            b => out.push(b),
        }
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}
