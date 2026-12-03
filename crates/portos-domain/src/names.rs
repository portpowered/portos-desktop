/// Error for an invalid instance, plugin or native identifier.
#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("invalid {what} {value:?}: use 1-63 characters of a-z, 0-9, '-' or '_', starting with a letter or digit")]
pub struct NameError {
    pub what: &'static str,
    pub value: String,
}

/// Validates a config-level identifier (instance IDs, plugin IDs).
///
/// Identifiers become directory names and route-ID components, so they are
/// restricted to a portable, path-safe alphabet.
pub fn validate_name(what: &'static str, value: &str) -> Result<(), NameError> {
    let ok = !value.is_empty()
        && value.len() <= 63
        && value
            .bytes()
            .next()
            .is_some_and(|b| b.is_ascii_lowercase() || b.is_ascii_digit())
        && value
            .bytes()
            .all(|b| b.is_ascii_lowercase() || b.is_ascii_digit() || b == b'-' || b == b'_');
    if ok {
        Ok(())
    } else {
        Err(NameError { what, value: value.to_owned() })
    }
}

/// Stable local route identity: `local:<installation>:<instance>:<native>`.
///
/// Derived from persistent identities only, never from IP addresses or
/// discovery order (architecture plan §4).
#[must_use]
pub fn local_route_id(installation_id: &str, instance_id: &str, native_id: &str) -> String {
    format!("local:{installation_id}:{instance_id}:{native_id}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn names() {
        assert!(validate_name("instance", "hue-home").is_ok());
        assert!(validate_name("instance", "a_1").is_ok());
        for bad in ["", "-x", "Hue", "a/b", "..", "a b", &"x".repeat(64)] {
            assert!(validate_name("instance", bad).is_err(), "{bad}");
        }
    }
}
