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
    pub async fn start(&self, home: &portos_config::Home) -> Result<Value, RpcError> {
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
        let config =
            portos_config::load_config(home).map_err(|e| RpcError::new(error_codes::INVALID_CONFIG, format!("portos.toml: {e}")))?;
        let endpoints = portos_cloud::Endpoints::from_config(&config.device_client)?;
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
