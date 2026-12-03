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
