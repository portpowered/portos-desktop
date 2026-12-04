use serde::{Deserialize, Serialize};
use serde_json::{Map, Value};

/// An interface a route implements, by canonical name and version.
#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct InterfaceRef {
    pub name: String,
    pub version: String,
    /// The interface's inbound messages the route implements, when only
    /// some of them; `None` for all.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub messages: Option<Vec<String>>,
    /// The interface's configuration for this route, such as what a printer
    /// accepts, as the interface defines it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub configuration: Option<Map<String, Value>>,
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
    /// The device's hardware (MAC) addresses, so two routes for one device
    /// can be told to be the same. As a plugin sends them; the runtime keeps
    /// only those [`normalize_mac`] accepts.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mac_addresses: Vec<String>,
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
    /// The device's hardware (MAC) addresses, normalized: lower case,
    /// colon-separated, universally administered unicast only.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub mac_addresses: Vec<String>,
}

impl Route {
    /// The declared interface for a message namespace, if this route has it.
    #[must_use]
    pub fn interface(&self, namespace: &str) -> Option<&InterfaceRef> {
        self.interfaces.iter().find(|i| i.name == namespace)
    }
}

/// A MAC address in the one form routes carry (`00:0e:58:a0:b1:c2`), or
/// `None` when `raw` is not one that names a device's hardware. Six octets
/// separated by `:` or `-`, or twelve hex digits, in either case. Refused:
/// all zeros, group (multicast) addresses, and locally administered ones,
/// such as the private addresses phones and computers make up per network,
/// which name no hardware and change.
#[must_use]
pub fn normalize_mac(raw: &str) -> Option<String> {
    let raw = raw.trim();
    let hex: String = if raw.len() == 12 {
        raw.to_owned()
    } else {
        let parts: Vec<&str> = raw.split([':', '-']).collect();
        if parts.len() != 6 || parts.iter().any(|p| p.len() != 2) {
            return None;
        }
        parts.concat()
    };
    if hex.len() != 12 || !hex.bytes().all(|b| b.is_ascii_hexdigit()) {
        return None;
    }
    let hex = hex.to_ascii_lowercase();
    let first = u8::from_str_radix(&hex[..2], 16).ok()?;
    if first & 0b11 != 0 || hex.bytes().all(|b| b == b'0') {
        return None;
    }
    let octets: Vec<&str> = (0..6).map(|i| &hex[i * 2..i * 2 + 2]).collect();
    Some(octets.join(":"))
}

#[cfg(test)]
mod tests {
    use super::normalize_mac;

    #[test]
    fn only_hardware_mac_addresses_are_kept_in_one_form() {
        for raw in ["00:0e:58:A0:B1:C2", "00-0e-58-a0-b1-c2", "000e58A0B1C2", " 00:0e:58:a0:b1:c2 "] {
            assert_eq!(normalize_mac(raw).as_deref(), Some("00:0e:58:a0:b1:c2"), "{raw}");
        }
        for raw in [
            "00:00:00:00:00:00", // what a TV says when it hides its address
            "09:00:00:00:00:71", // group (multicast) bit set
            "a2:00:00:00:00:72", // locally administered (a private address)
            "00:0e:58:a0:b1",
            "00:0e:58:a0:b1:c2:00",
            "00:0e:58:a0:b1:zz",
            "000e:58a0:b1c2",
            "",
            "rincon_000e58a0b1c201400",
        ] {
            assert_eq!(normalize_mac(raw), None, "{raw}");
        }
    }
}
