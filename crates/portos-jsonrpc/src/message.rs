use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

/// JSON-RPC request ID. Strings are preferred (`host:1`); numbers are
/// accepted from peers such as MCP clients.
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
#[serde(untagged)]
pub enum Id {
    Str(String),
    Num(i64),
}

impl Id {
    #[must_use]
    pub fn key(&self) -> String {
        match self {
            Id::Str(s) => s.clone(),
            Id::Num(n) => n.to_string(),
        }
    }
}

pub type ErrorCode = i64;

/// Standard JSON-RPC codes plus the stable Port OS application range.
pub mod error_codes {
    use super::ErrorCode;
    pub const PARSE_ERROR: ErrorCode = -32700;
    pub const INVALID_REQUEST: ErrorCode = -32600;
    pub const METHOD_NOT_FOUND: ErrorCode = -32601;
    pub const INVALID_PARAMS: ErrorCode = -32602;
    pub const INTERNAL_ERROR: ErrorCode = -32603;
    // Application range (-32001..=-32099), stable across releases.
    pub const UNAVAILABLE: ErrorCode = -32001;
    pub const OVERLOADED: ErrorCode = -32002;
    pub const DENIED: ErrorCode = -32003;
    pub const TIMEOUT: ErrorCode = -32004;
    pub const INCOMPATIBLE_PROTOCOL: ErrorCode = -32005;
    pub const OUTCOME_UNKNOWN: ErrorCode = -32006;
    pub const NOT_FOUND: ErrorCode = -32007;
    pub const INVALID_CONFIG: ErrorCode = -32008;
    pub const UNSUPPORTED: ErrorCode = -32009;
    pub const CONFLICT: ErrorCode = -32010;
}

/// A JSON-RPC error object. `data.type` carries the typed name
/// (`UNAVAILABLE`, `DENIED`, ...) for application errors.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, thiserror::Error)]
#[error("{message} (code {code})")]
pub struct RpcError {
    pub code: ErrorCode,
    pub message: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl RpcError {
    #[must_use]
    pub fn new(code: ErrorCode, message: impl Into<String>) -> Self {
        let data = type_name(code).map(|t| json!({ "type": t }));
        Self { code, message: message.into(), data }
    }

    #[must_use]
    pub fn with_data(mut self, key: &str, value: Value) -> Self {
        let mut map = match self.data.take() {
            Some(Value::Object(m)) => m,
            _ => Map::new(),
        };
        map.insert(key.to_owned(), value);
        self.data = Some(Value::Object(map));
        self
    }

    #[must_use]
    pub fn method_not_found(method: &str) -> Self {
        Self::new(error_codes::METHOD_NOT_FOUND, format!("method not found: {method}"))
    }

    #[must_use]
    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(error_codes::INVALID_PARAMS, message)
    }

    #[must_use]
    pub fn internal(message: impl Into<String>) -> Self {
        Self::new(error_codes::INTERNAL_ERROR, message)
    }

    /// The typed name from `data.type`, if present.
    #[must_use]
    pub fn kind(&self) -> Option<&str> {
        self.data.as_ref()?.get("type")?.as_str()
    }
}

fn type_name(code: ErrorCode) -> Option<&'static str> {
    use error_codes as c;
    Some(match code {
        c::UNAVAILABLE => "UNAVAILABLE",
        c::OVERLOADED => "OVERLOADED",
        c::DENIED => "DENIED",
        c::TIMEOUT => "TIMEOUT",
        c::INCOMPATIBLE_PROTOCOL => "INCOMPATIBLE_PROTOCOL",
        c::OUTCOME_UNKNOWN => "OUTCOME_UNKNOWN",
        c::NOT_FOUND => "NOT_FOUND",
        c::INVALID_CONFIG => "INVALID_CONFIG",
        c::UNSUPPORTED => "UNSUPPORTED",
        c::CONFLICT => "CONFLICT",
        _ => return None,
    })
}

/// A classified incoming frame.
#[derive(Debug)]
pub enum Incoming {
    Request { id: Id, method: String, params: Value },
    Notification { method: String, params: Value },
    Response { id: Id, result: Result<Value, RpcError> },
    /// Malformed frame; reply with this error to `id` (`null` when unknown).
    Invalid { id: Option<Id>, error: RpcError },
}

impl Incoming {
    #[must_use]
    pub fn parse(frame: &str) -> Self {
        let value: Value = match serde_json::from_str(frame) {
            Ok(v) => v,
            Err(e) => {
                return Incoming::Invalid {
                    id: None,
                    error: RpcError::new(error_codes::PARSE_ERROR, format!("parse error: {e}")),
                };
            }
        };
        let Value::Object(obj) = value else {
            let message = if value.is_array() {
                "batch requests are not supported by this protocol version"
            } else {
                "a JSON-RPC message must be an object"
            };
            return Incoming::Invalid {
                id: None,
                error: RpcError::new(error_codes::INVALID_REQUEST, message),
            };
        };
        let id = match obj.get("id") {
            None | Some(Value::Null) => None,
            Some(raw) => match serde_json::from_value::<Id>(raw.clone()) {
                Ok(id) => Some(id),
                Err(_) => {
                    return Incoming::Invalid {
                        id: None,
                        error: RpcError::new(error_codes::INVALID_REQUEST, "invalid id"),
                    };
                }
            },
        };
        if obj.get("jsonrpc").and_then(Value::as_str) != Some("2.0") {
            return Incoming::Invalid {
                id,
                error: RpcError::new(error_codes::INVALID_REQUEST, "jsonrpc must be \"2.0\""),
            };
        }
        if let Some(method) = obj.get("method") {
            let Some(method) = method.as_str() else {
                return Incoming::Invalid {
                    id,
                    error: RpcError::new(error_codes::INVALID_REQUEST, "method must be a string"),
                };
            };
            let params = obj.get("params").cloned().unwrap_or(Value::Null);
            return match id {
                Some(id) => Incoming::Request { id, method: method.to_owned(), params },
                None => Incoming::Notification { method: method.to_owned(), params },
            };
        }
        let Some(id) = id else {
            return Incoming::Invalid {
                id: None,
                error: RpcError::new(error_codes::INVALID_REQUEST, "response without id"),
            };
        };
        if let Some(err) = obj.get("error") {
            return match serde_json::from_value::<RpcError>(err.clone()) {
                Ok(e) => Incoming::Response { id, result: Err(e) },
                Err(_) => Incoming::Invalid {
                    id: None,
                    error: RpcError::new(error_codes::INVALID_REQUEST, "malformed error object"),
                },
            };
        }
        match obj.get("result") {
            Some(result) => Incoming::Response { id, result: Ok(result.clone()) },
            None => Incoming::Invalid {
                id: None,
                error: RpcError::new(error_codes::INVALID_REQUEST, "response needs result or error"),
            },
        }
    }
}

pub(crate) fn encode_request(id: &Id, method: &str, params: &Value) -> String {
    json!({"jsonrpc": "2.0", "id": id, "method": method, "params": params}).to_string()
}

pub(crate) fn encode_notification(method: &str, params: &Value) -> String {
    json!({"jsonrpc": "2.0", "method": method, "params": params}).to_string()
}

pub(crate) fn encode_response(id: Option<&Id>, result: &Result<Value, RpcError>) -> String {
    match result {
        Ok(v) => json!({"jsonrpc": "2.0", "id": id, "result": v}).to_string(),
        Err(e) => json!({"jsonrpc": "2.0", "id": id, "error": e}).to_string(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn classifies_messages() {
        assert!(matches!(
            Incoming::parse(r#"{"jsonrpc":"2.0","id":"host:1","method":"x","params":{}}"#),
            Incoming::Request { .. }
        ));
        assert!(matches!(
            Incoming::parse(r#"{"jsonrpc":"2.0","method":"x"}"#),
            Incoming::Notification { .. }
        ));
        assert!(matches!(
            Incoming::parse(r#"{"jsonrpc":"2.0","id":3,"result":null}"#),
            Incoming::Response { result: Ok(Value::Null), .. }
        ));
        assert!(matches!(
            Incoming::parse(r#"{"jsonrpc":"2.0","id":"a","error":{"code":-32001,"message":"m"}}"#),
            Incoming::Response { result: Err(_), .. }
        ));
    }

    #[test]
    fn rejects_batches_and_garbage() {
        let Incoming::Invalid { error, .. } = Incoming::parse("[]") else { panic!() };
        assert_eq!(error.code, error_codes::INVALID_REQUEST);
        assert!(error.message.contains("batch"));
        let Incoming::Invalid { error, .. } = Incoming::parse("{nope") else { panic!() };
        assert_eq!(error.code, error_codes::PARSE_ERROR);
        let Incoming::Invalid { id, .. } = Incoming::parse(r#"{"id":"x","method":"m"}"#) else {
            panic!()
        };
        assert_eq!(id, Some(Id::Str("x".into())));
    }

    #[test]
    fn typed_errors_carry_kind() {
        let e = RpcError::new(error_codes::OUTCOME_UNKNOWN, "lost");
        assert_eq!(e.kind(), Some("OUTCOME_UNKNOWN"));
        assert_eq!(RpcError::internal("x").kind(), None);
    }
}
