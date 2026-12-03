//! Rust SDK for native plugin workers (architecture plan §5 and §7).
//!
//! Implement [`Plugin`] with the vendor or OS logic and call [`run_stdio`].
//! The SDK handles framing, correlation, protocol negotiation, instance
//! binding checks and graceful shutdown; the plugin only implements
//! operations. The Python SDK (M6) mirrors this shape.

use std::future::Future;
use std::sync::{Arc, Mutex};
use std::time::Duration;

use portos_domain::protocol::{
    AttributesChanged, AttributesQueryParams, ConfigValidateParams, DispatchParams, DispatchResult, HealthResult, HealthStatus,
    InitializeParams, InitializeResult, InstanceRef, InstanceStartParams, MediaCommitParams, MediaCreateParams, MediaCreateResult,
    MediaObject, PROTOCOL_VERSION, RequestProgress, RoutesChanged, RoutesEnumerateResult, SecretGetParams, methods,
};
use portos_jsonrpc::{BoxFuture, CallError, Handler, Limits, Peer};
pub use portos_jsonrpc::{RpcError, error_codes};
use serde_json::{Map, Value, json};
use sha2::Digest as _;
use tokio::io::{AsyncRead, AsyncWrite};

tokio::task_local! {
    /// The `dispatchId` of the `message/dispatch` being handled.
    static DISPATCH_ID: String;
}

/// Host-facing services available to a started instance.
#[derive(Clone)]
pub struct Context {
    peer: Peer,
    instance_id: String,
    /// The host offered a media store (`hostCapabilities.media`).
    media: bool,
}

impl Context {
    #[must_use]
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    /// Reports observed attribute values (coalescible snapshot).
    pub async fn publish_attributes(&self, native_id: &str, revision: u64, attributes: Map<String, Value>) {
        let change = AttributesChanged { instance_id: self.instance_id.clone(), native_id: native_id.to_owned(), revision, attributes };
        if let Ok(v) = serde_json::to_value(change) {
            let _ = self.peer.notify(methods::ATTRIBUTES_CHANGED, v).await;
        }
    }

    /// Tells the host how the request being handled is going
    /// (`request/progress`): a short `message`, and how much is done as a
    /// `fraction` from 0 to 1. Best effort, and only from the task that
    /// handles the request (such as within [`Plugin::dispatch`]); elsewhere
    /// it does nothing. It changes no deadline.
    pub async fn progress(&self, message: Option<&str>, fraction: Option<f64>) {
        let Some(id) = portos_jsonrpc::current_request_id() else { return };
        let progress = RequestProgress {
            instance_id: self.instance_id.clone(),
            id: json!(id),
            dispatch_id: DISPATCH_ID.try_with(Clone::clone).ok(),
            message: message.map(str::to_owned),
            fraction,
        };
        if let Ok(v) = serde_json::to_value(progress) {
            let _ = self.peer.notify(methods::REQUEST_PROGRESS, v).await;
        }
    }

    /// Tells the host the route inventory changed; it re-enumerates.
    pub async fn routes_changed(&self, revision: u64) {
        let change = RoutesChanged { instance_id: self.instance_id.clone(), revision };
        if let Ok(v) = serde_json::to_value(change) {
            let _ = self.peer.notify(methods::ROUTES_CHANGED, v).await;
        }
    }

    /// Publishes an event of one route that must not be lost, named
    /// `interface/event` (`message/publish`). Returns once the host has
    /// stored it for delivery to Port OS Cloud; an error means it was not
    /// kept.
    pub async fn publish_event(&self, native_id: &str, name: &str, body: Value) -> Result<(), RpcError> {
        let params = portos_domain::protocol::MessagePublishParams {
            instance_id: self.instance_id.clone(),
            native_id: native_id.to_owned(),
            name: name.to_owned(),
            body,
        };
        self.peer
            .request(methods::MESSAGE_PUBLISH, json!(params), Some(Duration::from_secs(10)))
            .await
            .map_err(CallError::into_rpc_error)?;
        Ok(())
    }

    /// Drops the host connection immediately, as a crash would. For tests
    /// and unrecoverable errors; prefer returning typed errors.
    pub async fn abort(&self) {
        self.peer.close().await;
    }

    /// Reads a secret declared in the plugin manifest.
    pub async fn secret(&self, name: &str) -> Result<String, RpcError> {
        let params = SecretGetParams { instance_id: self.instance_id.clone(), name: name.to_owned() };
        let v = self
            .peer
            .request(methods::SECRET_GET, json!(params), Some(Duration::from_secs(10)))
            .await
            .map_err(CallError::into_rpc_error)?;
        v.get("value").and_then(Value::as_str).map(str::to_owned).ok_or_else(|| RpcError::internal("malformed secret/get result"))
    }

    /// Whether the host stores media for this worker.
    #[must_use]
    pub fn supports_media(&self) -> bool {
        self.media
    }

    /// Stores one media object with the host (`media/create`, write,
    /// `media/commit`) and returns it; its `url` goes in a `MediaContent`
    /// for `responseFormat: URL`. `UNSUPPORTED` when the host has no store.
    pub async fn store_media(&self, mime_type: &str, bytes: &[u8]) -> Result<MediaObject, RpcError> {
        if !self.media {
            return Err(RpcError::new(error_codes::UNSUPPORTED, "the host does not store media for this worker"));
        }
        let timeout = Some(Duration::from_secs(30));
        let create =
            MediaCreateParams { instance_id: self.instance_id.clone(), mime_type: mime_type.to_owned(), byte_length: bytes.len() as u64 };
        let v = self.peer.request(methods::MEDIA_CREATE, json!(create), timeout).await.map_err(CallError::into_rpc_error)?;
        let created: MediaCreateResult =
            serde_json::from_value(v).map_err(|e| RpcError::internal(format!("malformed media/create result: {e}")))?;
        tokio::fs::write(&created.path, bytes).await.map_err(|e| RpcError::internal(format!("cannot write the media destination: {e}")))?;
        let sha256 = sha2::Sha256::digest(bytes).iter().fold(String::with_capacity(64), |mut s, b| {
            use std::fmt::Write as _;
            let _ = write!(s, "{b:02x}");
            s
        });
        let commit = MediaCommitParams { instance_id: self.instance_id.clone(), media_id: created.media_id, sha256 };
        let v = self.peer.request(methods::MEDIA_COMMIT, json!(commit), timeout).await.map_err(CallError::into_rpc_error)?;
        serde_json::from_value(v).map_err(|e| RpcError::internal(format!("malformed media/commit result: {e}")))
    }
}

/// Operations a plugin implements. One worker serves one instance.
pub trait Plugin: Send + Sync + 'static {
    /// Checks settings beyond what the plugin's `config.schema.json` can
    /// say, before `start` (`config/validate`). It must not change
    /// anything. Return `INVALID_CONFIG` to refuse them; the default
    /// accepts all.
    fn validate_config(&self, _config: &Value) -> impl Future<Output = Result<(), RpcError>> + Send {
        async { Ok(()) }
    }

    /// Prepares the instance. Must finish only once routes can be enumerated
    /// (or the instance reports a typed degraded condition).
    fn start(&self, ctx: Context, params: InstanceStartParams) -> impl Future<Output = Result<(), RpcError>> + Send;

    /// The complete, authoritative route inventory.
    fn routes(&self) -> impl Future<Output = Result<RoutesEnumerateResult, RpcError>> + Send;

    /// Performs one canonical message against one native route.
    fn dispatch(&self, params: DispatchParams) -> impl Future<Output = Result<DispatchResult, RpcError>> + Send;

    fn query_attributes(&self, _params: AttributesQueryParams) -> impl Future<Output = Result<Map<String, Value>, RpcError>> + Send {
        async { Err(RpcError::new(error_codes::UNSUPPORTED, "attributes/query is not supported by this plugin")) }
    }

    fn health(&self) -> impl Future<Output = HealthResult> + Send {
        async { HealthResult { status: HealthStatus::Ok, detail: None } }
    }

    /// Graceful, idempotent stop.
    fn stop(&self) -> impl Future<Output = ()> + Send {
        async {}
    }
}

#[derive(Default)]
struct State {
    initialized: bool,
    instance: Option<String>,
    host_media: bool,
}

struct SdkHandler<P> {
    plugin: Arc<P>,
    version: String,
    state: Arc<Mutex<State>>,
}

impl<P> SdkHandler<P> {
    fn state(&self) -> std::sync::MutexGuard<'_, State> {
        match self.state.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    fn bound(&self, params: &Value) -> Result<(), RpcError> {
        let claimed = params.get("instanceId").and_then(Value::as_str).unwrap_or_default();
        match &self.state().instance {
            Some(id) if id == claimed => Ok(()),
            Some(id) => Err(RpcError::new(error_codes::DENIED, format!("worker serves instance {id:?}, not {claimed:?}"))),
            None => Err(RpcError::new(error_codes::UNAVAILABLE, "instance not started")),
        }
    }
}

fn parse<T: serde::de::DeserializeOwned>(params: Value) -> Result<T, RpcError> {
    serde_json::from_value(params).map_err(|e| RpcError::invalid_params(e.to_string()))
}

fn to_value<T: serde::Serialize>(v: &T) -> Result<Value, RpcError> {
    serde_json::to_value(v).map_err(|e| RpcError::internal(e.to_string()))
}

impl<P: Plugin> Handler for SdkHandler<P> {
    fn request(&self, peer: Peer, method: String, params: Value) -> BoxFuture<Result<Value, RpcError>> {
        let plugin = self.plugin.clone();
        let version = self.version.clone();
        let state = self.state.clone();
        if method != methods::INITIALIZE && method != methods::SHUTDOWN && !self.state().initialized {
            return Box::pin(async { Err(RpcError::new(error_codes::UNAVAILABLE, "initialize first")) });
        }
        let needs_binding = matches!(
            method.as_str(),
            methods::INSTANCE_STOP
                | methods::INSTANCE_HEALTH
                | methods::ROUTES_ENUMERATE
                | methods::ATTRIBUTES_QUERY
                | methods::MESSAGE_DISPATCH
        );
        if needs_binding && let Err(e) = self.bound(&params) {
            return Box::pin(async move { Err(e) });
        }
        Box::pin(async move {
            match method.as_str() {
                methods::INITIALIZE => {
                    let p: InitializeParams = parse(params)?;
                    if !p.supported_protocol_versions.contains(&PROTOCOL_VERSION) {
                        return Err(RpcError::new(
                            error_codes::INCOMPATIBLE_PROTOCOL,
                            format!("plugin speaks protocol {PROTOCOL_VERSION}; host offered {:?}", p.supported_protocol_versions),
                        ));
                    }
                    if let Ok(mut s) = state.lock() {
                        s.initialized = true;
                        s.host_media = p.host_capabilities.get("media") == Some(&Value::Bool(true));
                    }
                    to_value(&InitializeResult {
                        protocol_version: PROTOCOL_VERSION,
                        plugin_version: version,
                        max_concurrent_requests: None,
                    })
                }
                methods::PLUGIN_DESCRIBE => Ok(json!({ "pluginVersion": version, "sdk": "rust", "sdkVersion": env!("CARGO_PKG_VERSION") })),
                methods::CONFIG_VALIDATE => {
                    let p: ConfigValidateParams = parse(params)?;
                    plugin.validate_config(&p.config).await?;
                    Ok(json!({}))
                }
                methods::INSTANCE_START => {
                    let p: InstanceStartParams = parse(params)?;
                    {
                        let mut s = state.lock().map_err(|_| RpcError::internal("state poisoned"))?;
                        match &s.instance {
                            Some(id) if *id != p.instance_id => {
                                return Err(RpcError::new(error_codes::CONFLICT, format!("worker already serves instance {id:?}")));
                            }
                            _ => s.instance = Some(p.instance_id.clone()),
                        }
                    }
                    let media = state.lock().is_ok_and(|s| s.host_media);
                    let ctx = Context { peer, instance_id: p.instance_id.clone(), media };
                    plugin.start(ctx, p).await?;
                    Ok(json!({}))
                }
                methods::INSTANCE_STOP => {
                    plugin.stop().await;
                    Ok(json!({}))
                }
                methods::INSTANCE_HEALTH => to_value(&plugin.health().await),
                methods::ROUTES_ENUMERATE => to_value(&plugin.routes().await?),
                methods::ATTRIBUTES_QUERY => Ok(json!({ "attributes": plugin.query_attributes(parse(params)?).await? })),
                methods::MESSAGE_DISPATCH => {
                    let p: DispatchParams = parse(params)?;
                    to_value(&DISPATCH_ID.scope(p.dispatch_id.clone(), plugin.dispatch(p)).await?)
                }
                methods::SHUTDOWN => {
                    plugin.stop().await;
                    // Reply first, then close so the host sees a clean EOF.
                    tokio::spawn(async move {
                        tokio::time::sleep(Duration::from_millis(20)).await;
                        peer.close().await;
                    });
                    Ok(Value::Null)
                }
                other => Err(RpcError::method_not_found(other)),
            }
        })
    }
}

/// Serves a plugin over arbitrary streams; returns the worker-side peer.
pub fn serve<P, R, W>(plugin: P, version: &str, reader: R, writer: W) -> Peer
where
    P: Plugin,
    R: AsyncRead + Unpin + Send + 'static,
    W: AsyncWrite + Unpin + Send + 'static,
{
    let handler = SdkHandler { plugin: Arc::new(plugin), version: version.to_owned(), state: Arc::default() };
    // A request the host gave up on is cancelled: its future is dropped.
    let limits = Limits { cancel_method: Some(methods::REQUEST_CANCEL), ..Limits::default() };
    Peer::spawn(reader, writer, "worker", Arc::new(handler), limits)
}

/// Serves a plugin on stdin/stdout until the host closes the stream or asks
/// it to shut down. Diagnostics must go to stderr; stdout is protocol-only.
pub async fn run_stdio<P: Plugin>(plugin: P, version: &str) {
    let peer = serve(plugin, version, tokio::io::stdin(), tokio::io::stdout());
    peer.closed().await;
    peer.close().await;
}

/// Convenience for building a `Completed` dispatch result.
#[must_use]
pub fn completed() -> DispatchResult {
    DispatchResult { outcome: portos_domain::protocol::Outcome::Completed, response: None }
}

/// Extracts `instanceId` for plugins that need it outside the SDK.
#[must_use]
pub fn instance_ref(instance_id: &str) -> InstanceRef {
    InstanceRef { instance_id: instance_id.to_owned() }
}
