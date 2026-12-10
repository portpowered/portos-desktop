//! Documented exit codes (docs/guides/cli.md).

use std::fmt::Write as _;

use portos_jsonrpc::RpcError;

pub const FAILURE: u8 = 1;
/// Usage errors (also clap's code).
pub const USAGE: u8 = 2;
pub const INVALID_CONFIG: u8 = 3;
/// `--no-ephemeral` and no daemon is running.
pub const NO_DAEMON: u8 = 4;
/// Another runtime owns the home and is not answering, or a daemon is already running.
pub const HOME_BUSY: u8 = 5;
/// The command was sent but its effect is unknown; check state before retrying.
pub const OUTCOME_UNKNOWN: u8 = 6;
/// No device matched, or the name matched several.
pub const TARGET: u8 = 7;
/// Policy refused the command.
pub const DENIED: u8 = 8;
/// A required program is missing (`portos agent`: Codex); `EX_UNAVAILABLE`.
pub const UNAVAILABLE: u8 = 69;

#[derive(Debug)]
pub struct Failure {
    pub code: u8,
    pub message: String,
}

impl Failure {
    pub fn new(code: u8, message: impl Into<String>) -> Self {
        Self { code, message: message.into() }
    }

    /// Exit with a code and no extra message (already printed).
    pub fn silent(code: u8) -> Self {
        Self { code, message: String::new() }
    }
}

/// The home's `layout.toml` is unreadable or invalid: configuration
/// cannot be found, so nothing runs (`INVALID_CONFIG`).
#[allow(clippy::needless_pass_by_value)] // used with `map_err`
pub fn layout(e: portos_config::LayoutError) -> Failure {
    RpcError::new(portos_jsonrpc::error_codes::INVALID_CONFIG, e.to_string()).into()
}

impl From<std::io::Error> for Failure {
    fn from(e: std::io::Error) -> Self {
        Self::new(FAILURE, e.to_string())
    }
}

impl From<RpcError> for Failure {
    fn from(e: RpcError) -> Self {
        let code = match e.kind() {
            Some("INVALID_CONFIG") => INVALID_CONFIG,
            Some("OUTCOME_UNKNOWN") => OUTCOME_UNKNOWN,
            Some("NOT_FOUND" | "CONFLICT") => TARGET,
            Some("DENIED") => DENIED,
            _ if e.code == portos_jsonrpc::error_codes::INVALID_PARAMS => USAGE,
            _ => FAILURE,
        };
        let mut message = e.message.clone();
        if let Some(data) = &e.data {
            if let Some(c) = data.get("candidates").and_then(|c| c.as_array()) {
                message.push_str("\ncandidates:");
                for id in c.iter().filter_map(|v| v.as_str()) {
                    message.push_str("\n  ");
                    message.push_str(id);
                }
            }
            if let Some(issues) = data.get("issues").and_then(|c| c.as_array()) {
                for i in issues {
                    let _ = write!(message, "\n  {}: {}", i["file"].as_str().unwrap_or(""), i["message"].as_str().unwrap_or(""));
                }
            }
        }
        Self { code, message }
    }
}
