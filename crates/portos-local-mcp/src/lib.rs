//! Local MCP server (`portos mcp`, architecture plan §11a).
//!
//! A thin adapter from MCP (newline-delimited JSON-RPC 2.0 on stdio) onto
//! the Port OS local API. It works the same whether the local API is an
//! in-process runtime or a running daemon reached over IPC: the caller
//! supplies a [`Backend`].
//!
//! Tool names and shapes mirror the cloud Port OS MCP tools so prompts and
//! skills carry over: `endpoint_query`, `endpoint_show` and `control`.
//! Commands are dispatched with the `mcp` origin, so desktop (computer-use)
//! plugins stay unavailable unless `[mcp] allow_computer_use = true`.

use std::future::Future;
use std::sync::Arc;

use portos_jsonrpc::{BoxFuture, Handler, Limits, Peer, RpcError};
use serde::Deserialize;
use serde_json::{Map, Value, json};

/// MCP protocol revisions this server speaks, newest first.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] = &["2025-06-18", "2025-03-26", "2024-11-05"];

/// Calls one local API method (`endpoints/query`, `message/dispatch`, ...).
pub type Backend = Arc<dyn Fn(String, Value) -> BoxFuture<Result<Value, RpcError>> + Send + Sync>;

/// Wraps an async function as a [`Backend`].
pub fn backend<F, Fut>(f: F) -> Backend
where
    F: Fn(String, Value) -> Fut + Send + Sync + 'static,
    Fut: Future<Output = Result<Value, RpcError>> + Send + 'static,
{
    Arc::new(move |method, params| Box::pin(f(method, params)))
}

const INSTRUCTIONS: &str = "Controls devices and services connected to this computer through the local Port OS runtime. \
Find targets with endpoint_query, read current state with endpoint_show, and send canonical capability messages with \
control (for example message \"power/turn-off\"). Copy route IDs from query results unchanged. Works without a Port OS \
Cloud account.";

/// The MCP request handler.
#[derive(Clone)]
pub struct McpServer {
    backend: Backend,
}

impl McpServer {
    #[must_use]
    pub fn new(backend: Backend) -> Self {
        Self { backend }
    }

    /// Serves MCP on the given streams until the client disconnects.
    pub fn serve<R, W>(self, reader: R, writer: W) -> Peer
    where
        R: tokio::io::AsyncRead + Unpin + Send + 'static,
        W: tokio::io::AsyncWrite + Unpin + Send + 'static,
    {
        Peer::spawn(reader, writer, "portos", Arc::new(self), Limits::stdio_server())
    }

    /// Handles one MCP request.
    pub async fn call(&self, method: &str, params: Value) -> Result<Value, RpcError> {
        match method {
            "initialize" => Ok(initialize(&params)),
            "ping" => Ok(json!({})),
            "tools/list" => Ok(json!({"tools": tools()})),
            "tools/call" => {
                let p: ToolCall = serde_json::from_value(params).map_err(|e| RpcError::invalid_params(e.to_string()))?;
                self.call_tool(&p.name, p.arguments.unwrap_or_default()).await
            }
            // Optional capabilities this server does not offer: empty lists.
            "resources/list" => Ok(json!({"resources": []})),
            "resources/templates/list" => Ok(json!({"resourceTemplates": []})),
            "prompts/list" => Ok(json!({"prompts": []})),
            other => Err(RpcError::method_not_found(other)),
        }
    }

    async fn call_tool(&self, name: &str, args: Map<String, Value>) -> Result<Value, RpcError> {
        let args = Value::Object(args);
        let (method, params) = match name {
            "endpoint_query" => ("endpoints/query", json!({"query": args.get("query"), "interface": args.get("interface")})),
            "endpoint_show" => ("attributes/query", json!({"target": required(&args, "target")?})),
            "control" => {
                let mut p = json!({
                    "target": required(&args, "target")?,
                    "message": required(&args, "message")?,
                    "origin": "mcp",
                });
                if let Some(body) = args.get("body").filter(|b| !b.is_null()) {
                    p["body"] = body.clone();
                }
                ("message/dispatch", p)
            }
            other => return Err(RpcError::invalid_params(format!("unknown tool {other:?}"))),
        };
        // Tool failures are results with `isError`, so the model can react.
        Ok(match (self.backend)(method.to_owned(), strip_nulls(params)).await {
            Ok(value) => tool_result(value),
            Err(e) => tool_error(&e),
        })
    }
}

impl Handler for McpServer {
    fn request(&self, _peer: Peer, method: String, params: Value) -> BoxFuture<Result<Value, RpcError>> {
        let server = self.clone();
        Box::pin(async move { server.call(&method, params).await })
    }
}

#[derive(Deserialize)]
struct ToolCall {
    name: String,
    #[serde(default)]
    arguments: Option<Map<String, Value>>,
}

fn initialize(params: &Value) -> Value {
    let requested = params.get("protocolVersion").and_then(Value::as_str);
    let version = requested.filter(|v| SUPPORTED_PROTOCOL_VERSIONS.contains(v)).unwrap_or(SUPPORTED_PROTOCOL_VERSIONS[0]);
    json!({
        "protocolVersion": version,
        "capabilities": {"tools": {"listChanged": false}},
        "serverInfo": {"name": "portos", "title": "Port OS (local)", "version": env!("CARGO_PKG_VERSION")},
        "instructions": INSTRUCTIONS,
    })
}

fn required<'a>(args: &'a Value, key: &str) -> Result<&'a Value, RpcError> {
    args.get(key).filter(|v| !v.is_null()).ok_or_else(|| RpcError::invalid_params(format!("missing required argument {key:?}")))
}

fn strip_nulls(mut v: Value) -> Value {
    if let Value::Object(m) = &mut v {
        m.retain(|_, x| !x.is_null());
    }
    v
}

/// The tool definitions (MCP `tools/list`).
#[must_use]
pub fn tools() -> Value {
    json!([
        {
            "name": "endpoint_query",
            "title": "Find devices",
            "description": "Lists local devices and services (routes) with their capability interfaces, availability and last known attributes. Filter by a case-insensitive name/ID substring and/or an interface such as \"power\".",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "query": {"type": "string", "description": "Substring of the display name, route ID or instance ID."},
                    "interface": {"type": "string", "description": "Capability interface, short (\"power\") or full namespace."}
                },
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        },
        {
            "name": "endpoint_show",
            "title": "Read device state",
            "description": "Reads the current attribute values of one device or route straight from its plugin.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string", "description": "Route ID from endpoint_query, \"instance/native-id\", native ID or exact display name."}
                },
                "required": ["target"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": true, "openWorldHint": false}
        },
        {
            "name": "control",
            "title": "Control a device",
            "description": "Sends one canonical Port OS capability message to one device or route, for example message \"power/turn-off\". Commands are never retried; an OUTCOME_UNKNOWN error means the device may or may not have acted, so read its state before trying again.",
            "inputSchema": {
                "type": "object",
                "properties": {
                    "target": {"type": "string", "description": "Route ID from endpoint_query, \"instance/native-id\", native ID or exact display name."},
                    "message": {"type": "string", "description": "capability/message, optionally @version, e.g. \"power/turn-off\" or \"power/turn-on@1.0\"."},
                    "body": {"type": "object", "description": "Message body, when the message takes one."}
                },
                "required": ["target", "message"],
                "additionalProperties": false
            },
            "annotations": {"readOnlyHint": false, "destructiveHint": false, "openWorldHint": true}
        }
    ])
}

/// Successful tool result: media objects become MCP image/audio blocks (and
/// their bytes are removed from the JSON), the rest is structured content
/// plus a text rendering for clients without structured output.
#[must_use]
pub fn tool_result(mut value: Value) -> Value {
    let mut blocks = Vec::new();
    extract_media(&mut value, &mut blocks);
    let text = serde_json::to_string_pretty(&value).unwrap_or_default();
    let mut content = vec![json!({"type": "text", "text": text})];
    content.extend(blocks);
    let mut out = json!({"content": content, "isError": false});
    if value.is_object() {
        out["structuredContent"] = value;
    }
    out
}

fn tool_error(e: &RpcError) -> Value {
    let kind = e.kind().unwrap_or("ERROR");
    let mut detail = json!({"error": kind, "code": e.code, "message": e.message});
    if let Some(data) = &e.data {
        detail["data"] = data.clone();
    }
    json!({
        "content": [{"type": "text", "text": format!("{kind}: {}", e.message)}],
        "structuredContent": detail,
        "isError": true,
    })
}

/// Largest inline media payload turned into a content block (base64 chars).
const MAX_INLINE_MEDIA: usize = 16 * 1024 * 1024;

/// Finds Port OS `MediaContent` objects (`{mimeType, data}` with an image or
/// audio type) anywhere in a result. Unlike the cloud, which finds media
/// through the interface schema, the local adapter has no schema registry
/// yet, so it matches the shape; URL media stays in place as a link.
fn extract_media(v: &mut Value, blocks: &mut Vec<Value>) {
    match v {
        Value::Object(m) => {
            let mime = m.get("mimeType").and_then(Value::as_str).map(str::to_owned);
            let data = m.get("data").and_then(Value::as_str);
            if let (Some(mime), Some(data)) = (mime, data) {
                let kind = if mime.starts_with("image/") {
                    Some("image")
                } else if mime.starts_with("audio/") {
                    Some("audio")
                } else {
                    None
                };
                if let Some(kind) = kind.filter(|_| !data.is_empty() && data.len() <= MAX_INLINE_MEDIA) {
                    blocks.push(json!({"type": kind, "data": data, "mimeType": mime}));
                    m.remove("data");
                    m.insert("deliveredAs".into(), json!(format!("{kind} content block")));
                    return;
                }
            }
            for x in m.values_mut() {
                extract_media(x, blocks);
            }
        }
        Value::Array(a) => a.iter_mut().for_each(|x| extract_media(x, blocks)),
        _ => {}
    }
}

#[cfg(test)]
mod tests;
