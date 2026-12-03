//! Local plugin protocol v1 (architecture plan §5): method names and
//! request/response shapes. JSON field names are camelCase on the wire.

use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

use crate::message::Message;
use crate::route::WorkerRoute;

/// The only protocol version this host speaks.
pub const PROTOCOL_VERSION: u32 = 1;

pub mod methods {
    pub const INITIALIZE: &str = "initialize";
    pub const INITIALIZED: &str = "initialized";
    pub const PLUGIN_DESCRIBE: &str = "plugin/describe";
    pub const CONFIG_VALIDATE: &str = "config/validate";
    pub const INSTANCE_START: &str = "instance/start";
    pub const INSTANCE_STOP: &str = "instance/stop";
    pub const INSTANCE_HEALTH: &str = "instance/health";
    pub const ROUTES_ENUMERATE: &str = "routes/enumerate";
    pub const ROUTES_CHANGED: &str = "routes/changed";
    pub const ATTRIBUTES_QUERY: &str = "attributes/query";
    pub const ATTRIBUTES_CHANGED: &str = "attributes/changed";
    pub const MESSAGE_DISPATCH: &str = "message/dispatch";
    pub const MESSAGE_PUBLISH: &str = "message/publish";
    pub const REQUEST_PROGRESS: &str = "request/progress";
    pub const REQUEST_CANCEL: &str = "request/cancel";
    pub const SECRET_GET: &str = "secret/get";
    pub const MEDIA_CREATE: &str = "media/create";
    pub const MEDIA_COMMIT: &str = "media/commit";
    pub const SHUTDOWN: &str = "shutdown";
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeParams {
    pub supported_protocol_versions: Vec<u32>,
    pub host_version: String,
    pub generation_id: String,
    #[serde(default)]
    pub host_capabilities: Map<String, Value>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub protocol_version: u32,
    pub plugin_version: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_concurrent_requests: Option<u32>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceStartParams {
    pub instance_id: String,
    pub config_revision: String,
    pub data_directory: String,
    pub config: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct InstanceRef {
    pub instance_id: String,
}

/// `config/validate`: settings the host has checked against the plugin's
/// schema, for the plugin's own checks before `instance/start`.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct ConfigValidateParams {
    pub instance_id: String,
    pub config: Value,
}

/// `request/progress` from a worker: how a request the host sent it is
/// going. Best effort; it changes no deadline.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RequestProgress {
    pub instance_id: String,
    /// The JSON-RPC `id` of the request it is about.
    pub id: Value,
    /// For a `message/dispatch`, its `dispatchId`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub dispatch_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub message: Option<String>,
    /// How much is done, from 0 to 1.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub fraction: Option<f64>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum HealthStatus {
    Ok,
    Degraded,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct HealthResult {
    pub status: HealthStatus,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub detail: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutesEnumerateResult {
    pub revision: u64,
    pub routes: Vec<WorkerRoute>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct RoutesChanged {
    pub instance_id: String,
    pub revision: u64,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttributesQueryParams {
    pub instance_id: String,
    pub native_id: String,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub names: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct AttributesChanged {
    pub instance_id: String,
    pub native_id: String,
    pub revision: u64,
    pub attributes: Map<String, Value>,
}

/// `message/dispatch` params. `localRouteId` here is the plugin's native
/// route ID; the host maps registry IDs before dispatching.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchParams {
    pub instance_id: String,
    pub local_route_id: String,
    pub dispatch_id: String,
    pub timeout_ms: u64,
    pub message: Message,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Outcome {
    /// The side effect happened.
    Completed,
    /// Accepted for asynchronous processing; not the same as completed.
    Accepted,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct DispatchResult {
    pub outcome: Outcome,
    /// Optional response message (for example `get-snapshot-response`).
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub response: Option<Message>,
}

/// `message/publish`: an event of one route that must not be lost, named
/// `interface/event`. The host answers once the event is stored for
/// delivery, or with a typed error.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MessagePublishParams {
    pub instance_id: String,
    pub native_id: String,
    pub name: String,
    #[serde(default)]
    pub body: Value,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct SecretGetParams {
    pub instance_id: String,
    pub name: String,
}

/// `media/create`: a worker asks the host for a bounded, host-owned file to
/// write one media object into (architecture plan §10, media contract).
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaCreateParams {
    pub instance_id: String,
    pub mime_type: String,
    /// The exact size the worker will write.
    pub byte_length: u64,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaCreateResult {
    pub media_id: String,
    /// Where to write the bytes: a new, empty file the host created. Only
    /// this file; the host checks it on commit.
    pub path: String,
}

/// `media/commit`: the worker has written the file; the host verifies its
/// size, type and SHA-256 and turns it into a media object.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaCommitParams {
    pub instance_id: String,
    pub media_id: String,
    /// Lowercase hex.
    pub sha256: String,
}

/// A committed media object. `url` (`portos-media:<mediaId>`) is what a
/// `MediaContent` carries for `responseFormat: URL`; local clients read the
/// bytes with the local API's `media/get` until it expires.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct MediaObject {
    pub media_id: String,
    pub mime_type: String,
    pub byte_length: u64,
    pub sha256: String,
    pub url: String,
    /// Unix seconds.
    pub expires_at: u64,
}

/// The URL scheme of local media objects.
pub const MEDIA_URL_SCHEME: &str = "portos-media:";

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn dispatch_matches_plan_example() {
        let raw = json!({"instanceId":"hue-home","localRouteId":"light-123","dispatchId":"dispatch-789","timeoutMs":5000,
            "message":{"header":{"namespace":"port1/systems/zero/capability-interfaces/power","name":"turn-on","version":"1.0"},"body":{}}});
        let p: DispatchParams = serde_json::from_value(raw.clone()).unwrap();
        assert_eq!(p.message.header.name, "turn-on");
        assert_eq!(serde_json::to_value(&p).unwrap(), raw);
        let r: DispatchResult = serde_json::from_value(json!({"outcome":"completed"})).unwrap();
        assert_eq!(r.outcome, Outcome::Completed);
    }

    #[test]
    fn initialize_tolerates_unknown_fields() {
        let r: InitializeResult =
            serde_json::from_value(json!({"protocolVersion":1,"pluginVersion":"0.1.0","maxConcurrentRequests":8,"future":true})).unwrap();
        assert_eq!(r.max_concurrent_requests, Some(8));
    }
}
