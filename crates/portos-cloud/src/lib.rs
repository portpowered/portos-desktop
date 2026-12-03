//! The built-in Port OS device client (architecture plan §8), enrollment
//! and credentials half: the OAuth device-code link with DPoP, the stored
//! grant, and token refresh with a single owner. The gateway connection
//! builds on [`Tokens`].
//!
//! The wire format follows the Port OS token service and its Go CLI:
//! `POST {auth}/auth/device-authorization` with `client_id`,
//! `device_pubkey`, `scope` and `resource`, then the device-code grant and
//! the refresh-token grant at `POST {auth}/auth/token`, each request with a
//! fresh DPoP proof from the same key. Access tokens are plain Bearer.
//!
//! HTTP is injected ([`Http`]), so every rule here is tested against a
//! scripted token service.

mod dpop;
mod files;
mod gateway;
mod grant;
mod outbox;
mod replay;

#[cfg(test)]
mod tests;

use std::future::Future;
use std::time::Duration;

use portos_jsonrpc::{RpcError, error_codes};
use serde::Deserialize;
use serde_json::{Value, json};
use tokio::sync::Mutex;

pub use dpop::{DpopKey, thumbprint_of, unix_now};
pub use gateway::{Client, ConnectError, Gateway, GatewaySession, LocalDispatch, Outbound, RemoteCommand, State};
pub use grant::{FileGrantStore, Grant, GrantStore};
pub use outbox::{Event, Outbox, OutboxLimits};
pub use replay::{Begin, ReplayGuard};

/// `cloud/status` fields for a grant. Never includes a token.
fn status_of(grant: Option<&Grant>) -> Value {
    match grant {
        Some(g) => json!({"linked": true, "state": "linked-offline", "scope": g.scope, "accessTokenExpiresAt": g.expires_at}),
        None => json!({"linked": false, "state": "unlinked"}),
    }
}

/// The link stored in `home`, for `cloud/status` while no client runs.
pub fn stored_status(home: &portos_config::Home) -> Result<Value, RpcError> {
    Ok(status_of(FileGrantStore::new(home).load()?.as_ref()))
}

/// Removes the link stored in `home`: the grant and the events waiting to
/// be sent for it, so none reaches a later link. True if there was one; an
/// unreadable grant counts and is removed too. The server is not told:
/// revoking there needs the HTTP transport, so until then the computer is
/// also removed on the Port OS website. Use [`Client::unlink`] instead
/// while a client is running.
pub fn forget(home: &portos_config::Home) -> Result<bool, RpcError> {
    let store = FileGrantStore::new(home);
    let had = !matches!(store.load(), Ok(None));
    store.clear()?;
    files::remove(&outbox::path(home))?;
    Ok(had)
}

/// The pre-registered public client for the desktop app
/// (`port1/systems/zero`). Device-code and refresh grants only, no secret.
pub const CLIENT_ID: &str = "port1/systems/zero/oauth-clients/desktop";

/// The device's scopes: what a linked computer needs to publish its
/// endpoints and take messages. No MCP audience.
pub const SCOPES: [&str; 4] = ["endpoint:read", "endpoint:write", "message:read", "message:send"];

const DEVICE_CODE_GRANT: &str = "urn:ietf:params:oauth:grant-type:device_code";

/// Refresh this long before the access token expires.
const EXPIRY_MARGIN_SECS: u64 = 60;

/// The token service's slowest polling interval we accept, so a bad
/// `interval` cannot stall a link for longer than its code lives.
const MAX_INTERVAL_SECS: u64 = 60;

/// Where the token service is.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Endpoints {
    /// The auth base URL, e.g. `https://portoperatingsystem.com`.
    pub auth_base: String,
    /// The protected resource tokens are for (RFC 8707): the REST API base.
    pub resource: String,
}

impl Endpoints {
    #[must_use]
    pub fn device_authorization(&self) -> String {
        format!("{}/auth/device-authorization", self.auth_base.trim_end_matches('/'))
    }

    #[must_use]
    pub fn token(&self) -> String {
        format!("{}/auth/token", self.auth_base.trim_end_matches('/'))
    }
}

/// An HTTP reply: status and body.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct HttpReply {
    pub status: u16,
    pub body: Vec<u8>,
}

/// The network boundary. `Err` means no reply arrived (connection,
/// TLS, timeout), so the request may or may not have been processed.
pub trait Http: Send + Sync + 'static {
    /// POSTs `form` as `application/x-www-form-urlencoded`, with a `DPoP`
    /// header when given.
    fn post_form(&self, url: &str, form: &[(&str, &str)], dpop: Option<&str>) -> impl Future<Output = Result<HttpReply, String>> + Send;
}

fn fail(code: i64, reason: &str, message: impl Into<String>) -> RpcError {
    RpcError::new(code, message).with_data("reason", json!(reason))
}

fn unreachable_cloud(e: &str) -> RpcError {
    fail(error_codes::UNAVAILABLE, "CLOUD_UNREACHABLE", format!("cannot reach Port OS Cloud: {e}"))
}

/// What the device-authorization endpoint returns. `Debug` leaves out the
/// device code.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct DeviceAuthorization {
    pub device_code: String,
    pub user_code: String,
    pub verification_uri: String,
    #[serde(default)]
    pub verification_uri_complete: Option<String>,
    pub expires_in: u64,
    #[serde(default = "default_interval")]
    pub interval: u64,
}

fn default_interval() -> u64 {
    5
}

impl std::fmt::Debug for DeviceAuthorization {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("DeviceAuthorization")
            .field("user_code", &self.user_code)
            .field("verification_uri", &self.verification_uri)
            .field("expires_in", &self.expires_in)
            .field("interval", &self.interval)
            .finish_non_exhaustive()
    }
}

/// A successful token reply.
#[derive(Clone, PartialEq, Eq, Deserialize)]
pub struct TokenReply {
    pub access_token: String,
    #[serde(default)]
    pub refresh_token: Option<String>,
    #[serde(default)]
    pub token_type: Option<String>,
    #[serde(default)]
    pub expires_in: u64,
    #[serde(default)]
    pub scope: Option<String>,
}

#[derive(Deserialize)]
struct OAuthError {
    error: String,
    #[serde(default)]
    error_description: Option<String>,
}

enum TokenOutcome {
    Issued(TokenReply),
    Refused(OAuthError),
}

async fn token_request<H: Http>(http: &H, endpoints: &Endpoints, key: &DpopKey, form: &[(&str, &str)]) -> Result<TokenOutcome, RpcError> {
    let url = endpoints.token();
    let proof = key.proof("POST", &url).map_err(RpcError::internal)?;
    let reply = http.post_form(&url, form, Some(&proof)).await.map_err(|e| unreachable_cloud(&e))?;
    if reply.status == 200 {
        return serde_json::from_slice(&reply.body)
            .map(TokenOutcome::Issued)
            .map_err(|e| fail(error_codes::UNAVAILABLE, "CLOUD_REJECTED", format!("the token service sent an unreadable reply: {e}")));
    }
    serde_json::from_slice(&reply.body)
        .map(TokenOutcome::Refused)
        .map_err(|_| fail(error_codes::UNAVAILABLE, "CLOUD_REJECTED", format!("the token service answered HTTP {}", reply.status)))
}

fn rejected(e: &OAuthError) -> RpcError {
    let detail = e.error_description.as_deref().map_or_else(String::new, |d| format!(": {d}"));
    fail(error_codes::UNAVAILABLE, "CLOUD_REJECTED", format!("the token service refused the request ({}{detail})", e.error))
        .with_data("oauthError", json!(e.error))
}

/// Starts a device authorization for `key`. Show the user code and
/// verification URI, then [`poll`].
pub async fn start<H: Http>(http: &H, endpoints: &Endpoints, key: &DpopKey) -> Result<DeviceAuthorization, RpcError> {
    let url = endpoints.device_authorization();
    let proof = key.proof("POST", &url).map_err(RpcError::internal)?;
    let pubkey = key.device_pubkey();
    let scope = SCOPES.join(" ");
    let form = [
        ("client_id", CLIENT_ID),
        ("device_pubkey", pubkey.as_str()),
        ("scope", scope.as_str()),
        ("resource", endpoints.resource.as_str()),
    ];
    let reply = http.post_form(&url, &form, Some(&proof)).await.map_err(|e| unreachable_cloud(&e))?;
    if reply.status != 200 {
        return Err(match serde_json::from_slice::<OAuthError>(&reply.body) {
            Ok(e) => rejected(&e),
            Err(_) => fail(error_codes::UNAVAILABLE, "CLOUD_REJECTED", format!("device authorization answered HTTP {}", reply.status)),
        });
    }
    serde_json::from_slice(&reply.body)
        .map_err(|e| fail(error_codes::UNAVAILABLE, "CLOUD_REJECTED", format!("device authorization sent an unreadable reply: {e}")))
}

/// Polls the token endpoint until the user approves, denies, or the code
/// expires (RFC 8628 §3.5): `authorization_pending` waits `interval`,
/// `slow_down` adds five seconds to it. Deadlines use the monotonic clock.
pub async fn poll<H: Http>(http: &H, endpoints: &Endpoints, key: &DpopKey, auth: &DeviceAuthorization) -> Result<TokenReply, RpcError> {
    let deadline = tokio::time::Instant::now() + Duration::from_secs(auth.expires_in);
    let mut interval = auth.interval.clamp(1, MAX_INTERVAL_SECS);
    let form = [
        ("grant_type", DEVICE_CODE_GRANT),
        ("device_code", auth.device_code.as_str()),
        ("client_id", CLIENT_ID),
        ("resource", endpoints.resource.as_str()),
    ];
    loop {
        match token_request(http, endpoints, key, &form).await? {
            TokenOutcome::Issued(reply) => return Ok(reply),
            TokenOutcome::Refused(e) => match e.error.as_str() {
                "authorization_pending" => {}
                "slow_down" => interval = (interval + 5).min(MAX_INTERVAL_SECS),
                "expired_token" => return Err(expired()),
                "access_denied" => return Err(fail(error_codes::DENIED, "LINK_DENIED", "the link was declined in the browser")),
                _ => return Err(rejected(&e)),
            },
        }
        let next = tokio::time::Instant::now() + Duration::from_secs(interval);
        if next >= deadline {
            return Err(expired());
        }
        tokio::time::sleep_until(next).await;
    }
}

fn expired() -> RpcError {
    fail(error_codes::TIMEOUT, "LINK_EXPIRED", "the link code expired before it was approved; run `portos cloud link` again")
}

fn not_linked() -> RpcError {
    fail(error_codes::NOT_FOUND, "NOT_LINKED", "this computer is not linked to Port OS Cloud; run `portos cloud link`")
}

/// The device's credentials: the stored grant and its refresh, with one
/// owner. Every caller that needs a token goes through here, so a refresh
/// token is used once even when many requests fail with 401 at once.
pub struct Tokens<H: Http, S: GrantStore> {
    http: H,
    endpoints: Endpoints,
    store: S,
    grant: Mutex<Option<Grant>>,
}

impl<H: Http, S: GrantStore> Tokens<H, S> {
    /// Loads the stored grant, if any.
    pub fn open(http: H, endpoints: Endpoints, store: S) -> Result<Self, RpcError> {
        let grant = store.load()?;
        Ok(Self { http, endpoints, store, grant: Mutex::new(grant) })
    }

    /// Runs the whole link: a fresh key, device authorization, `show` with
    /// the code for the user, polling, then the grant is stored.
    pub async fn link(&self, show: impl FnOnce(&DeviceAuthorization)) -> Result<(), RpcError> {
        let key = DpopKey::generate().map_err(RpcError::internal)?;
        let auth = start(&self.http, &self.endpoints, &key).await?;
        show(&auth);
        let reply = poll(&self.http, &self.endpoints, &key, &auth).await?;
        let grant = Grant::new(&reply, &key, unix_now());
        let mut slot = self.grant.lock().await;
        self.store.save(&grant)?;
        *slot = Some(grant);
        tracing::info!("linked to Port OS Cloud");
        Ok(())
    }

    /// Whether a grant is stored.
    pub async fn is_linked(&self) -> bool {
        self.grant.lock().await.is_some()
    }

    /// `cloud/status` fields. Never includes a token.
    pub async fn status(&self) -> Value {
        status_of(self.grant.lock().await.as_ref())
    }

    /// A current access token, refreshed first when it is about to expire.
    pub async fn access_token(&self) -> Result<String, RpcError> {
        let mut slot = self.grant.lock().await;
        let grant = slot.as_ref().ok_or_else(not_linked)?;
        if grant.expires_at > unix_now() + EXPIRY_MARGIN_SECS {
            return Ok(grant.access_token.clone());
        }
        self.refresh_locked(&mut slot).await
    }

    /// After the cloud answered 401 to `rejected`: refreshes, unless another
    /// caller already replaced that token, in which case its replacement is
    /// returned without a second refresh.
    pub async fn refresh_after_unauthorized(&self, rejected: &str) -> Result<String, RpcError> {
        let mut slot = self.grant.lock().await;
        let grant = slot.as_ref().ok_or_else(not_linked)?;
        if grant.access_token != rejected {
            return Ok(grant.access_token.clone());
        }
        self.refresh_locked(&mut slot).await
    }

    /// Forgets the grant locally. Local devices are untouched.
    pub async fn unlink(&self) -> Result<bool, RpcError> {
        let mut slot = self.grant.lock().await;
        self.store.clear()?;
        Ok(slot.take().is_some())
    }

    async fn refresh_locked(&self, slot: &mut Option<Grant>) -> Result<String, RpcError> {
        let Some(grant) = slot.as_ref() else { return Err(not_linked()) };
        let Some(refresh_token) = grant.refresh_token.clone() else {
            return Err(self.revoke(slot, "the access token expired and there is no refresh token; run `portos cloud link` again"));
        };
        let key = grant.key()?;
        let form = [
            ("grant_type", "refresh_token"),
            ("refresh_token", refresh_token.as_str()),
            ("client_id", CLIENT_ID),
            ("resource", self.endpoints.resource.as_str()),
        ];
        match token_request(&self.http, &self.endpoints, &key, &form).await? {
            TokenOutcome::Issued(reply) => {
                let mut next = Grant::new(&reply, &key, unix_now());
                if next.refresh_token.is_none() {
                    next.refresh_token = Some(refresh_token);
                }
                let token = next.access_token.clone();
                // The old refresh token may be spent now: keep the new grant
                // in memory even if writing it fails.
                let saved = self.store.save(&next);
                *slot = Some(next);
                saved?;
                tracing::debug!("access token refreshed");
                Ok(token)
            }
            TokenOutcome::Refused(e) if e.error == "invalid_grant" => {
                Err(self.revoke(slot, "Port OS Cloud no longer accepts this computer's link; run `portos cloud link` again"))
            }
            TokenOutcome::Refused(e) => Err(rejected(&e)),
        }
    }

    fn revoke(&self, slot: &mut Option<Grant>, message: &str) -> RpcError {
        *slot = None;
        if let Err(e) = self.store.clear() {
            tracing::warn!(error = %e.message, "cannot remove the revoked grant");
        }
        tracing::warn!("cloud link revoked");
        fail(error_codes::DENIED, "GRANT_REVOKED", message)
    }
}
