//! The gateway connection (architecture plan §8, "Connection, dispatch and
//! synchronization"), independent of the wire format: a [`Gateway`]
//! adapter turns frames into [`RemoteCommand`]s and [`Outbound`]s.
//!
//! The client connects with the current access token, refreshes once on
//! 401, backs off with jitter while the cloud is unreachable, and stops for
//! good when the link is revoked or removed. Remote commands go through the
//! [`LocalDispatch`] with the cloud origin, so local policy (publication,
//! remote control) decides; local control never depends on the connection.

use std::future::Future;
use std::sync::{Arc, Mutex as StdMutex, MutexGuard};
use std::time::Duration;

use portos_jsonrpc::{RpcError, error_codes};
use serde_json::Value;
use tokio::sync::{Notify, mpsc, watch};
use tokio_util::sync::CancellationToken;

use crate::{Event, GrantStore, Http, Outbox, ReplayGuard, Tokens, fail, replay::Begin, unix_now};

/// A command from Port OS Cloud.
#[derive(Debug, Clone, PartialEq)]
pub struct RemoteCommand {
    /// The cloud's stable identity for the command, when the protocol
    /// carries one. Commands with the same identity are applied once.
    pub id: Option<String>,
    /// Opaque to the client; echoed in the reply.
    pub correlation: String,
    /// The local route ID.
    pub route: String,
    /// `namespace/name`, e.g. `power/turn-off`.
    pub message: String,
    pub body: Value,
    /// Unix seconds after which the command must not run.
    pub expires_at: Option<u64>,
}

/// What the client sends.
#[derive(Debug, Clone, PartialEq)]
pub enum Outbound {
    Reply { correlation: String, result: Result<Value, RpcError> },
    Event { seq: u64, event: Event },
}

/// Why a connection attempt failed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ConnectError {
    /// The gateway rejected the access token (HTTP 401).
    Unauthorized,
    /// No connection: network, TLS, or the gateway is down.
    Unavailable(String),
    /// The gateway will not take this computer, and trying again will not
    /// change that (for example, the link has no auth link to connect to).
    Refused(String),
}

/// How an open gateway connection ended.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Closed {
    /// The connection dropped or the gateway asked for a later retry:
    /// reconnect after a backoff.
    Lost,
    /// The gateway ends every connection after a while (at most an hour):
    /// reconnect at once.
    Cycle,
    /// The gateway no longer accepts the access token: refresh it, then
    /// reconnect.
    Unauthorized,
    /// The gateway refused this computer, or another connection for the
    /// same link replaced this one: stop until the link changes.
    Refused(String),
}

/// One open gateway connection.
pub trait GatewaySession: Send + 'static {
    /// The next command; `None` once the connection has closed.
    fn next(&mut self) -> impl Future<Output = Option<RemoteCommand>> + Send;
    fn send(&mut self, out: Outbound) -> impl Future<Output = Result<(), String>> + Send;
    /// Why the connection ended, once [`next`](Self::next) has returned
    /// `None`.
    fn closed(&self) -> Closed {
        Closed::Lost
    }
}

/// Opens gateway connections.
pub trait Gateway: Send + Sync + 'static {
    type Session: GatewaySession;
    fn connect(&self, access_token: &str) -> impl Future<Output = Result<Self::Session, ConnectError>> + Send;
}

/// The local dispatcher, called with the cloud origin.
pub trait LocalDispatch: Send + Sync + 'static {
    fn dispatch(&self, route: &str, message: &str, body: Value) -> impl Future<Output = Result<Value, RpcError>> + Send;
}

/// The device client's lifecycle (architecture plan §8). Linking itself
/// is [`Tokens::link`].
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum State {
    Unlinked,
    LinkedOffline,
    Connecting,
    Online,
    Backoff,
    Revoked,
    /// The gateway refused this computer (see [`Closed::Refused`]).
    Refused,
}

const MAX_BACKOFF_SECS: u64 = 60;
/// Consecutive connections the gateway closes as unauthorized, each after a
/// fresh token, before the client stops.
const MAX_UNAUTHORIZED_CLOSES: u32 = 3;

/// The running device client.
pub struct Client<G: Gateway, H: Http, S: GrantStore, D: LocalDispatch> {
    gateway: G,
    inner: Arc<Inner<H, S, D>>,
    outbox_changed: Arc<Notify>,
    state: watch::Sender<State>,
    unlinked: CancellationToken,
    pairing: Option<crate::Pairing>,
}

struct Inner<H: Http, S: GrantStore, D: LocalDispatch> {
    tokens: Arc<Tokens<H, S>>,
    dispatch: D,
    replay: StdMutex<ReplayGuard>,
    outbox: StdMutex<Outbox>,
}

fn lock<T>(m: &StdMutex<T>) -> MutexGuard<'_, T> {
    m.lock().unwrap_or_else(std::sync::PoisonError::into_inner)
}

fn reason(e: &RpcError) -> &str {
    e.data.as_ref().and_then(|d| d.get("reason")).and_then(Value::as_str).unwrap_or("")
}

impl<G: Gateway, H: Http, S: GrantStore, D: LocalDispatch> Client<G, H, S, D> {
    pub fn new(gateway: G, tokens: Arc<Tokens<H, S>>, dispatch: D, replay: ReplayGuard, outbox: Outbox) -> Self {
        Self {
            gateway,
            inner: Arc::new(Inner { tokens, dispatch, replay: StdMutex::new(replay), outbox: StdMutex::new(outbox) }),
            outbox_changed: Arc::new(Notify::new()),
            state: watch::channel(State::LinkedOffline).0,
            unlinked: CancellationToken::new(),
            pairing: None,
        }
    }

    /// Pairs the link with Port OS Cloud's Port OS Device plugin before
    /// connecting, while its access token has no auth link ([`Tokens::pair`]).
    #[must_use]
    pub fn with_pairing(mut self, pairing: Option<crate::Pairing>) -> Self {
        self.pairing = pairing;
        self
    }

    #[must_use]
    pub fn state(&self) -> watch::Receiver<State> {
        self.state.subscribe()
    }

    /// Queues an event; it is sent now if online, or after the next connect.
    pub fn publish(&self, event: Event) -> Result<(), RpcError> {
        lock(&self.inner.outbox).push(event, unix_now())?;
        self.outbox_changed.notify_one();
        Ok(())
    }

    /// Removes the link and closes the connection. Commands already
    /// running finish; no new remote command is accepted.
    pub async fn unlink(&self) -> Result<crate::Unlinked, RpcError> {
        // Stop taking commands first, then revoke and forget.
        self.unlinked.cancel();
        let unlinked = self.inner.tokens.unlink().await?;
        lock(&self.inner.outbox).clear()?;
        Ok(unlinked)
    }

    /// Connects and serves until `stop`, unlink or revocation.
    pub async fn run(&self, stop: CancellationToken) {
        let mut failures: u32 = 0;
        let mut unauthorized_closes: u32 = 0;
        loop {
            if stop.is_cancelled() || self.unlinked.is_cancelled() || !self.inner.tokens.is_linked().await {
                break;
            }
            self.state.send_replace(State::Connecting);
            let token = match self.token().await {
                Ok(t) => t,
                // Pairing again would be refused the same way.
                Err(e) if matches!(reason(&e), "PAIRING_REFUSED" | "PAIRING_INCOMPLETE") => {
                    tracing::warn!(error = %e.message, "cannot pair with Port OS Cloud");
                    return self.end(State::Refused);
                }
                Err(e) if reason(&e) == "GRANT_REVOKED" => return self.end(State::Revoked),
                Err(e) if reason(&e) == "NOT_LINKED" => break,
                Err(e) => {
                    tracing::warn!(error = %e.message, "cannot get an access token");
                    if !self.backoff(&mut failures, &stop).await {
                        break;
                    }
                    continue;
                }
            };
            match self.gateway.connect(&token).await {
                Ok(session) => {
                    failures = 0;
                    self.state.send_replace(State::Online);
                    tracing::info!("connected to Port OS Cloud");
                    let closed = self.serve(session, &stop).await;
                    self.state.send_replace(State::LinkedOffline);
                    if stop.is_cancelled() || self.unlinked.is_cancelled() {
                        break;
                    }
                    if closed != Closed::Unauthorized {
                        unauthorized_closes = 0;
                    }
                    match closed {
                        Closed::Cycle => {
                            tracing::debug!("the gateway cycled the connection");
                        }
                        Closed::Unauthorized => {
                            unauthorized_closes += 1;
                            if unauthorized_closes >= MAX_UNAUTHORIZED_CLOSES {
                                tracing::warn!("the gateway keeps refusing this computer's tokens; stopping");
                                return self.end(State::Refused);
                            }
                            match self.inner.tokens.refresh_after_unauthorized(&token).await {
                                Ok(_) => {}
                                Err(e) if reason(&e) == "GRANT_REVOKED" => return self.end(State::Revoked),
                                Err(_) => {
                                    if !self.backoff(&mut failures, &stop).await {
                                        break;
                                    }
                                }
                            }
                        }
                        Closed::Refused(why) => {
                            tracing::warn!(reason = %why, "the gateway refused this computer");
                            return self.end(State::Refused);
                        }
                        Closed::Lost => {
                            if !self.backoff(&mut failures, &stop).await {
                                break;
                            }
                        }
                    }
                }
                Err(ConnectError::Unauthorized) => match self.inner.tokens.refresh_after_unauthorized(&token).await {
                    // A fresh token gets one immediate try.
                    Ok(_) if failures == 0 => failures = 1,
                    Ok(_) => {
                        if !self.backoff(&mut failures, &stop).await {
                            break;
                        }
                    }
                    Err(e) if reason(&e) == "GRANT_REVOKED" => return self.end(State::Revoked),
                    Err(_) => {
                        if !self.backoff(&mut failures, &stop).await {
                            break;
                        }
                    }
                },
                Err(ConnectError::Unavailable(e)) => {
                    tracing::warn!(error = %e, "cannot reach the Port OS gateway");
                    if !self.backoff(&mut failures, &stop).await {
                        break;
                    }
                }
                Err(ConnectError::Refused(why)) => {
                    tracing::warn!(reason = %why, "the gateway refused this computer");
                    return self.end(State::Refused);
                }
            }
        }
        let linked = self.inner.tokens.is_linked().await;
        self.end(if linked { State::LinkedOffline } else { State::Unlinked });
    }

    /// The access token to connect with, after pairing when it is asked for.
    async fn token(&self) -> Result<String, RpcError> {
        match &self.pairing {
            Some(pairing) => self.inner.tokens.pair(pairing).await,
            None => self.inner.tokens.access_token().await,
        }
    }

    fn end(&self, state: State) {
        self.state.send_replace(state);
    }

    /// Waits before the next attempt: exponential, at most a minute, with
    /// jitter so many computers do not reconnect at once. False if stopped.
    async fn backoff(&self, failures: &mut u32, stop: &CancellationToken) -> bool {
        self.state.send_replace(State::Backoff);
        let ceiling = (1u64 << (*failures).min(6)).min(MAX_BACKOFF_SECS) * 1000;
        *failures += 1;
        let mut r = [0u8; 2];
        let jitter = getrandom::fill(&mut r).map_or(0, |()| u64::from(u16::from_le_bytes(r)));
        let delay = Duration::from_millis(ceiling / 2 + (ceiling / 2) * jitter / u64::from(u16::MAX));
        tokio::select! {
            () = tokio::time::sleep(delay) => true,
            () = stop.cancelled() => false,
            () = self.unlinked.cancelled() => false,
        }
    }

    async fn serve(&self, mut session: G::Session, stop: &CancellationToken) -> Closed {
        // Reconcile first: whatever waited while offline.
        if self.flush(&mut session).await.is_err() {
            return Closed::Lost;
        }
        let (tx, mut rx) = mpsc::channel::<Outbound>(64);
        loop {
            tokio::select! {
                cmd = session.next() => {
                    let Some(cmd) = cmd else { return session.closed() };
                    // Detached: a command keeps running if the connection
                    // drops, and its result is recorded for a duplicate.
                    let inner = self.inner.clone();
                    let tx = tx.clone();
                    tokio::spawn(async move {
                        let correlation = cmd.correlation.clone();
                        let result = inner.handle(cmd).await;
                        let _ = tx.send(Outbound::Reply { correlation, result }).await;
                    });
                }
                Some(out) = rx.recv() => {
                    if let Err(e) = session.send(out).await {
                        tracing::warn!(error = %e, "gateway connection lost");
                        break;
                    }
                }
                () = self.outbox_changed.notified() => {
                    if self.flush(&mut session).await.is_err() {
                        break;
                    }
                }
                () = stop.cancelled() => break,
                () = self.unlinked.cancelled() => break,
            }
        }
        Closed::Lost
    }

    async fn flush(&self, session: &mut G::Session) -> Result<(), String> {
        let pending = lock(&self.inner.outbox).pending(unix_now());
        for (seq, event) in pending {
            session.send(Outbound::Event { seq, event }).await?;
            if let Err(e) = lock(&self.inner.outbox).ack(seq) {
                tracing::warn!(error = %e.message, "cannot record a sent event");
            }
        }
        Ok(())
    }
}

impl<H: Http, S: GrantStore, D: LocalDispatch> Inner<H, S, D> {
    async fn handle(&self, cmd: RemoteCommand) -> Result<Value, RpcError> {
        let now = unix_now();
        if cmd.expires_at.is_some_and(|t| now >= t) {
            return Err(fail(
                error_codes::TIMEOUT,
                "COMMAND_EXPIRED",
                "the command expired before it reached this computer; nothing was done",
            ));
        }
        if !self.tokens.is_linked().await {
            return Err(fail(error_codes::NOT_FOUND, "NOT_LINKED", "this computer is no longer linked to Port OS Cloud"));
        }
        let Some(id) = cmd.id.as_deref() else {
            return self.dispatch.dispatch(&cmd.route, &cmd.message, cmd.body).await;
        };
        let begun = lock(&self.replay).begin(id, now)?;
        match begun {
            Begin::Done(result) => result,
            Begin::New => {
                let result = self.dispatch.dispatch(&cmd.route, &cmd.message, cmd.body).await;
                if let Err(e) = lock(&self.replay).finish(id, &result) {
                    tracing::warn!(error = %e.message, "cannot record a command's result");
                }
                result
            }
        }
    }
}
