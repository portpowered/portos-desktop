use std::sync::Arc;
use std::time::Duration;

use portos_domain::protocol::{
    AttributesChanged, AttributesQueryParams, DispatchParams, DispatchResult, HealthResult, InitializeParams, InitializeResult,
    InstanceRef, InstanceStartParams, PROTOCOL_VERSION, RoutesChanged, RoutesEnumerateResult, SecretGetParams, methods,
};
use portos_jsonrpc::{BoxFuture, CallError, Handler, Peer, RpcError, error_codes};
use serde::Serialize;
use serde::de::DeserializeOwned;
use serde_json::{Map, Value, json};
use tokio::sync::{Mutex, mpsc};

use crate::spawn::{Spawner, WorkerProcess, WorkerSpec};

/// Events a worker generation reports to the runtime.
#[derive(Debug, Clone, PartialEq)]
pub enum WorkerEvent {
    RoutesChanged {
        instance_id: String,
        generation_id: String,
        revision: u64,
    },
    AttributesChanged {
        instance_id: String,
        generation_id: String,
        change: AttributesChanged,
    },
    /// The worker's protocol stream closed (exit, crash or stop).
    Exited {
        instance_id: String,
        generation_id: String,
    },
}

/// Resolves `secret/get` for a worker. The host has already checked the
/// instance binding and the manifest's declared secret names.
pub trait SecretResolver: Send + Sync + 'static {
    fn get(&self, instance_id: &str, name: &str) -> Result<String, RpcError>;
}

#[derive(Debug, thiserror::Error)]
pub enum WorkerError {
    #[error("failed to start worker: {0}")]
    Spawn(#[from] std::io::Error),
    #[error("worker {step} failed: {error}")]
    Handshake { step: &'static str, error: RpcError },
    #[error("worker speaks protocol {0}; host speaks {PROTOCOL_VERSION}")]
    Incompatible(u32),
}

/// One running worker generation.
pub struct Worker {
    instance_id: String,
    generation_id: String,
    peer: Peer,
    process: Mutex<WorkerProcess>,
    init: InitializeResult,
    spec: WorkerSpec,
}

impl Worker {
    /// Spawns a worker, runs `initialize`/`initialized`, `instance/start`
    /// and the first `routes/enumerate`. On any failure the process is killed.
    pub async fn start(
        spawner: &dyn Spawner,
        spec: WorkerSpec,
        generation_id: String,
        start: InstanceStartParams,
        events: mpsc::Sender<WorkerEvent>,
        secrets: Arc<dyn SecretResolver>,
    ) -> Result<(Worker, RoutesEnumerateResult), WorkerError> {
        let io = spawner.spawn(&spec)?;
        let handler = Arc::new(HostHandler {
            instance_id: spec.instance_id.clone(),
            generation_id: generation_id.clone(),
            allowed_secrets: spec.allowed_secrets.clone(),
            events: events.clone(),
            secrets,
        });
        let peer = Peer::spawn(io.reader, io.writer, "host", handler, spec.limits);
        tokio::spawn({
            let peer = peer.clone();
            let (instance_id, generation_id) = (spec.instance_id.clone(), generation_id.clone());
            async move {
                peer.closed().await;
                let _ = events.send(WorkerEvent::Exited { instance_id, generation_id }).await;
            }
        });
        let mut process = io.process;
        match handshake(&peer, &spec, &generation_id, start).await {
            Ok((init, routes)) => Ok((
                Worker { instance_id: spec.instance_id.clone(), generation_id, peer, process: Mutex::new(process), init, spec },
                routes,
            )),
            Err(e) => {
                peer.close().await;
                process.kill().await;
                Err(e)
            }
        }
    }

    #[must_use]
    pub fn instance_id(&self) -> &str {
        &self.instance_id
    }

    #[must_use]
    pub fn generation_id(&self) -> &str {
        &self.generation_id
    }

    #[must_use]
    pub fn plugin_version(&self) -> &str {
        &self.init.plugin_version
    }

    #[must_use]
    pub fn is_alive(&self) -> bool {
        !self.peer.is_closed()
    }

    /// Resolves when the worker's protocol stream closes.
    pub async fn exited(&self) {
        self.peer.closed().await;
    }

    pub async fn enumerate_routes(&self) -> Result<RoutesEnumerateResult, RpcError> {
        self.call(methods::ROUTES_ENUMERATE, &self.instance_ref(), self.spec.startup_timeout).await
    }

    /// Dispatches a message. A lost worker or timeout after sending is
    /// `OUTCOME_UNKNOWN`: the side effect may have happened, so callers must
    /// not blindly retry.
    pub async fn dispatch(&self, params: DispatchParams) -> Result<DispatchResult, RpcError> {
        let budget = Duration::from_millis(params.timeout_ms) + Duration::from_millis(500);
        let value = serde_json::to_value(&params).map_err(|e| RpcError::internal(e.to_string()))?;
        let raw = self.peer.request(methods::MESSAGE_DISPATCH, value, Some(budget)).await.map_err(CallError::into_outcome_error)?;
        decode(methods::MESSAGE_DISPATCH, raw)
    }

    pub async fn query_attributes(&self, native_id: &str, names: Vec<String>) -> Result<Map<String, Value>, RpcError> {
        let params = AttributesQueryParams { instance_id: self.instance_id.clone(), native_id: native_id.to_owned(), names };
        let v: Value = self.call(methods::ATTRIBUTES_QUERY, &params, self.spec.startup_timeout).await?;
        match v.get("attributes").cloned().unwrap_or(v) {
            Value::Object(m) => Ok(m),
            _ => Err(RpcError::internal("attributes/query returned a non-object")),
        }
    }

    pub async fn health(&self) -> Result<HealthResult, RpcError> {
        self.call(methods::INSTANCE_HEALTH, &self.instance_ref(), Duration::from_secs(5)).await
    }

    /// Graceful, idempotent stop: `instance/stop`, `shutdown`, close stdin,
    /// wait for exit within the shutdown budget, then kill.
    pub async fn stop(&self) {
        let budget = self.spec.shutdown_timeout;
        if !self.peer.is_closed() {
            let _ = self.peer.request(methods::INSTANCE_STOP, json!(self.instance_ref()), Some(budget)).await;
            let _ = self.peer.request(methods::SHUTDOWN, Value::Null, Some(budget)).await;
        }
        self.peer.close().await;
        let code = self.process.lock().await.wait_or_kill(budget).await;
        tracing::debug!(instance = %self.instance_id, generation = %self.generation_id, ?code, "worker stopped");
    }

    /// Immediate kill, for revocation or a wedged worker.
    pub async fn kill(&self) {
        self.peer.close().await;
        self.process.lock().await.kill().await;
    }

    fn instance_ref(&self) -> InstanceRef {
        InstanceRef { instance_id: self.instance_id.clone() }
    }

    async fn call<P: Serialize, R: DeserializeOwned>(&self, method: &'static str, params: &P, timeout: Duration) -> Result<R, RpcError> {
        call(&self.peer, method, params, timeout).await
    }
}

async fn handshake(
    peer: &Peer,
    spec: &WorkerSpec,
    generation_id: &str,
    start: InstanceStartParams,
) -> Result<(InitializeResult, RoutesEnumerateResult), WorkerError> {
    let timeout = spec.startup_timeout;
    let mut caps = Map::new();
    caps.insert("secrets".into(), Value::Bool(!spec.allowed_secrets.is_empty()));
    caps.insert("media".into(), Value::Bool(false));
    let init_params = InitializeParams {
        supported_protocol_versions: vec![PROTOCOL_VERSION],
        host_version: env!("CARGO_PKG_VERSION").to_owned(),
        generation_id: generation_id.to_owned(),
        host_capabilities: caps,
    };
    let init: InitializeResult = call(peer, methods::INITIALIZE, &init_params, timeout)
        .await
        .map_err(|error| WorkerError::Handshake { step: "initialize", error })?;
    if init.protocol_version != PROTOCOL_VERSION {
        return Err(WorkerError::Incompatible(init.protocol_version));
    }
    peer.notify(methods::INITIALIZED, json!({}))
        .await
        .map_err(|e| WorkerError::Handshake { step: "initialized", error: e.into_rpc_error() })?;
    let _: Value = call(peer, methods::INSTANCE_START, &start, timeout)
        .await
        .map_err(|error| WorkerError::Handshake { step: "instance/start", error })?;
    let routes: RoutesEnumerateResult =
        call(peer, methods::ROUTES_ENUMERATE, &InstanceRef { instance_id: spec.instance_id.clone() }, timeout)
            .await
            .map_err(|error| WorkerError::Handshake { step: "routes/enumerate", error })?;
    Ok((init, routes))
}

async fn call<P: Serialize, R: DeserializeOwned>(peer: &Peer, method: &'static str, params: &P, timeout: Duration) -> Result<R, RpcError> {
    let value = serde_json::to_value(params).map_err(|e| RpcError::internal(e.to_string()))?;
    let raw = peer.request(method, value, Some(timeout)).await.map_err(CallError::into_rpc_error)?;
    decode(method, raw)
}

fn decode<R: DeserializeOwned>(method: &str, raw: Value) -> Result<R, RpcError> {
    serde_json::from_value(raw).map_err(|e| RpcError::internal(format!("malformed {method} result from worker: {e}")))
}

/// Handles calls a worker makes to the host.
struct HostHandler {
    instance_id: String,
    generation_id: String,
    allowed_secrets: Vec<String>,
    events: mpsc::Sender<WorkerEvent>,
    secrets: Arc<dyn SecretResolver>,
}

impl HostHandler {
    fn check_binding(&self, claimed: &str) -> Result<(), RpcError> {
        if claimed == self.instance_id {
            Ok(())
        } else {
            Err(RpcError::new(error_codes::DENIED, format!("worker is bound to instance {:?}, not {claimed:?}", self.instance_id)))
        }
    }
}

impl Handler for HostHandler {
    fn request(&self, _peer: Peer, method: String, params: Value) -> BoxFuture<Result<Value, RpcError>> {
        let result = match method.as_str() {
            methods::SECRET_GET => {
                serde_json::from_value::<SecretGetParams>(params).map_err(|e| RpcError::invalid_params(e.to_string())).and_then(|p| {
                    self.check_binding(&p.instance_id)?;
                    if !self.allowed_secrets.contains(&p.name) {
                        return Err(RpcError::new(
                            error_codes::DENIED,
                            format!("secret {:?} is not declared in the plugin manifest", p.name),
                        ));
                    }
                    self.secrets.get(&p.instance_id, &p.name).map(|v| json!({ "value": v }))
                })
            }
            methods::MESSAGE_PUBLISH => Err(RpcError::new(
                error_codes::UNSUPPORTED,
                "message/publish needs the durable event outbox, which arrives with the device client (M3)",
            )),
            other => Err(RpcError::method_not_found(other)),
        };
        Box::pin(async move { result })
    }

    fn notification(&self, _peer: Peer, method: String, params: Value) -> BoxFuture<()> {
        let event = match method.as_str() {
            methods::ROUTES_CHANGED => serde_json::from_value::<RoutesChanged>(params)
                .ok()
                .filter(|c| self.check_binding(&c.instance_id).is_ok())
                .map(|c| WorkerEvent::RoutesChanged {
                    instance_id: c.instance_id,
                    generation_id: self.generation_id.clone(),
                    revision: c.revision,
                }),
            methods::ATTRIBUTES_CHANGED => serde_json::from_value::<AttributesChanged>(params)
                .ok()
                .filter(|c| self.check_binding(&c.instance_id).is_ok())
                .map(|change| WorkerEvent::AttributesChanged {
                    instance_id: change.instance_id.clone(),
                    generation_id: self.generation_id.clone(),
                    change,
                }),
            _ => None,
        };
        if event.is_none() {
            tracing::debug!(instance = %self.instance_id, %method, "ignoring unknown or mis-bound worker notification");
        }
        let events = self.events.clone();
        Box::pin(async move {
            if let Some(event) = event {
                // Bounded: coalescible snapshots are dropped under backpressure.
                if events.try_send(event).is_err() {
                    tracing::warn!("dropping worker event: runtime event queue full");
                }
            }
        })
    }
}

#[cfg(test)]
#[allow(clippy::unwrap_used, clippy::expect_used, clippy::panic)]
mod tests {
    use super::*;

    /// Returns `<instance>:<name>`, so a test sees whose secret it got.
    struct EchoSecrets;
    impl SecretResolver for EchoSecrets {
        fn get(&self, instance_id: &str, name: &str) -> Result<String, RpcError> {
            Ok(format!("{instance_id}:{name}"))
        }
    }

    fn handler() -> HostHandler {
        let (events, _) = mpsc::channel(1);
        HostHandler {
            instance_id: "a".into(),
            generation_id: "gen-1".into(),
            allowed_secrets: vec!["api-key".into()],
            events,
            secrets: Arc::new(EchoSecrets),
        }
    }

    async fn get(h: &HostHandler, instance_id: &str, name: &str) -> Result<Value, RpcError> {
        let (r, w) = tokio::io::duplex(64);
        let peer = Peer::spawn(r, w, "test", Arc::new(portos_jsonrpc::NoopHandler), portos_jsonrpc::Limits::default());
        h.request(peer, methods::SECRET_GET.to_owned(), json!({"instanceId": instance_id, "name": name})).await
    }

    /// F24: a worker gets only its own instance's declared secrets; asking
    /// for another instance's, or an undeclared name, is denied.
    #[tokio::test]
    async fn f24_secret_requests_are_bound_to_the_instance_and_manifest() {
        let h = handler();
        assert_eq!(get(&h, "a", "api-key").await.unwrap(), json!({"value": "a:api-key"}));
        let err = get(&h, "b", "api-key").await.unwrap_err();
        assert_eq!(err.kind(), Some("DENIED"), "{err:?}");
        assert!(err.message.contains("bound to instance"), "{}", err.message);
        let err = get(&h, "a", "other").await.unwrap_err();
        assert_eq!(err.kind(), Some("DENIED"), "{err:?}");
        assert!(err.message.contains("not declared"), "{}", err.message);
        assert_eq!(get(&h, "a", "../a").await.unwrap_err().kind(), Some("DENIED"));
    }
}
