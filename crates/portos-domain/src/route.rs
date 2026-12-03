use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// An interface a route implements, by canonical name and version.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceRef {
    pub name: String,
    pub version: String,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "kebab-case")]
pub enum Availability {
    #[default]
    Ready,
    Degraded,
    Unavailable,
}

/// A route as a plugin worker reports it (`routes/enumerate`).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct WorkerRoute {
    pub native_id: String,
    pub display_name: String,
    pub interfaces: Vec<InterfaceRef>,
    #[serde(default)]
    pub availability: Availability,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub attributes: Map<String, Value>,
    /// What kind of device it is, from the Port OS catalog's ontological
    /// types (`TELEVISION`, `SPEAKER`, `COMPUTER`), most specific first.
    /// Optional; Port OS Cloud uses it when the route is shared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ontological_types: Vec<String>,
    /// Who made it and which model it is, as the device reports them.
    /// Optional and informational: Port OS Cloud shows them when the route
    /// is shared, and nothing matches on them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

/// A route as the local registry exposes it (local API, MCP, CLI).
/// Not a cloud wire schema (architecture plan §4).
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(rename_all = "camelCase")]
pub struct Route {
    pub local_route_id: String,
    pub instance_id: String,
    pub plugin_id: String,
    pub native_id: String,
    pub display_name: String,
    pub interfaces: Vec<InterfaceRef>,
    pub availability: Availability,
    #[serde(default, skip_serializing_if = "Map::is_empty")]
    pub attributes: Map<String, Value>,
    /// What kind of device it is, from the Port OS catalog's ontological
    /// types (`TELEVISION`, `SPEAKER`, `COMPUTER`), most specific first.
    /// Optional; Port OS Cloud uses it when the route is shared.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub ontological_types: Vec<String>,
    /// Who made it and which model it is, as the device reports them.
    /// Optional and informational: Port OS Cloud shows them when the route
    /// is shared, and nothing matches on them.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub manufacturer: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub model: Option<String>,
}

impl Route {
    /// The declared interface for a message namespace, if this route has it.
    #[must_use]
    pub fn interface(&self, namespace: &str) -> Option<&InterfaceRef> {
        self.interfaces.iter().find(|i| i.name == namespace)
    }
}
