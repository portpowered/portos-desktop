//! The avatar page server: a loopback HTTP server for the droid's webview.
//!
//! It serves the page (`assets/`), the VRM model and its emotes, streams the
//! droid's state to the page as server-sent events, and passes the page's
//! clicks, call offers and speaking flags to the worker as [`AvatarRequest`]s.
//!
//! Every request must carry the server's random token (`?t=`) and a `Host`
//! of `127.0.0.1:<port>` or `localhost:<port>` (against DNS rebinding);
//! anything else gets an empty 403.

mod http;
#[cfg(test)]
mod tests;

use std::net::Ipv4Addr;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use tokio::io::{AsyncReadExt, AsyncWriteExt};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{Semaphore, broadcast, mpsc, oneshot, watch};
use tokio::time::{Instant, interval_at, timeout};

use http::{Head, ReadError};

const PAGE: &[u8] = include_bytes!("../../assets/index.html");
const SCRIPT: &[u8] = include_bytes!("../../assets/avatar.js");
const CAPTIONS: &[u8] = include_bytes!("../../assets/captions.js");
const STYLE: &[u8] = include_bytes!("../../assets/avatar.css");
const SUBTITLES: &[u8] = include_bytes!("../../assets/subtitles.css");
const VRM_RUNTIME: &[u8] = include_bytes!("../../assets/vrm.js");
// The shared Port OS brand assets (repository `assets/brand`).
const TOKENS: &[u8] = include_bytes!("../../../../assets/brand/tokens.css");
const FONT: &[u8] = include_bytes!("../../../../assets/brand/manrope.woff2");
const ICON: &[u8] = include_bytes!("../../../../assets/brand/portos.ico");

const HTML: &str = "text/html; charset=utf-8";
const JAVASCRIPT: &str = "text/javascript; charset=utf-8";
const CSS: &str = "text/css; charset=utf-8";
const GLTF_BINARY: &str = "model/gltf-binary";
const WOFF2: &str = "font/woff2";
const ICO: &str = "image/x-icon";
const TEXT: &str = "text/plain; charset=utf-8";

/// A comment line on the event stream this often keeps it open.
const KEEPALIVE: Duration = Duration::from_secs(15);
/// How long `/v1/call` waits for the worker's answer.
const CALL_TIMEOUT: Duration = Duration::from_secs(30);
/// How long handing a request to the worker may wait on a full channel.
const FORWARD_TIMEOUT: Duration = Duration::from_secs(5);
/// How long a model or emote file may take to send.
const FILE_TIMEOUT: Duration = Duration::from_secs(120);
/// After a response, unread request bytes are drained for this long so that
/// closing does not reset the connection before the client reads it.
const LINGER: Duration = Duration::from_secs(2);
/// Connections served at once; more are closed straight away.
const MAX_CONNECTIONS: usize = 64;
/// Frames an event stream may fall behind before it skips to the latest.
const FRAME_BACKLOG: usize = 32;

/// What the page shows: the droid's state, caption, sign-in and call.
#[derive(Debug, Clone, PartialEq, Default, serde::Serialize)]
pub struct Frame {
    /// "setup", "idle", "listening", "thinking", "speaking" or "error".
    pub state: String,
    pub caption: Option<String>,
    /// The caption is the voice call's transcript of what the droid just
    /// said. The page's subtitles show those words in time with the voice,
    /// so it hides such a caption during a call; any other caption (a text
    /// reply, an error) always shows.
    pub caption_spoken: bool,
    pub login: Option<crate::codex::Login>,
    /// The page starts a WebRTC call on a "listening" frame only when true.
    pub voice: bool,
    /// The call also opens the camera and shows the model a frame when the
    /// user starts speaking (the `camera` setting). The page never opens the
    /// camera without it.
    pub camera: bool,
    pub session: Option<String>,
    /// A reply to say now: the page brings the window forward and, when
    /// `aloud`, speaks it. Only in the frame that carries it.
    pub say: Option<Say>,
    /// Come forward now: a new number for each `show-avatar` message (the
    /// tray's click). The page passes it to the window as "show". Only in
    /// the frame that carries it.
    pub show: Option<u64>,
}

/// The reply to a session another agent started (`start-session` with
/// `initialText`, e.g. Claude Code saying "your code just finished"): the
/// user did not ask, so the droid comes forward and says it.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Say {
    /// New for each reply, so a page says each one once.
    pub id: u64,
    pub text: String,
    /// False with `voice = "off"`: shown, not spoken.
    pub aloud: bool,
}

/// What the page asks of the worker.
#[derive(Debug)]
pub enum AvatarRequest {
    /// `POST /v1/wake`: a click on the character.
    Wake,
    /// `POST /v1/call`: the page's SDP offer. Reply with the SDP answer, or
    /// an error text (the page gets a 502 with it).
    Call { sdp: String, reply: oneshot::Sender<Result<String, String>> },
    /// `POST /v1/speaking`: whether the droid's voice is audible.
    Speaking(bool),
    /// `POST /v1/ended`: the page closed the call on its side.
    Ended,
}

/// The running server; dropping it stops it.
pub struct AvatarServer {
    shared: Arc<Shared>,
}

struct Shared {
    port: u16,
    token: String,
    model: Option<PathBuf>,
    emotes: Option<PathBuf>,
    requests: mpsc::Sender<AvatarRequest>,
    latest: Mutex<Frame>,
    frames: broadcast::Sender<Frame>,
    stop: watch::Sender<bool>,
}

impl AvatarServer {
    /// Binds `127.0.0.1:port` (0 = any free port) and starts serving.
    ///
    /// `model` is the `.vrm` file served at `/v1/model.vrm` (none, or a
    /// missing file, is a 404: the page then shows its CSS eyes). `emotes` is
    /// a directory served at `/v1/emotes/<name>` (plain file names only).
    pub async fn start(
        port: u16,
        model: Option<PathBuf>,
        emotes: Option<PathBuf>,
        requests: mpsc::Sender<AvatarRequest>,
    ) -> std::io::Result<AvatarServer> {
        let token = new_token()?;
        let listener = TcpListener::bind((Ipv4Addr::LOCALHOST, port)).await?;
        let port = listener.local_addr()?.port();
        let (frames, _) = broadcast::channel(FRAME_BACKLOG);
        let (stop, _) = watch::channel(false);
        let shared = Arc::new(Shared { port, token, model, emotes, requests, latest: Mutex::new(Frame::default()), frames, stop });
        tokio::spawn(accept(listener, Arc::clone(&shared)));
        Ok(AvatarServer { shared })
    }

    #[must_use]
    pub fn port(&self) -> u16 {
        self.shared.port
    }

    /// The random token every request must carry as `?t=`.
    #[must_use]
    pub fn token(&self) -> &str {
        &self.shared.token
    }

    /// The page's address, token included.
    #[must_use]
    pub fn url(&self) -> String {
        format!("http://127.0.0.1:{}/?t={}", self.shared.port, self.shared.token)
    }

    /// Makes `frame` the latest; every open event stream gets it, and new
    /// streams start with it.
    pub fn publish(&self, frame: Frame) {
        let mut latest = self.shared.latest();
        *latest = frame.clone();
        // No open streams is not an error.
        let _ = self.shared.frames.send(frame);
    }

    /// Stops accepting connections and ends the event streams.
    pub fn stop(&self) {
        self.shared.stop.send_replace(true);
    }
}

impl Drop for AvatarServer {
    fn drop(&mut self) {
        self.stop();
    }
}

impl Shared {
    fn latest(&self) -> MutexGuard<'_, Frame> {
        self.latest.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// A receiver for frames after the latest, and the latest itself.
    fn subscribe(&self) -> (broadcast::Receiver<Frame>, Frame) {
        let latest = self.latest();
        (self.frames.subscribe(), latest.clone())
    }

    fn authorized(&self, head: &Head) -> bool {
        let token = http::query_param(&head.query, "t").unwrap_or("");
        let token_ok = http::constant_time_eq(token.as_bytes(), self.token.as_bytes());
        let host_ok = head.host.as_deref().is_some_and(|host| {
            let Some((name, port)) = host.rsplit_once(':') else { return false };
            port == self.port.to_string() && (name == "127.0.0.1" || name.eq_ignore_ascii_case("localhost"))
        });
        token_ok && host_ok
    }

    async fn stopped(&self) {
        let mut stop = self.stop.subscribe();
        // An error means the sender is gone, which also means stopped.
        let _ = stop.wait_for(|stopped| *stopped).await;
    }

    /// Hands a request to the worker; false when it is gone or not taking any.
    async fn forward(&self, request: AvatarRequest) -> bool {
        matches!(timeout(FORWARD_TIMEOUT, self.requests.send(request)).await, Ok(Ok(())))
    }
}

const HEX: &[u8; 16] = b"0123456789abcdef";

fn new_token() -> std::io::Result<String> {
    let mut bytes = [0u8; 16];
    getrandom::fill(&mut bytes).map_err(|e| std::io::Error::other(format!("no OS randomness: {e}")))?;
    Ok(bytes.iter().flat_map(|b| [char::from(HEX[usize::from(b >> 4)]), char::from(HEX[usize::from(b & 15)])]).collect())
}

async fn accept(listener: TcpListener, shared: Arc<Shared>) {
    let slots = Arc::new(Semaphore::new(MAX_CONNECTIONS));
    loop {
        let conn = tokio::select! {
            () = shared.stopped() => break,
            conn = listener.accept() => conn,
        };
        match conn {
            Ok((stream, _)) => {
                // Over the limit: drop (close) the connection.
                let Ok(permit) = Arc::clone(&slots).try_acquire_owned() else { continue };
                let shared = Arc::clone(&shared);
                tokio::spawn(async move {
                    serve(stream, &shared).await;
                    drop(permit);
                });
            }
            // E.g. out of file handles: back off rather than spin.
            Err(_) => tokio::time::sleep(Duration::from_millis(50)).await,
        }
    }
}

async fn serve(mut stream: TcpStream, shared: &Shared) {
    let _ = stream.set_nodelay(true);
    match http::read_head(&mut stream).await {
        Ok(head) => {
            if route(&mut stream, shared, head).await == Done::Respond {
                linger(&mut stream).await;
            }
        }
        Err(ReadError::Gone) => {}
        Err(ReadError::Bad) => {
            http::status(&mut stream, 400).await;
            linger(&mut stream).await;
        }
        Err(ReadError::TooLarge) => {
            http::status(&mut stream, 413).await;
            linger(&mut stream).await;
        }
    }
}

/// How a route left the connection.
#[derive(PartialEq, Eq)]
enum Done {
    /// A response was written; drain and close.
    Respond,
    /// A stream ended, or the client is gone: just close.
    Close,
}

async fn route(stream: &mut TcpStream, shared: &Shared, mut head: Head) -> Done {
    if !shared.authorized(&head) {
        // The browser's own favicon probe carries no token: a quiet 404 rather
        // than a 403. The page links the icon with its token.
        let status = if head.path == "/favicon.ico" { 404 } else { 403 };
        http::status(stream, status).await;
        return Done::Respond;
    }
    let get = matches!(head.method.as_str(), "GET" | "HEAD");
    let head_only = head.method == "HEAD";
    let post = head.method == "POST";
    let asset = match head.path.as_str() {
        "/" | "/index.html" => Some((PAGE, HTML)),
        "/avatar.js" => Some((SCRIPT, JAVASCRIPT)),
        "/captions.js" => Some((CAPTIONS, JAVASCRIPT)),
        "/avatar.css" => Some((STYLE, CSS)),
        "/subtitles.css" => Some((SUBTITLES, CSS)),
        "/vrm.js" => Some((VRM_RUNTIME, JAVASCRIPT)),
        "/tokens.css" => Some((TOKENS, CSS)),
        "/manrope.woff2" => Some((FONT, WOFF2)),
        "/favicon.ico" => Some((ICON, ICO)),
        _ => None,
    };
    if let Some((body, kind)) = asset {
        if get {
            http::respond(stream, 200, Some(kind), body, head_only).await;
        } else {
            http::status(stream, 405).await;
        }
        return Done::Respond;
    }
    let path = head.path.clone();
    match path.as_str() {
        "/v1/model.vrm" | "/v1/events" if !get => http::status(stream, 405).await,
        "/v1/model.vrm" => match &shared.model {
            Some(model) => send_file(stream, model, GLTF_BINARY, head_only).await,
            None => http::status(stream, 404).await,
        },
        "/v1/events" => return events(stream, shared, head_only).await,
        "/v1/wake" | "/v1/speaking" | "/v1/ended" | "/v1/call" if !post => http::status(stream, 405).await,
        "/v1/wake" | "/v1/speaking" | "/v1/ended" | "/v1/call" => return command(stream, shared, &mut head).await,
        _ => match path.strip_prefix("/v1/emotes/") {
            Some(name) if get => emote(stream, shared, name, head_only).await,
            Some(_) => http::status(stream, 405).await,
            None => http::status(stream, 404).await,
        },
    }
    Done::Respond
}

/// Serves `/v1/emotes/<name>`: a plain file name inside the emotes directory.
async fn emote(stream: &mut TcpStream, shared: &Shared, raw: &str, head_only: bool) {
    let (Some(dir), Some(name)) = (&shared.emotes, emote_name(raw)) else {
        http::status(stream, 404).await;
        return;
    };
    let kind = match Path::new(&name).extension().and_then(|e| e.to_str()).map(str::to_ascii_lowercase).as_deref() {
        Some("vrma" | "glb") => GLTF_BINARY,
        Some("json") => "application/json",
        _ => "application/octet-stream",
    };
    send_file(stream, &dir.join(name), kind, head_only).await;
}

/// The decoded emote name, when it is a plain file name: letters, digits,
/// `-`, `_`, `.` and spaces, not starting with a dot, no `..`.
fn emote_name(raw: &str) -> Option<String> {
    let name = http::percent_decode(raw)?;
    let plain = !name.is_empty()
        && name.len() <= 128
        && !name.starts_with('.')
        && !name.contains("..")
        && name.chars().all(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.' | ' '));
    plain.then_some(name)
}

/// Sends a file from disk; a missing file (or a directory) is a 404.
async fn send_file(stream: &mut TcpStream, path: &Path, kind: &str, head_only: bool) {
    let opened = async {
        let file = tokio::fs::File::open(path).await?;
        let meta = file.metadata().await?;
        Ok::<_, std::io::Error>((file, meta))
    };
    let (file, meta) = match opened.await {
        Ok((file, meta)) if meta.is_file() => (file, meta),
        _ => {
            http::status(stream, 404).await;
            return;
        }
    };
    let len = meta.len();
    let send = async {
        stream.write_all(&http::head_bytes(200, Some(kind), len)).await?;
        if !head_only {
            tokio::io::copy(&mut file.take(len), stream).await?;
        }
        stream.flush().await
    };
    let _ = timeout(FILE_TIMEOUT, send).await;
}

/// `GET /v1/events`: the latest frame, then every published frame, as SSE.
async fn events(stream: &mut TcpStream, shared: &Shared, head_only: bool) -> Done {
    let sse = "HTTP/1.1 200 OK\r\nContent-Type: text/event-stream\r\nCache-Control: no-store\r\nConnection: close\r\n\r\n";
    if head_only {
        let _ = timeout(http::WRITE_TIMEOUT, stream.write_all(sse.as_bytes())).await;
        return Done::Respond;
    }
    let (mut frames, first) = shared.subscribe();
    let mut out = sse.as_bytes().to_vec();
    out.extend_from_slice(&data(&first));
    let mut keepalive = interval_at(Instant::now() + KEEPALIVE, KEEPALIVE);
    let (mut reader, mut writer) = stream.split();
    let mut sink = [0u8; 512];
    loop {
        if !out.is_empty() {
            let write = async {
                writer.write_all(&out).await?;
                writer.flush().await
            };
            if !matches!(timeout(http::WRITE_TIMEOUT, write).await, Ok(Ok(()))) {
                break;
            }
        }
        out = tokio::select! {
            () = shared.stopped() => break,
            read = reader.read(&mut sink) => match read {
                // The client closed (or sent junk we ignore).
                Ok(0) | Err(_) => break,
                Ok(_) => Vec::new(),
            },
            _ = keepalive.tick() => b": ka\n\n".to_vec(),
            frame = frames.recv() => match frame {
                Ok(frame) => data(&frame),
                // Fell behind: skip to the latest rather than replay old states.
                Err(broadcast::error::RecvError::Lagged(_)) => {
                    let (fresh, latest) = shared.subscribe();
                    frames = fresh;
                    data(&latest)
                }
                Err(broadcast::error::RecvError::Closed) => break,
            },
        };
    }
    Done::Close
}

/// One SSE event carrying `frame` as JSON.
fn data(frame: &Frame) -> Vec<u8> {
    match serde_json::to_string(frame) {
        Ok(json) => format!("data: {json}\n\n").into_bytes(),
        Err(_) => Vec::new(),
    }
}

/// The POST routes: read the body, hand the request to the worker.
async fn command(stream: &mut TcpStream, shared: &Shared, head: &mut Head) -> Done {
    let body = match http::read_body(stream, head).await {
        Ok(body) => body,
        Err(ReadError::Gone) => return Done::Close,
        Err(ReadError::Bad) => {
            http::status(stream, 400).await;
            return Done::Respond;
        }
        Err(ReadError::TooLarge) => {
            http::status(stream, 413).await;
            return Done::Respond;
        }
    };
    let request = match head.path.as_str() {
        "/v1/wake" => AvatarRequest::Wake,
        "/v1/ended" => AvatarRequest::Ended,
        "/v1/speaking" => match body.trim_ascii() {
            b"1" => AvatarRequest::Speaking(true),
            b"0" => AvatarRequest::Speaking(false),
            _ => {
                http::status(stream, 400).await;
                return Done::Respond;
            }
        },
        _ => {
            call(stream, shared, body).await;
            return Done::Respond;
        }
    };
    let status = if shared.forward(request).await { 204 } else { 503 };
    http::status(stream, status).await;
    Done::Respond
}

/// `POST /v1/call`: relays the SDP offer and answers with the worker's SDP.
async fn call(stream: &mut TcpStream, shared: &Shared, body: Vec<u8>) {
    let Ok(sdp) = String::from_utf8(body) else {
        http::status(stream, 400).await;
        return;
    };
    if sdp.trim().is_empty() {
        http::status(stream, 400).await;
        return;
    }
    let (reply, answer) = oneshot::channel();
    if !shared.forward(AvatarRequest::Call { sdp, reply }).await {
        http::respond(stream, 503, Some(TEXT), b"the agent is not running", false).await;
        return;
    }
    let answer = tokio::select! {
        () = shared.stopped() => Err("the avatar server stopped".to_owned()),
        answer = timeout(CALL_TIMEOUT, answer) => match answer {
            Ok(Ok(answer)) => answer,
            Ok(Err(_)) => Err("the agent dropped the call".to_owned()),
            Err(_) => Err("the agent did not answer the call in time".to_owned()),
        },
    };
    match answer {
        Ok(sdp) => http::respond(stream, 200, Some("application/sdp"), sdp.as_bytes(), false).await,
        Err(error) => http::respond(stream, 502, Some(TEXT), error.as_bytes(), false).await,
    }
}

/// Closes our side, then drains what the client still sends (a body we did
/// not read) for a moment, so the close does not reset the connection
/// before the client has read the response.
async fn linger(stream: &mut TcpStream) {
    if stream.shutdown().await.is_err() {
        return;
    }
    let drain = async {
        let mut sink = [0u8; 8192];
        let mut left = 4 * http::MAX_BODY;
        while left > 0 {
            match stream.read(&mut sink).await {
                Ok(0) | Err(_) => break,
                Ok(n) => left = left.saturating_sub(n),
            }
        }
    };
    let _ = timeout(LINGER, drain).await;
}
