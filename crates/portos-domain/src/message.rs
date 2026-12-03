use serde::{Deserialize, Serialize};
use serde_json::Value;

/// Namespace prefix of the canonical Port OS capability interfaces.
pub const CAPABILITY_PREFIX: &str = "port1/systems/zero/capability-interfaces/";

/// Canonical Port OS message header.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct MessageHeader {
    pub namespace: String,
    pub name: String,
    pub version: String,
}

/// Canonical Port OS message: header plus body.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Message {
    pub header: MessageHeader,
    #[serde(default)]
    pub body: Value,
}

/// A message reference as users and agents type it: `power/turn-off`,
/// `power/turn-off@1.0`, or a full namespace
/// `port1/systems/zero/capability-interfaces/power/turn-off`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MessageRef {
    pub namespace: String,
    pub name: String,
    pub version: Option<String>,
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid message reference {0:?}: expected <capability>/<message>, for example power/turn-off")]
pub struct MessageRefError(pub String);

impl MessageRef {
    pub fn parse(input: &str) -> Result<Self, MessageRefError> {
        let err = || MessageRefError(input.to_owned());
        let (path, version) = match input.split_once('@') {
            Some((p, v)) if !v.is_empty() => (p, Some(v.to_owned())),
            Some(_) => return Err(err()),
            None => (input, None),
        };
        let (interface, name) = path.rsplit_once('/').ok_or_else(err)?;
        if interface.is_empty() || name.is_empty() {
            return Err(err());
        }
        let namespace = if interface.contains('/') {
            interface.to_owned()
        } else {
            format!("{CAPABILITY_PREFIX}{interface}")
        };
        Ok(Self { namespace, name: name.to_owned(), version })
    }

    /// Builds from separate capability and message names (CLI form
    /// `portos devices control <target> power turn-off`).
    pub fn from_parts(capability: &str, message: &str) -> Result<Self, MessageRefError> {
        Self::parse(&format!("{capability}/{message}"))
    }

    /// Resolves to a full message, taking the version from the route's
    /// declared interface when the reference does not pin one.
    #[must_use]
    pub fn into_message(self, interface_version: &str, body: Value) -> Message {
        Message {
            header: MessageHeader {
                namespace: self.namespace,
                name: self.name,
                version: self.version.unwrap_or_else(|| interface_version.to_owned()),
            },
            body,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_short_and_full_refs() {
        let r = MessageRef::parse("power/turn-off").unwrap();
        assert_eq!(r.namespace, "port1/systems/zero/capability-interfaces/power");
        assert_eq!(r.name, "turn-off");
        assert_eq!(r.version, None);
        let r = MessageRef::parse("power/turn-on@1.0").unwrap();
        assert_eq!(r.version.as_deref(), Some("1.0"));
        let r = MessageRef::parse("acme/systems/x/capability-interfaces/fan/spin").unwrap();
        assert_eq!(r.namespace, "acme/systems/x/capability-interfaces/fan");
        for bad in ["power", "/x", "power/", "power/x@"] {
            assert!(MessageRef::parse(bad).is_err(), "{bad}");
        }
        let m = MessageRef::from_parts("power", "turn-off").unwrap().into_message("1.0", Value::Null);
        assert_eq!(m.header.version, "1.0");
    }
}
