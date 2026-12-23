//! JSON-RPC 2.0 framing and Model Context Protocol (MCP) wire types.
//!
//! MCP over stdio exchanges one compact JSON-RPC 2.0 object per newline-delimited
//! line. This module parses incoming lines strictly according to JSON-RPC 2.0 and
//! provides typed builders for MCP responses, tool results, and resources.

use serde::{Serialize, Serializer};
use serde_json::{Map, Number, Value};

/// JSON-RPC version string required on every message.
pub const JSONRPC_VERSION: &str = "2.0";

/// MCP protocol versions this server accepts, newest first.
pub const SUPPORTED_PROTOCOL_VERSIONS: &[&str] =
    &["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];

/// The one version whose clients may send JSON-RPC batches: `2025-03-26`
/// requires servers to accept them, and the next revision removed them.
pub const BATCH_PROTOCOL_VERSION: &str = "2025-03-26";

/// JSON-RPC 2.0 standard error codes and MCP extension codes.
pub mod error_code {
    pub const PARSE_ERROR: i64 = -32700;
    pub const INVALID_REQUEST: i64 = -32600;
    pub const METHOD_NOT_FOUND: i64 = -32601;
    pub const INVALID_PARAMS: i64 = -32602;
    pub const INTERNAL_ERROR: i64 = -32603;
    /// MCP standard error code when a `resources/read` URI cannot be found.
    pub const RESOURCE_NOT_FOUND: i64 = -32002;
}

/// Identifier of a JSON-RPC 2.0 request.
///
/// MCP forbids `null` as a request id; [`Self::Null`] is only emitted in error
/// responses when a valid id could not be recovered (such as parse errors).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RequestId {
    Number(Number),
    String(String),
    Null,
}

impl Serialize for RequestId {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match self {
            Self::Number(number) => number.serialize(serializer),
            Self::String(text) => serializer.serialize_str(text),
            Self::Null => serializer.serialize_none(),
        }
    }
}

/// A parsed JSON-RPC 2.0 request (expects a response).
#[derive(Debug, Clone, PartialEq)]
pub struct JsonRpcRequest {
    pub id: RequestId,
    pub method: String,
    pub params: Value,
}

/// A parsed JSON-RPC 2.0 notification (must never produce a response).
#[derive(Debug, Clone, PartialEq)]
pub struct JsonRpcNotification {
    pub method: String,
    pub params: Value,
}

/// A valid message decoded from one stdin line.
#[derive(Debug, Clone, PartialEq)]
pub enum IncomingMessage {
    Request(JsonRpcRequest),
    Notification(JsonRpcNotification),
    /// A JSON-RPC response sent by the peer (no `method`, has `result` or
    /// `error`); ignored so we never reply to a response.
    ResponseIgnored,
}

/// A framing or JSON-RPC validation error that requires an error response.
#[derive(Debug, Clone, PartialEq)]
pub struct ParseFailure {
    pub id: RequestId,
    pub error: JsonRpcError,
}

/// A JSON-RPC 2.0 error payload.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JsonRpcError {
    pub code: i64,
    pub message: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub data: Option<Value>,
}

impl JsonRpcError {
    pub fn new(code: i64, message: impl Into<String>) -> Self {
        Self {
            code,
            message: message.into(),
            data: None,
        }
    }

    #[must_use]
    pub fn with_data(mut self, data: Value) -> Self {
        self.data = Some(data);
        self
    }

    pub fn parse_error(message: impl Into<String>) -> Self {
        Self::new(error_code::PARSE_ERROR, message)
    }

    pub fn invalid_request(message: impl Into<String>) -> Self {
        Self::new(error_code::INVALID_REQUEST, message)
    }

    pub fn method_not_found(method: &str) -> Self {
        Self::new(
            error_code::METHOD_NOT_FOUND,
            format!("method not found: {method}"),
        )
    }

    pub fn invalid_params(message: impl Into<String>) -> Self {
        Self::new(error_code::INVALID_PARAMS, message)
    }

    pub fn internal_error(message: impl Into<String>) -> Self {
        Self::new(error_code::INTERNAL_ERROR, message)
    }

    pub fn resource_not_found(message: impl Into<String>) -> Self {
        Self::new(error_code::RESOURCE_NOT_FOUND, message)
    }
}

/// A JSON-RPC 2.0 response envelope.
#[derive(Debug, Clone, PartialEq, Serialize)]
pub struct JsonRpcResponse {
    pub jsonrpc: &'static str,
    pub id: RequestId,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub result: Option<Value>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub error: Option<JsonRpcError>,
}

impl JsonRpcResponse {
    pub fn ok(id: RequestId, result: Value) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id,
            result: Some(result),
            error: None,
        }
    }

    pub fn error(id: RequestId, error: JsonRpcError) -> Self {
        Self {
            jsonrpc: JSONRPC_VERSION,
            id,
            result: None,
            error: Some(error),
        }
    }
}

/// Parses one non-empty stdin line into a JSON-RPC 2.0 message.
pub fn parse_message(line: &str) -> Result<IncomingMessage, Box<ParseFailure>> {
    parse_value(parse_json(line)?)
}

/// Decodes one line as JSON, before it is read as a message or a batch.
pub fn parse_json(line: &str) -> Result<Value, Box<ParseFailure>> {
    serde_json::from_str(line).map_err(|error| {
        Box::new(ParseFailure {
            id: RequestId::Null,
            error: JsonRpcError::parse_error(format!("invalid JSON: {error}")),
        })
    })
}

/// Reads one JSON value (a line, or a batch element) as a JSON-RPC 2.0 message.
pub fn parse_value(raw: Value) -> Result<IncomingMessage, Box<ParseFailure>> {
    let Value::Object(mut map) = raw else {
        return Err(Box::new(ParseFailure {
            id: RequestId::Null,
            error: JsonRpcError::invalid_request("JSON-RPC message must be a JSON object"),
        }));
    };

    // Before any validation: even a malformed response must not be answered,
    // and an error response to an unreadable request carries `id: null`.
    if !map.contains_key("method") && (map.contains_key("result") || map.contains_key("error")) {
        return Ok(IncomingMessage::ResponseIgnored);
    }

    let id = match map.remove("id") {
        None => None,
        Some(Value::Number(number)) => Some(RequestId::Number(number)),
        Some(Value::String(text)) => Some(RequestId::String(text)),
        Some(_) => {
            return Err(Box::new(ParseFailure {
                id: RequestId::Null,
                error: JsonRpcError::invalid_request("request id must be a string or number"),
            }));
        }
    };

    let version_ok = map
        .get("jsonrpc")
        .and_then(Value::as_str)
        .is_some_and(|version| version == JSONRPC_VERSION);
    if !version_ok {
        return Err(Box::new(ParseFailure {
            id: id.unwrap_or(RequestId::Null),
            error: JsonRpcError::invalid_request("jsonrpc must be \"2.0\""),
        }));
    }

    let method = match map.remove("method") {
        Some(Value::String(method)) if !method.is_empty() => method,
        _ => {
            return Err(Box::new(ParseFailure {
                id: id.unwrap_or(RequestId::Null),
                error: JsonRpcError::invalid_request("method must be a non-empty string"),
            }));
        }
    };

    let params = match map.remove("params") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(value @ (Value::Object(_) | Value::Array(_))) => value,
        Some(_) => {
            if let Some(id) = id {
                return Err(Box::new(ParseFailure {
                    id,
                    error: JsonRpcError::invalid_params("params must be an object or array"),
                }));
            }
            // Notifications must never receive a response even if malformed.
            Value::Object(Map::new())
        }
    };

    match id {
        Some(id) => Ok(IncomingMessage::Request(JsonRpcRequest {
            id,
            method,
            params,
        })),
        None => Ok(IncomingMessage::Notification(JsonRpcNotification {
            method,
            params,
        })),
    }
}

/// Picks the negotiated MCP protocol version for `initialize`.
pub fn negotiate_protocol_version(requested: Option<&str>) -> &'static str {
    if let Some(requested) = requested
        && let Some(matched) = SUPPORTED_PROTOCOL_VERSIONS
            .iter()
            .copied()
            .find(|&supported| supported == requested)
    {
        return matched;
    }
    SUPPORTED_PROTOCOL_VERSIONS[0]
}

// ----- MCP Result Shapes -----------------------------------------------------

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct InitializeResult {
    pub protocol_version: &'static str,
    pub capabilities: ServerCapabilities,
    pub server_info: ServerInfo,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub instructions: Option<&'static str>,
}

#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ServerCapabilities {
    pub tools: ToolsCapability,
    pub resources: ResourcesCapability,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolsCapability {
    pub list_changed: bool,
}

#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourcesCapability {
    pub subscribe: bool,
    pub list_changed: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct ServerInfo {
    pub name: &'static str,
    pub version: &'static str,
}

/// Behavioral hints for an MCP tool (MCP 2025-03-26+).
#[derive(Debug, Clone, Copy, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolAnnotations {
    pub read_only_hint: bool,
    pub destructive_hint: bool,
    pub idempotent_hint: bool,
    pub open_world_hint: bool,
}

/// One tool entry returned by `tools/list`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ToolDefinition {
    pub name: &'static str,
    pub description: &'static str,
    pub input_schema: Value,
    pub annotations: ToolAnnotations,
}

/// Result of `tools/list`.
#[derive(Debug, Clone, Serialize)]
pub struct ListToolsResult {
    pub tools: Vec<ToolDefinition>,
}

/// One text content block in a `tools/call` result.
#[derive(Debug, Clone, Serialize)]
pub struct TextContent {
    #[serde(rename = "type")]
    pub kind: &'static str,
    pub text: String,
}

impl TextContent {
    pub fn new(text: impl Into<String>) -> Self {
        Self {
            kind: "text",
            text: text.into(),
        }
    }
}

/// Result of `tools/call`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct CallToolResult {
    pub content: Vec<TextContent>,
    #[serde(skip_serializing_if = "std::ops::Not::not")]
    pub is_error: bool,
}

impl CallToolResult {
    pub fn ok_json(value: &impl Serialize) -> Result<Self, JsonRpcError> {
        let text = serde_json::to_string_pretty(value).map_err(|error| {
            JsonRpcError::internal_error(format!("failed to serialize tool result: {error}"))
        })?;
        Ok(Self {
            content: vec![TextContent::new(text)],
            is_error: false,
        })
    }

    pub fn error_json(value: &Value) -> Self {
        let text = serde_json::to_string_pretty(value).unwrap_or_else(|_| value.to_string());
        Self {
            content: vec![TextContent::new(text)],
            is_error: true,
        }
    }
}

/// One concrete resource entry returned by `resources/list`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceDefinition {
    pub uri: String,
    pub name: String,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub description: Option<String>,
    pub mime_type: &'static str,
}

/// Result of `resources/list`.
#[derive(Debug, Clone, Serialize)]
pub struct ListResourcesResult {
    pub resources: Vec<ResourceDefinition>,
}

/// One URI template returned by `resources/templates/list`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceTemplate {
    pub uri_template: &'static str,
    pub name: &'static str,
    pub description: &'static str,
    pub mime_type: &'static str,
}

/// Result of `resources/templates/list`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ListResourceTemplatesResult {
    pub resource_templates: Vec<ResourceTemplate>,
}

/// One resource payload returned by `resources/read`.
#[derive(Debug, Clone, Serialize)]
#[serde(rename_all = "camelCase")]
pub struct ResourceContent {
    pub uri: String,
    pub mime_type: &'static str,
    pub text: String,
}

/// Result of `resources/read`.
#[derive(Debug, Clone, Serialize)]
pub struct ReadResourceResult {
    pub contents: Vec<ResourceContent>,
}

#[cfg(test)]
mod tests {
    use serde_json::json;

    use super::*;

    #[test]
    fn parses_requests_notifications_and_responses() {
        let req = parse_message(r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#).expect("req");
        assert_eq!(
            req,
            IncomingMessage::Request(JsonRpcRequest {
                id: RequestId::Number(1.into()),
                method: "ping".into(),
                params: json!({}),
            })
        );

        let str_id =
            parse_message(r#"{"jsonrpc":"2.0","id":"abc","method":"tools/list","params":null}"#)
                .expect("string id");
        assert!(matches!(
            str_id,
            IncomingMessage::Request(JsonRpcRequest {
                id: RequestId::String(ref id),
                ..
            }) if id == "abc"
        ));

        let notif =
            parse_message(r#"{"jsonrpc":"2.0","method":"notifications/initialized"}"#).expect("n");
        assert_eq!(
            notif,
            IncomingMessage::Notification(JsonRpcNotification {
                method: "notifications/initialized".into(),
                params: json!({}),
            })
        );

        let peer_resp =
            parse_message(r#"{"jsonrpc":"2.0","id":9,"result":{}}"#).expect("peer response");
        assert_eq!(peer_resp, IncomingMessage::ResponseIgnored);
        for response in [
            r#"{"jsonrpc":"2.0","id":null,"error":{"code":-32700,"message":"x"}}"#,
            r#"{"jsonrpc":"2.0","id":null,"result":{}}"#,
            r#"{"id":true,"result":{}}"#,
        ] {
            assert_eq!(
                parse_message(response).expect("never answered"),
                IncomingMessage::ResponseIgnored,
                "{response}"
            );
        }
    }

    #[test]
    fn rejects_invalid_json_and_malformed_envelopes() {
        let parse_err = parse_message("{not json").expect_err("parse error");
        assert_eq!(parse_err.id, RequestId::Null);
        assert_eq!(parse_err.error.code, error_code::PARSE_ERROR);

        let non_obj = parse_message("[1, 2]").expect_err("array");
        assert_eq!(non_obj.error.code, error_code::INVALID_REQUEST);

        let bad_ver = parse_message(r#"{"jsonrpc":"1.0","id":7,"method":"ping"}"#).expect_err("v");
        assert_eq!(bad_ver.id, RequestId::Number(7.into()));
        assert_eq!(bad_ver.error.code, error_code::INVALID_REQUEST);

        let null_id =
            parse_message(r#"{"jsonrpc":"2.0","id":null,"method":"ping"}"#).expect_err("n");
        assert_eq!(null_id.id, RequestId::Null);
        assert_eq!(null_id.error.code, error_code::INVALID_REQUEST);

        let bad_params =
            parse_message(r#"{"jsonrpc":"2.0","id":3,"method":"ping","params":"oops"}"#)
                .expect_err("bad params");
        assert_eq!(bad_params.id, RequestId::Number(3.into()));
        assert_eq!(bad_params.error.code, error_code::INVALID_PARAMS);
    }

    #[test]
    fn negotiates_known_protocol_versions_and_falls_back() {
        for &version in SUPPORTED_PROTOCOL_VERSIONS {
            assert_eq!(negotiate_protocol_version(Some(version)), version);
        }
        assert_eq!(negotiate_protocol_version(Some("2099-01-01")), "2025-11-25");
        assert_eq!(negotiate_protocol_version(None), "2025-11-25");
    }

    #[test]
    fn serializes_responses_without_null_optional_fields() {
        let ok = serde_json::to_value(JsonRpcResponse::ok(
            RequestId::Number(42.into()),
            json!({"ok": true}),
        ))
        .expect("json");
        assert_eq!(
            ok,
            json!({"jsonrpc": "2.0", "id": 42, "result": {"ok": true}})
        );
        assert!(ok.get("error").is_none());

        let err = serde_json::to_value(JsonRpcResponse::error(
            RequestId::Null,
            JsonRpcError::parse_error("bad"),
        ))
        .expect("json");
        assert_eq!(
            err,
            json!({"jsonrpc": "2.0", "id": null, "error": {"code": -32700, "message": "bad"}})
        );
        assert!(err.get("result").is_none());
    }
}
