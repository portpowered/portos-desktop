//! The user-session broker (architecture plan §10, computer-use contract §1):
//! the daemon-side rendezvous between the computer-use worker and the
//! interactive helper in a login session.
//!
//! A helper connects and registers its login session; the broker parks the
//! connection. A worker connects and attaches to a session; the broker then
//! relays bytes between the two, and they speak the helper protocol
//! ([`crate::remote`]) end to end. Both handshakes are one JSON-RPC frame
//! each way:
//!
//! | Method | Sent by | Params | Result |
//! |---|---|---|---|
//! | `broker/register` | helper | `{brokerProtocol, session}` | `{generation}` |
//! | `broker/attach` | worker | `{brokerProtocol, session}` | `{generation}` |
//!
//! Rules:
//! - Identity comes from the transport ([`PeerIdentity`], from OS peer
//!   credentials), never from what the peer says. A helper may register
//!   only its own login session; a worker may attach only to a helper of
//!   the same user. Anything else is `DENIED`.
//! - One worker per helper. A second attach, or a new helper for a session
//!   whose helper is attached, is `CONFLICT`. A new helper replaces an idle
//!   one (a restarted helper), with a new generation.
//! - An attachment is single-use: when either side hangs up, both links
//!   close and the helper must register again. Nothing resumes across a
//!   helper replacement; the worker sees the link close and the engine
//!   reports the computer unavailable.
//! - No helper for the session is `UNAVAILABLE`.
//!
//! Not yet: binding to the daemon's IPC listener and the OS peer-credential
//! checks that produce [`PeerIdentity`] (named-pipe client identity on
//! Windows, `SO_PEERCRED`/`getpeereid` elsewhere). They arrive with the
//! installed service (M4); until then the daemon does not open a broker
//! endpoint, and the foreground daemon runs the backend in-process.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex};

use portos_jsonrpc::{RpcError, error_codes, read_frame};
use serde_json::{Value, json};
use tokio::io::{AsyncRead, AsyncWrite, AsyncWriteExt, BufReader};

pub const BROKER_PROTOCOL_VERSION: u32 = 1;
const MAX_HANDSHAKE_BYTES: usize = 64 * 1024;

/// Which side of the broker a connection is, as the transport authorized it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Role {
    Helper,
    Worker,
}

/// Who is on the other end of a connection, established by the transport
/// from OS peer credentials.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct PeerIdentity {
    pub role: Role,
    /// The OS user (a SID on Windows, a uid elsewhere).
    pub user: String,
    /// The login session the peer runs in.
    pub session: String,
}

/// A byte stream the broker can hold: a pipe or socket connection.
pub trait Stream: AsyncRead + AsyncWrite + Unpin + Send + 'static {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send + 'static> Stream for T {}

/// A connection after its handshake. Bytes the peer sent after the
/// handshake frame stay buffered here.
pub type Link<S> = BufReader<S>;

type Parked = Link<Box<dyn Stream>>;
/// A parked helper link. Registration holds its lock until the reply is
/// written, so a worker that attaches straight after cannot interleave.
type Shared = Arc<tokio::sync::Mutex<Parked>>;

enum Slot {
    Idle { user: String, generation: u64, link: Shared },
    Attached { generation: u64 },
}

/// What the broker holds for one login session.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SessionStatus {
    pub session: String,
    pub generation: u64,
    pub attached: bool,
}

#[derive(Clone, Default)]
pub struct Broker {
    slots: Arc<Mutex<HashMap<String, Slot>>>,
    generations: Arc<AtomicU64>,
}

fn denied(message: impl Into<String>) -> RpcError {
    RpcError::new(error_codes::DENIED, message)
}

fn reply(id: &Value, generation: u64) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "result": {"generation": generation}})
}

async fn refuse<W: AsyncWrite + Unpin>(w: &mut W, id: &Value, e: RpcError) -> Result<(), RpcError> {
    let _ = write_frame(w, &json!({"jsonrpc": "2.0", "id": id, "error": e})).await;
    Err(e)
}

impl Broker {
    #[must_use]
    pub fn new() -> Self {
        Self::default()
    }

    fn slots(&self) -> std::sync::MutexGuard<'_, HashMap<String, Slot>> {
        match self.slots.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// The helpers the broker holds, for status and tests.
    #[must_use]
    pub fn sessions(&self) -> Vec<SessionStatus> {
        let mut out: Vec<SessionStatus> = self
            .slots()
            .iter()
            .map(|(session, slot)| match slot {
                Slot::Idle { generation, .. } => SessionStatus { session: session.clone(), generation: *generation, attached: false },
                Slot::Attached { generation } => SessionStatus { session: session.clone(), generation: *generation, attached: true },
            })
            .collect();
        out.sort_by(|a, b| a.session.cmp(&b.session));
        out
    }

    /// Serves one accepted connection: the handshake, then parking (a
    /// helper) or relaying until either side hangs up (a worker). A refusal
    /// is answered on the connection and returned.
    pub async fn serve_connection<S: Stream>(&self, stream: S, identity: PeerIdentity) -> Result<(), RpcError> {
        let mut link: Parked = BufReader::new(Box::new(stream));
        let (id, method, params) = match read_request(&mut link).await {
            Ok(request) => request,
            Err(e) => return refuse(&mut link, &Value::Null, e).await,
        };
        match self.admit(&method, &params, &identity) {
            Err(e) => refuse(&mut link, &id, e).await,
            Ok(Admitted::Helper) => self.park(link, &id, identity).await,
            Ok(Admitted::Worker { session, generation, helper }) => {
                let result = match write_frame(&mut link, &reply(&id, generation)).await {
                    Ok(()) => {
                        let mut helper = helper.lock_owned().await;
                        relay(&mut link, &mut *helper).await;
                        Ok(())
                    }
                    Err(e) => Err(RpcError::internal(format!("worker link: {e}"))),
                };
                self.release(&session, generation);
                result
            }
        }
    }

    async fn park(&self, link: Parked, id: &Value, identity: PeerIdentity) -> Result<(), RpcError> {
        let generation = self.generations.fetch_add(1, Ordering::Relaxed) + 1;
        let shared: Shared = Arc::new(tokio::sync::Mutex::new(link));
        let mut guard = shared.clone().lock_owned().await;
        let conflict = {
            let mut slots = self.slots();
            if let Some(Slot::Attached { .. }) = slots.get(&identity.session) {
                true
            } else {
                // Replaces (and so closes) an idle helper: a restarted helper.
                slots.insert(identity.session.clone(), Slot::Idle { user: identity.user, generation, link: shared });
                false
            }
        };
        if conflict {
            let e = RpcError::new(error_codes::CONFLICT, format!("session {} has a helper in use", identity.session));
            return refuse(&mut *guard, id, e).await;
        }
        if let Err(e) = write_frame(&mut *guard, &reply(id, generation)).await {
            let mut slots = self.slots();
            if matches!(slots.get(&identity.session), Some(Slot::Idle { generation: g, .. }) if *g == generation) {
                slots.remove(&identity.session);
            }
            return Err(RpcError::internal(format!("helper link: {e}")));
        }
        Ok(())
    }

    fn admit(&self, method: &str, params: &Value, identity: &PeerIdentity) -> Result<Admitted, RpcError> {
        let offered = params.get("brokerProtocol").and_then(Value::as_u64);
        if offered != Some(u64::from(BROKER_PROTOCOL_VERSION)) {
            return Err(RpcError::new(
                error_codes::INCOMPATIBLE_PROTOCOL,
                format!("the broker speaks protocol {BROKER_PROTOCOL_VERSION}; the peer offered {offered:?}"),
            ));
        }
        let session = params
            .get("session")
            .and_then(Value::as_str)
            .filter(|s| !s.is_empty())
            .ok_or_else(|| RpcError::invalid_params("session is required"))?;
        match (method, identity.role) {
            ("broker/register", Role::Helper) if session == identity.session => Ok(Admitted::Helper),
            ("broker/register", Role::Helper) => {
                Err(denied(format!("a helper in session {} cannot register session {session}", identity.session)))
            }
            ("broker/attach", Role::Worker) => {
                let mut slots = self.slots();
                match slots.remove(session) {
                    None => Err(RpcError::new(error_codes::UNAVAILABLE, format!("no desktop helper is running in session {session}"))),
                    Some(Slot::Attached { generation }) => {
                        slots.insert(session.to_owned(), Slot::Attached { generation });
                        Err(RpcError::new(error_codes::CONFLICT, format!("the helper in session {session} is already attached")))
                    }
                    Some(Slot::Idle { user, generation, link }) if user == identity.user => {
                        slots.insert(session.to_owned(), Slot::Attached { generation });
                        Ok(Admitted::Worker { session: session.to_owned(), generation, helper: link })
                    }
                    Some(idle) => {
                        slots.insert(session.to_owned(), idle);
                        Err(denied(format!("the helper in session {session} belongs to another user")))
                    }
                }
            }
            ("broker/register" | "broker/attach", _) => Err(denied(format!("{method} is not allowed for this connection"))),
            (other, _) => Err(RpcError::method_not_found(other)),
        }
    }

    fn release(&self, session: &str, generation: u64) {
        let mut slots = self.slots();
        if matches!(slots.get(session), Some(Slot::Attached { generation: g }) if *g == generation) {
            slots.remove(session);
        }
    }
}

enum Admitted {
    Helper,
    Worker { session: String, generation: u64, helper: Shared },
}

/// Copies both ways until either side hangs up, then closes both.
async fn relay<A: AsyncRead + AsyncWrite + Unpin, B: AsyncRead + AsyncWrite + Unpin>(worker: A, helper: B) {
    let (mut wr, mut ww) = tokio::io::split(worker);
    let (mut hr, mut hw) = tokio::io::split(helper);
    tokio::select! {
        _ = tokio::io::copy(&mut wr, &mut hw) => {}
        _ = tokio::io::copy(&mut hr, &mut ww) => {}
    }
    let _ = hw.shutdown().await;
    let _ = ww.shutdown().await;
}

async fn read_request<R: tokio::io::AsyncBufRead + Unpin>(link: &mut R) -> Result<(Value, String, Value), RpcError> {
    let frame = read_frame(link, MAX_HANDSHAKE_BYTES)
        .await
        .map_err(|e| RpcError::new(error_codes::INVALID_REQUEST, format!("handshake: {e}")))?
        .ok_or_else(|| RpcError::new(error_codes::INVALID_REQUEST, "closed before the handshake"))?;
    let v: Value = serde_json::from_str(&frame).map_err(|e| RpcError::new(error_codes::PARSE_ERROR, format!("handshake: {e}")))?;
    let method =
        v.get("method").and_then(Value::as_str).ok_or_else(|| RpcError::new(error_codes::INVALID_REQUEST, "handshake: no method"))?;
    Ok((v.get("id").cloned().unwrap_or(Value::Null), method.to_owned(), v.get("params").cloned().unwrap_or(Value::Null)))
}

async fn write_frame<W: AsyncWrite + Unpin>(w: &mut W, v: &Value) -> std::io::Result<()> {
    let mut line = serde_json::to_vec(v).map_err(std::io::Error::other)?;
    line.push(b'\n');
    w.write_all(&line).await?;
    w.flush().await
}

async fn handshake<S: Stream>(stream: S, method: &str, session: &str) -> Result<(u64, Link<S>), RpcError> {
    let mut link = BufReader::new(stream);
    let request =
        json!({"jsonrpc": "2.0", "id": 0, "method": method, "params": {"brokerProtocol": BROKER_PROTOCOL_VERSION, "session": session}});
    write_frame(&mut link, &request).await.map_err(|e| RpcError::new(error_codes::UNAVAILABLE, format!("broker: {e}")))?;
    let frame = read_frame(&mut link, MAX_HANDSHAKE_BYTES)
        .await
        .map_err(|e| RpcError::new(error_codes::UNAVAILABLE, format!("broker: {e}")))?
        .ok_or_else(|| RpcError::new(error_codes::UNAVAILABLE, "the broker closed the connection"))?;
    let reply: Value = serde_json::from_str(&frame).map_err(|e| RpcError::new(error_codes::PARSE_ERROR, format!("broker: {e}")))?;
    if let Some(e) = reply.get("error") {
        return Err(serde_json::from_value(e.clone()).unwrap_or_else(|_| RpcError::internal(format!("broker error: {e}"))));
    }
    let generation =
        reply.pointer("/result/generation").and_then(Value::as_u64).ok_or_else(|| RpcError::internal("broker reply has no generation"))?;
    Ok((generation, link))
}

/// The helper side: registers this login session. Serve the backend on the
/// returned link with [`crate::serve_backend`] once a worker attaches.
pub async fn register_helper<S: Stream>(stream: S, session: &str) -> Result<(u64, Link<S>), RpcError> {
    handshake(stream, "broker/register", session).await
}

/// The worker side: attaches to the helper of a login session. Connect a
/// [`crate::RemoteBackend`] over the returned link.
pub async fn attach_worker<S: Stream>(stream: S, session: &str) -> Result<(u64, Link<S>), RpcError> {
    handshake(stream, "broker/attach", session).await
}

fn unreachable_broker(endpoint: &str, e: Option<&std::io::Error>) -> RpcError {
    let why = e.map_or_else(|| "nothing is listening".to_owned(), ToString::to_string);
    RpcError::new(error_codes::UNAVAILABLE, format!("cannot reach the broker at {endpoint}: {why}"))
}

async fn dial_broker(endpoint: &str) -> Result<crate::transport::BoxStream, RpcError> {
    match crate::transport::dial(endpoint).await {
        Ok(Some(stream)) => Ok(stream),
        Ok(None) => Err(unreachable_broker(endpoint, None)),
        Err(e) => Err(unreachable_broker(endpoint, Some(&e))),
    }
}

/// The helper side over the daemon's broker endpoint: dials it and
/// registers `session`.
pub async fn connect_helper(endpoint: &str, session: &str) -> Result<(u64, Link<crate::transport::BoxStream>), RpcError> {
    register_helper(dial_broker(endpoint).await?, session).await
}

/// The worker side over the daemon's broker endpoint: dials it, attaches to
/// the helper of `session` and handshakes the helper protocol.
pub async fn connect_worker(endpoint: &str, session: &str) -> Result<crate::RemoteBackend, RpcError> {
    let (_, link) = attach_worker(dial_broker(endpoint).await?, session).await?;
    let (r, w) = tokio::io::split(link);
    crate::RemoteBackend::connect_streams(r, w)
        .await
        .map_err(|e| RpcError::new(error_codes::UNAVAILABLE, format!("helper handshake through the broker: {}", e.message)))
}
