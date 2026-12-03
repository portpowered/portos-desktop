//! The runtime as the device client's local dispatcher (architecture plan
//! §8): a remote command takes the same path as a local one, through the
//! route's lane and the same policy, with the cloud origin. Publication and
//! `[desktop] remote_control` are decided here, by the runtime, never by
//! the cloud.

use std::sync::Arc;

use portos_domain::MessageRef;
use portos_jsonrpc::{RpcError, error_codes};
use serde_json::Value;

use crate::{Origin, Runtime};

/// Where a worker's `message/publish` goes: [`Runtime::publish_event`].
pub struct RuntimeEvents(pub std::sync::Weak<Runtime>);

impl portos_plugin_host::EventPublisher for RuntimeEvents {
    fn publish(
        &self,
        instance_id: String,
        native_id: String,
        name: String,
        body: Value,
    ) -> portos_jsonrpc::BoxFuture<Result<(), RpcError>> {
        let rt = self.0.clone();
        Box::pin(async move {
            let rt = rt.upgrade().ok_or_else(|| RpcError::new(error_codes::UNAVAILABLE, "the runtime is shutting down"))?;
            rt.publish_event(&instance_id, &native_id, name, body).await
        })
    }
}

/// [`portos_cloud::LocalDispatch`] for a [`Runtime`].
#[derive(Clone)]
pub struct CloudDispatch(pub Arc<Runtime>);

impl portos_cloud::LocalDispatch for CloudDispatch {
    async fn dispatch(&self, route: &str, message: &str, body: Value) -> Result<Value, RpcError> {
        // The cloud addresses routes by local route ID only: a display name
        // or native ID could match a different route after a local edit.
        let resolved = self.0.resolve(route).await?;
        if resolved.local_route_id != route {
            return Err(RpcError::new(error_codes::NOT_FOUND, format!("no route with the ID {route:?}")));
        }
        let message = MessageRef::parse(message).map_err(|e| RpcError::invalid_params(e.to_string()))?;
        let report = self.0.dispatch(route, message, body, Origin::Cloud, None).await?;
        serde_json::to_value(report).map_err(|e| RpcError::internal(e.to_string()))
    }
}

/// A device-code link run by a long-lived runtime (daemon or embedded
/// app-server) for a local client such as the app (architecture plan §8,
/// M13): `cloud/link` starts it and returns the code at once, the runtime
/// polls the token service in the background, and `cloud/status` shows
/// `linking` until the grant is stored. One link runs at a time; asking
/// again returns the same code.
pub struct Linker {
    state: Arc<tokio::sync::Mutex<LinkState>>,
    stop: tokio_util::sync::CancellationToken,
}

enum LinkState {
    Idle,
    Pending { view: Value, cancel: tokio_util::sync::CancellationToken },
    Failed(RpcError),
}

impl Default for Linker {
    fn default() -> Self {
        Self { state: Arc::new(tokio::sync::Mutex::new(LinkState::Idle)), stop: tokio_util::sync::CancellationToken::new() }
    }
}

impl Drop for Linker {
    fn drop(&mut self) {
        self.stop.cancel();
    }
}

impl Linker {
    /// Starts a link for `home`, or returns the one already waiting.
    /// `on_linked` runs once the grant is stored.
    pub async fn start(
        &self,
        home: &portos_config::Home,
        device_client: &portos_config::model::DeviceClientSection,
        on_linked: impl FnOnce() + Send + 'static,
    ) -> Result<Value, RpcError> {
        let mut state = self.state.lock().await;
        if let LinkState::Pending { view, .. } = &*state {
            return Ok(view.clone());
        }
        if portos_cloud::stored_status(home)?["linked"] == true {
            return Err(RpcError::new(
                error_codes::CONFLICT,
                "this computer is already linked to Port OS Cloud; unlink it first to link it again",
            )
            .with_data("reason", serde_json::json!("ALREADY_LINKED")));
        }
        let endpoints = portos_cloud::Endpoints::from_config(device_client)?;
        let http = portos_cloud::HttpsClient::new()?;
        let key = portos_cloud::DpopKey::generate().map_err(RpcError::internal)?;
        let auth = portos_cloud::start(&http, &endpoints, &key).await?;
        let view = serde_json::json!({
            "linked": false,
            "state": "linking",
            "userCode": auth.user_code,
            "verificationUri": auth.verification_uri,
            "verificationUriComplete": auth.verification_uri_complete,
            "expiresAt": portos_cloud::unix_now() + auth.expires_in,
        });
        let cancel = self.stop.child_token();
        *state = LinkState::Pending { view: view.clone(), cancel: cancel.clone() };
        let (shared, home) = (self.state.clone(), home.clone());
        tokio::spawn(async move {
            let outcome = tokio::select! {
                () = cancel.cancelled() => return,
                r = portos_cloud::poll(&http, &endpoints, &key, &auth) => r,
            };
            let mut state = shared.lock().await;
            // An unlink that cancelled the link while the reply was on its
            // way wins: nothing is stored.
            if cancel.is_cancelled() {
                return;
            }
            let stored = outcome.and_then(|reply| {
                use portos_cloud::GrantStore;
                let grant = portos_cloud::Grant::new(&reply, &key, portos_cloud::unix_now());
                portos_cloud::FileGrantStore::new(&home).save(&grant)
            });
            *state = match stored {
                Ok(()) => {
                    tracing::info!("linked to Port OS Cloud");
                    on_linked();
                    LinkState::Idle
                }
                Err(e) => {
                    tracing::warn!(error = %e.message, "the Port OS Cloud link did not complete");
                    LinkState::Failed(e)
                }
            };
        });
        Ok(view)
    }

    /// Fields `cloud/status` adds while unlinked: the waiting link's code,
    /// or why the last link failed.
    pub async fn status(&self) -> Option<Value> {
        match &*self.state.lock().await {
            LinkState::Idle => None,
            LinkState::Pending { view, .. } => Some(view.clone()),
            LinkState::Failed(e) => Some(serde_json::json!({"lastLinkError": e})),
        }
    }

    /// Abandons a waiting link and forgets a failed one. True if a link was
    /// waiting.
    pub async fn cancel(&self) -> bool {
        let mut state = self.state.lock().await;
        let was_pending = match &*state {
            LinkState::Pending { cancel, .. } => {
                cancel.cancel();
                true
            }
            _ => false,
        };
        *state = LinkState::Idle;
        was_pending
    }
}

type DeviceClient = portos_cloud::Client<portos_cloud::WsGateway, portos_cloud::HttpsClient, portos_cloud::FileGrantStore, CloudDispatch>;

/// The connection to the Port OS device gateway (architecture plan §8,
/// §11a). Only a long-running runtime (daemon or embedded app-server)
/// holds it, and only while the computer is linked and `[device_client]
/// enabled` is true: a one-shot run never connects, because a second
/// socket for the same link would replace the daemon's. Local control
/// never waits for it.
#[derive(Default)]
pub struct Connection {
    held: std::sync::atomic::AtomicBool,
    running: tokio::sync::Mutex<Option<Running>>,
}

struct Running {
    client: Arc<DeviceClient>,
    stop: tokio_util::sync::CancellationToken,
    task: tokio::task::JoinHandle<()>,
    /// The settings it runs with; a change restarts it.
    config: portos_config::model::DeviceClientSection,
}

impl Running {
    async fn stop(self) {
        self.stop.cancel();
        let _ = self.task.await;
    }
}

/// What the connection should run with now: the `[device_client]`
/// settings when enabled and linked.
/// The connection's settings when the accepted configuration enables the
/// device client and the home is linked.
async fn wanted(rt: &Runtime) -> Option<portos_config::model::DeviceClientSection> {
    let config = rt.config().await?;
    let linked = portos_cloud::stored_status(rt.home()).ok()?["linked"] == true;
    (config.device_client.enabled && linked).then_some(config.device_client)
}

fn state_name(state: portos_cloud::State) -> &'static str {
    use portos_cloud::State;
    match state {
        State::Unlinked => "unlinked",
        State::LinkedOffline | State::Backoff => "offline",
        State::Connecting => "connecting",
        State::Online => "online",
        State::Revoked => "revoked",
        State::Refused => "refused",
    }
}

impl Connection {
    /// Lets this runtime hold the connection; then [`sync`](Self::sync).
    /// Whether a daemon or app-server called [`hold`](Self::hold).
    pub fn is_held(&self) -> bool {
        self.held.load(std::sync::atomic::Ordering::SeqCst)
    }

    pub async fn hold(&self, rt: &Arc<Runtime>) {
        self.held.store(true, std::sync::atomic::Ordering::SeqCst);
        self.sync(rt).await;
    }

    /// Starts, stops or restarts the connection to match the link and the
    /// configuration. A connection that ended by itself (revoked, refused)
    /// stays ended until the settings or the link change.
    pub async fn sync(&self, rt: &Arc<Runtime>) {
        if !self.held.load(std::sync::atomic::Ordering::SeqCst) {
            return;
        }
        let mut running = self.running.lock().await;
        let wanted = wanted(rt).await;
        if running.as_ref().is_some_and(|r| wanted.as_ref() != Some(&r.config))
            && let Some(r) = running.take()
        {
            r.stop().await;
            tracing::info!("disconnected from Port OS Cloud");
        }
        if running.is_none()
            && let Some(config) = wanted
        {
            match start(rt, config) {
                Ok(r) => *running = Some(r),
                Err(e) => tracing::warn!(error = %e.message, "cannot start the Port OS Cloud connection"),
            }
        }
    }

    /// Restarts it, for a new link.
    pub async fn restart(&self, rt: &Arc<Runtime>) {
        if let Some(r) = self.running.lock().await.take() {
            r.stop().await;
        }
        self.sync(rt).await;
    }

    /// Unlinks through the running client, which closes the connection
    /// first; `None` when none is running.
    pub async fn unlink(&self) -> Option<Result<portos_cloud::Unlinked, RpcError>> {
        let r = self.running.lock().await.take()?;
        let unlinked = r.client.unlink().await;
        r.stop().await;
        Some(unlinked)
    }

    /// Queues an event in the running client's outbox, which stores it
    /// before this returns. Without a running client (not linked, the
    /// device client off, or a one-shot run) nothing would deliver it, so
    /// it is refused rather than kept.
    pub async fn publish(&self, event: portos_cloud::Event) -> Result<(), RpcError> {
        let running = self.running.lock().await;
        let Some(r) = running.as_ref() else {
            return Err(RpcError::new(
                error_codes::UNAVAILABLE,
                "this runtime holds no Port OS Cloud connection (not linked, [device_client] off, or a one-shot run); the event was not kept",
            )
            .with_data("reason", serde_json::json!("NOT_CONNECTED")));
        };
        r.client.publish(event)
    }

    /// Stops it for good (runtime shutdown).
    pub async fn stop(&self) {
        self.held.store(false, std::sync::atomic::Ordering::SeqCst);
        if let Some(r) = self.running.lock().await.take() {
            r.stop().await;
        }
    }

    /// The `connection` field of `cloud/status`: `None` when this runtime
    /// does not hold one (a one-shot run).
    pub async fn status(&self, rt: &Runtime) -> Option<&'static str> {
        if !self.held.load(std::sync::atomic::Ordering::SeqCst) {
            return None;
        }
        if let Some(r) = self.running.lock().await.as_ref() {
            return Some(state_name(*r.client.state().borrow()));
        }
        let enabled = rt.config().await.is_some_and(|c| c.device_client.enabled);
        Some(if enabled { "offline" } else { "disabled" })
    }
}

fn start(rt: &Arc<Runtime>, config: portos_config::model::DeviceClientSection) -> Result<Running, RpcError> {
    let home = rt.home();
    let endpoints = portos_cloud::Endpoints::from_config(&config)?;
    let gateway = portos_cloud::WsGateway::from_config(&config)?;
    let tokens =
        Arc::new(portos_cloud::Tokens::open(portos_cloud::HttpsClient::new()?, endpoints, portos_cloud::FileGrantStore::new(home))?);
    let replay = portos_cloud::ReplayGuard::open(home)?;
    let outbox = portos_cloud::Outbox::open(home, portos_cloud::OutboxLimits::default())?;
    let client = Arc::new(portos_cloud::Client::new(gateway, tokens, CloudDispatch(rt.clone()), replay, outbox));
    let stop = tokio_util::sync::CancellationToken::new();
    let task = {
        let (client, stop) = (client.clone(), stop.clone());
        // Subscribed before the client runs, so no change is missed between
        // the first snapshot and the first event.
        let forward = forward_events(Arc::downgrade(rt), rt.subscribe_shared(), client.state(), client.clone(), stop.clone());
        tokio::spawn(async move {
            tokio::join!(client.run(stop), forward);
        })
    };
    tracing::info!("connecting to Port OS Cloud");
    Ok(Running { client, stop, task, config })
}

/// Sends the attributes of shared routes to Port OS Cloud (architecture
/// plan §8): every change as it happens, and every shared route's last
/// known values each time the connection comes online, so the cloud starts
/// from current state rather than from whatever happened while offline.
/// The outbox coalesces, so a value is sent once even if both carry it.
async fn forward_events(
    rt: std::sync::Weak<Runtime>,
    mut changes: tokio::sync::broadcast::Receiver<crate::SharedAttributes>,
    mut state: tokio::sync::watch::Receiver<portos_cloud::State>,
    client: Arc<DeviceClient>,
    stop: tokio_util::sync::CancellationToken,
) {
    use tokio::sync::broadcast::error::RecvError;
    loop {
        let batch = tokio::select! {
            () = stop.cancelled() => return,
            changed = state.changed() => {
                if changed.is_err() {
                    return;
                }
                if *state.borrow_and_update() != portos_cloud::State::Online {
                    continue;
                }
                let Some(rt) = rt.upgrade() else { return };
                rt.shared_snapshot().await
            }
            change = changes.recv() => match change {
                Ok(change) => vec![change],
                // Changes were dropped: the current values replace them.
                Err(RecvError::Lagged(_)) => {
                    let Some(rt) = rt.upgrade() else { return };
                    rt.shared_snapshot().await
                }
                Err(RecvError::Closed) => return,
            },
        };
        for event in batch.iter().flat_map(events) {
            if let Err(e) = client.publish(event) {
                tracing::warn!(error = %e.message, "cannot queue an event for Port OS Cloud");
            }
        }
    }
}

/// The outbox events for one route's attributes. An attribute is sent when
/// it is named for a capability interface the route has (`power`), or as
/// `interface/attribute`; anything else is the plugin's own and stays local.
fn events(shared: &crate::SharedAttributes) -> Vec<portos_cloud::Event> {
    shared
        .attributes
        .iter()
        .filter(|(name, _)| {
            name.contains('/') || shared.interfaces.iter().any(|i| i.strip_prefix(portos_domain::CAPABILITY_PREFIX) == Some(name.as_str()))
        })
        .map(|(name, value)| portos_cloud::Event::Attribute { route: shared.route.clone(), name: name.clone(), value: value.clone() })
        .collect()
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn only_attributes_of_the_routes_interfaces_are_sent() {
        let shared = crate::SharedAttributes {
            route: "r1".into(),
            interfaces: vec![format!("{}power", portos_domain::CAPABILITY_PREFIX)],
            attributes: serde_json::from_value(json!({"power": "on", "brightness": 5, "power/state": "on", "vendor": 1})).unwrap(),
        };
        let names: Vec<String> = events(&shared)
            .into_iter()
            .map(|e| match e {
                portos_cloud::Event::Attribute { route, name, .. } => {
                    assert_eq!(route, "r1");
                    name
                }
                other @ portos_cloud::Event::Important { .. } => panic!("{other:?}"),
            })
            .collect();
        assert_eq!(names, ["power", "power/state"]);
    }
}
