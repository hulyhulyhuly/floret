//! Line-delimited JSON-RPC 2.0 stdio transport for the Floret MCP server.
//!
//! Stdout is reserved exclusively for valid, single-line JSON-RPC 2.0 responses;
//! all diagnostics go through `tracing` (sent to stderr by `floret-cli mcp`).

use std::io::{self, BufRead, Write};

use serde::Serialize;
use serde_json::{Value, json};

use crate::backend::McpService;
use crate::protocol::{
    BATCH_PROTOCOL_VERSION, IncomingMessage, InitializeResult, JsonRpcError, JsonRpcNotification,
    JsonRpcRequest, JsonRpcResponse, ParseFailure, RequestId, ResourcesCapability,
    ServerCapabilities, ServerInfo, ToolsCapability, negotiate_protocol_version, parse_json,
    parse_value,
};
use crate::{resources, tools};

/// Server name advertised in `initialize` (`serverInfo.name`).
pub const SERVER_NAME: &str = "floret-mcp";

/// Maximum accepted stdin line length (32 MiB: enough for a 16 MiB Markdown body
/// even after JSON escaping, while preventing unbounded memory growth).
pub const MAX_LINE_BYTES: usize = 32 * 1024 * 1024;

const SERVER_INSTRUCTIONS: &str = "Local Floret Markdown sticky-notes library. \
    Always read a note with `get_note` before editing or deleting it, and pass its \
    `updated_at` timestamp as `if_unmodified_since` to prevent overwriting concurrent \
    edits made in the Floret desktop app. Prefer `append_note` over `update_note` \
    when adding lines to an existing note.";

/// What one line of input is answered with.
#[derive(Debug, Clone, PartialEq, Serialize)]
#[serde(untagged)]
pub enum Reply {
    Single(JsonRpcResponse),
    /// Never empty.
    Batch(Vec<JsonRpcResponse>),
}

/// Stateful MCP request dispatcher over one [`McpService`].
#[derive(Debug)]
pub struct Server<'a> {
    service: &'a McpService,
    initialized: bool,
    protocol_version: Option<&'static str>,
}

impl<'a> Server<'a> {
    pub fn new(service: &'a McpService) -> Self {
        Self {
            service,
            initialized: false,
            protocol_version: None,
        }
    }

    pub fn is_initialized(&self) -> bool {
        self.initialized
    }

    pub fn protocol_version(&self) -> Option<&'static str> {
        self.protocol_version
    }

    /// Runs the JSON-RPC stdio loop until `reader` reaches EOF (or `writer` closes).
    pub fn run(&mut self, mut reader: impl BufRead, mut writer: impl Write) -> io::Result<()> {
        let mut buffer = Vec::new();
        loop {
            let response = match read_line_bounded(&mut reader, &mut buffer, MAX_LINE_BYTES)? {
                LineRead::Eof => break,
                LineRead::TooLong => Some(Reply::Single(JsonRpcResponse::error(
                    RequestId::Null,
                    JsonRpcError::invalid_request(format!(
                        "JSON-RPC message exceeds maximum line length of {MAX_LINE_BYTES} bytes"
                    )),
                ))),
                LineRead::Line => match std::str::from_utf8(&buffer) {
                    Ok(line) => self.handle_line(line),
                    Err(error) => Some(Reply::Single(JsonRpcResponse::error(
                        RequestId::Null,
                        JsonRpcError::parse_error(format!("invalid UTF-8 in message: {error}")),
                    ))),
                },
            };

            if let Some(reply) = response
                && !write_reply(&mut writer, &reply)?
            {
                break;
            }
        }
        Ok(())
    }

    /// Processes one line of stdin and returns the reply to write, if any.
    ///
    /// Blank lines, notifications, peer responses and batches holding only
    /// those return `None`.
    pub fn handle_line(&mut self, line: &str) -> Option<Reply> {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            return None;
        }

        match parse_json(trimmed) {
            Ok(Value::Array(batch)) if self.protocol_version == Some(BATCH_PROTOCOL_VERSION) => {
                self.handle_batch(batch)
            }
            Ok(value) => self.handle_message(parse_value(value)).map(Reply::Single),
            Err(failure) => Some(Reply::Single(JsonRpcResponse::error(
                failure.id,
                failure.error,
            ))),
        }
    }

    fn handle_batch(&mut self, batch: Vec<Value>) -> Option<Reply> {
        if batch.is_empty() {
            return Some(Reply::Single(JsonRpcResponse::error(
                RequestId::Null,
                JsonRpcError::invalid_request("a JSON-RPC batch must not be empty"),
            )));
        }
        let responses: Vec<JsonRpcResponse> = batch
            .into_iter()
            .filter_map(|value| match parse_value(value) {
                Ok(IncomingMessage::Request(request)) if request.method == "initialize" => {
                    Some(JsonRpcResponse::error(
                        request.id,
                        JsonRpcError::invalid_request("initialize must not be part of a batch"),
                    ))
                }
                message => self.handle_message(message),
            })
            .collect();
        (!responses.is_empty()).then_some(Reply::Batch(responses))
    }

    fn handle_message(
        &mut self,
        message: Result<IncomingMessage, Box<ParseFailure>>,
    ) -> Option<JsonRpcResponse> {
        match message {
            Ok(IncomingMessage::Request(request)) => Some(self.handle_request(request)),
            Ok(IncomingMessage::Notification(notification)) => {
                self.handle_notification(&notification);
                None
            }
            Ok(IncomingMessage::ResponseIgnored) => {
                tracing::debug!("ignoring peer JSON-RPC response");
                None
            }
            Err(failure) => Some(JsonRpcResponse::error(failure.id, failure.error)),
        }
    }

    fn handle_notification(&mut self, notification: &JsonRpcNotification) {
        match notification.method.as_str() {
            "notifications/initialized" => {
                self.initialized = true;
                tracing::debug!("client completed MCP initialization");
            }
            "notifications/cancelled" => {
                tracing::debug!(params = %notification.params, "received cancellation notification");
            }
            other => {
                tracing::debug!(method = other, "ignoring unknown notification");
            }
        }
    }

    fn handle_request(&mut self, request: JsonRpcRequest) -> JsonRpcResponse {
        let id = request.id;
        let outcome = match request.method.as_str() {
            "initialize" => self.handle_initialize(&request.params),
            "ping" => Ok(json!({})),
            "tools/list" => encode_result(tools::list(self.service)),
            "tools/call" => tools::call(self.service, request.params),
            "resources/list" => resources::list(self.service).and_then(encode_result),
            "resources/templates/list" => encode_result(resources::list_templates()),
            "resources/read" => {
                resources::read(self.service, request.params).and_then(encode_result)
            }
            other => Err(JsonRpcError::method_not_found(other)),
        };

        match outcome {
            Ok(result) => JsonRpcResponse::ok(id, result),
            Err(error) => JsonRpcResponse::error(id, error),
        }
    }

    fn handle_initialize(&mut self, params: &Value) -> Result<Value, JsonRpcError> {
        let requested = match params {
            Value::Object(map) => map.get("protocolVersion").and_then(Value::as_str),
            _ => None,
        };
        let protocol_version = negotiate_protocol_version(requested);
        self.protocol_version = Some(protocol_version);

        let result = InitializeResult {
            protocol_version,
            capabilities: ServerCapabilities {
                tools: ToolsCapability {
                    list_changed: false,
                },
                resources: ResourcesCapability {
                    subscribe: false,
                    list_changed: false,
                },
            },
            server_info: ServerInfo {
                name: SERVER_NAME,
                version: floret_core::VERSION,
            },
            instructions: Some(SERVER_INSTRUCTIONS),
        };
        encode_result(result)
    }
}

/// Runs the MCP server over generic `BufRead` and `Write` streams until EOF.
pub fn run_stdio(service: &McpService, reader: impl BufRead, writer: impl Write) -> io::Result<()> {
    Server::new(service).run(reader, writer)
}

/// Runs the MCP server on the current process's stdin and stdout until EOF.
pub fn run_process_stdio(service: &McpService) -> io::Result<()> {
    tracing::info!(
        data_dir = %service.data_dir().display(),
        read_only = service.is_read_only(),
        "MCP server ready on stdio"
    );
    let stdin = io::stdin();
    let stdout = io::stdout();
    run_stdio(service, stdin.lock(), stdout.lock())
}

fn encode_result(value: impl serde::Serialize) -> Result<Value, JsonRpcError> {
    serde_json::to_value(value).map_err(|error| {
        JsonRpcError::internal_error(format!("failed to encode response result: {error}"))
    })
}

/// Writes one compact JSON-RPC reply line to `writer`.
/// Returns `Ok(false)` if the peer closed the pipe (`BrokenPipe`).
fn write_reply(writer: &mut impl Write, reply: &Reply) -> io::Result<bool> {
    let encoded = serde_json::to_string(reply).map_err(|error| {
        io::Error::new(
            io::ErrorKind::InvalidData,
            format!("failed to serialize JSON-RPC response: {error}"),
        )
    })?;
    debug_assert!(
        !encoded.contains('\n'),
        "JSON-RPC stdio wire line must never contain raw newlines"
    );
    match writer
        .write_all(encoded.as_bytes())
        .and_then(|()| writer.write_all(b"\n"))
        .and_then(|()| writer.flush())
    {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::BrokenPipe => Ok(false),
        Err(error) => Err(error),
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum LineRead {
    Line,
    TooLong,
    Eof,
}

/// Reads bytes up to `\n` (or EOF) into `out`, capping stored bytes at `limit`
/// while draining any excess until the line terminator so the stream stays
/// synchronized.
fn read_line_bounded(
    reader: &mut impl BufRead,
    out: &mut Vec<u8>,
    limit: usize,
) -> io::Result<LineRead> {
    out.clear();
    let mut saw_any = false;
    let mut exceeded = false;

    loop {
        let available = match reader.fill_buf() {
            Ok(bytes) => bytes,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => continue,
            Err(error) => return Err(error),
        };
        if available.is_empty() {
            break;
        }
        saw_any = true;

        let newline_pos = available.iter().position(|&byte| byte == b'\n');
        let consume_len = newline_pos.map_or(available.len(), |pos| pos + 1);
        let payload = &available[..newline_pos.unwrap_or(available.len())];

        if !exceeded {
            if out.len().saturating_add(payload.len()) > limit {
                exceeded = true;
                out.clear();
            } else {
                out.extend_from_slice(payload);
            }
        }

        reader.consume(consume_len);
        if newline_pos.is_some() {
            break;
        }
    }

    if !saw_any {
        return Ok(LineRead::Eof);
    }
    if exceeded {
        return Ok(LineRead::TooLong);
    }
    if out.last() == Some(&b'\r') {
        out.pop();
    }
    Ok(LineRead::Line)
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;
    use std::sync::{Arc, Mutex};

    use floret_core::storage::DeleteMode;
    use serde_json::{Value, json};
    use tempfile::TempDir;

    use super::*;
    use crate::backend::{ChangeEvent, ServiceOptions};
    use crate::protocol::error_code;

    type Events = Arc<Mutex<Vec<ChangeEvent>>>;

    fn test_service(read_only: bool, delivered: bool) -> (TempDir, McpService, Events) {
        let home = tempfile::tempdir().expect("home");
        let events = Events::default();
        let sink = Arc::clone(&events);
        let service = McpService::open(&ServiceOptions {
            home: Some(home.path().to_path_buf()),
            read_only,
            ..ServiceOptions::default()
        })
        .expect("open")
        .with_delete_mode(DeleteMode::Permanent)
        .with_notifier(move |event: &ChangeEvent| {
            sink.lock().expect("events").push(event.clone());
            delivered
        });
        (home, service, events)
    }

    fn send_batch(service: &McpService, lines: &[String]) -> Vec<Value> {
        let replies = send_lines(service, lines);
        for reply in &replies {
            assert_eq!(reply["jsonrpc"], "2.0");
        }
        replies
    }

    fn send_lines(service: &McpService, lines: &[String]) -> Vec<Value> {
        let input = format!("{}\n", lines.join("\n"));
        let mut output = Vec::new();
        run_stdio(service, Cursor::new(input.as_bytes()), &mut output).expect("run_stdio");
        let text = String::from_utf8(output).expect("valid utf-8 stdout");
        text.lines()
            .map(|line| serde_json::from_str(line).expect("every stdout line must be valid JSON"))
            .collect()
    }

    fn tool_payload(response: &Value) -> Value {
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("tool content text");
        serde_json::from_str(text).expect("tool JSON text")
    }

    #[test]
    fn full_stdio_round_trip_lifecycle() {
        let (_home, service, events) = test_service(false, true);

        // Phase 1: initialize -> notifications/initialized -> ping -> tools/list -> create_note
        let phase1 = send_batch(
            &service,
            &[
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "initialize",
                    "params": {
                        "protocolVersion": "2025-03-26",
                        "capabilities": {},
                        "clientInfo": { "name": "test-client", "version": "1.0" }
                    }
                })
                .to_string(),
                // Notification: must produce NO output line.
                json!({
                    "jsonrpc": "2.0",
                    "method": "notifications/initialized"
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "ping"
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/list"
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": 4,
                    "method": "tools/call",
                    "params": {
                        "name": "create_note",
                        "arguments": {
                            "title": "Sprint Plan",
                            "body": "# Goals\n\n- [ ] Ship floret-mcp",
                            "category": "Work",
                            "color": "blue",
                            "pinned": true
                        }
                    }
                })
                .to_string(),
            ],
        );

        // 4 requests + 1 notification -> strictly 4 response lines.
        assert_eq!(phase1.len(), 4);
        assert_eq!(phase1[0]["id"], 1);
        assert_eq!(phase1[0]["result"]["protocolVersion"], "2025-03-26");
        assert_eq!(phase1[0]["result"]["serverInfo"]["name"], SERVER_NAME);

        assert_eq!(phase1[1]["id"], 2);
        assert_eq!(phase1[1]["result"], json!({}));

        assert_eq!(phase1[2]["id"], 3);
        let tools_list = phase1[2]["result"]["tools"]
            .as_array()
            .expect("tools array");
        assert_eq!(tools_list.len(), 15);

        assert_eq!(phase1[3]["id"], 4);
        assert!(phase1[3]["result"].get("isError").is_none());
        let created = tool_payload(&phase1[3]);
        assert_eq!(created["gui_notified"], true);
        let note_id = created["note"]["id"].as_str().expect("id").to_owned();
        let short_id = created["note"]["short_id"]
            .as_str()
            .expect("short_id")
            .to_owned();
        let initial_updated_at = created["note"]["updated_at"]
            .as_str()
            .expect("updated_at")
            .to_owned();

        // Phase 2: get_note -> stale update_note conflict -> fresh update_note -> append_note
        //          -> search_notes -> resources/list -> resources/templates/list
        //          -> resources/read (index + note) -> stale delete_note conflict -> valid delete_note
        //          -> invalid JSON -> unknown method -> unknown tool
        let phase2 = send_batch(
            &service,
            &[
                json!({
                    "jsonrpc": "2.0",
                    "id": "get-1",
                    "method": "tools/call",
                    "params": { "name": "get_note", "arguments": { "id": short_id } }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "upd-conflict",
                    "method": "tools/call",
                    "params": {
                        "name": "update_note",
                        "arguments": {
                            "id": note_id,
                            "body": "stale overwrite",
                            "if_unmodified_since": "2000-01-01T00:00:00Z"
                        }
                    }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "upd-ok",
                    "method": "tools/call",
                    "params": {
                        "name": "update_note",
                        "arguments": {
                            "id": note_id,
                            "body": "# Goals\n\n- [x] Ship floret-mcp",
                            "if_unmodified_since": initial_updated_at
                        }
                    }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "append-1",
                    "method": "tools/call",
                    "params": {
                        "name": "append_note",
                        "arguments": {
                            "id": note_id,
                            "text": "- [ ] Write docs"
                        }
                    }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "search-1",
                    "method": "tools/call",
                    "params": {
                        "name": "search_notes",
                        "arguments": { "query": "floret-mcp docs", "category": "Work" }
                    }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "res-list",
                    "method": "resources/list"
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "res-tpl",
                    "method": "resources/templates/list"
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "res-index",
                    "method": "resources/read",
                    "params": { "uri": "floret://notes" }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "res-note",
                    "method": "resources/read",
                    "params": { "uri": format!("floret://notes/{note_id}") }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "del-conflict",
                    "method": "tools/call",
                    "params": {
                        "name": "delete_note",
                        "arguments": {
                            "id": note_id,
                            "if_unmodified_since": "2000-01-01T00:00:00Z"
                        }
                    }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "del-ok",
                    "method": "tools/call",
                    "params": { "name": "delete_note", "arguments": { "id": note_id } }
                })
                .to_string(),
                "{this is not valid json".to_owned(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "unknown-method",
                    "method": "nonexistent/method"
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": "unknown-tool",
                    "method": "tools/call",
                    "params": { "name": "nonexistent_tool", "arguments": {} }
                })
                .to_string(),
            ],
        );

        assert_eq!(phase2.len(), 14);

        // get_note
        let fetched = tool_payload(&phase2[0]);
        assert_eq!(fetched["id"], note_id);
        assert_eq!(fetched["title"], "Sprint Plan");

        // stale update_note -> conflict
        assert_eq!(phase2[1]["result"]["isError"], true);
        let conflict = tool_payload(&phase2[1]);
        assert_eq!(conflict["error"]["code"], "conflict");
        assert_eq!(conflict["error"]["retryable"], false);
        assert_eq!(conflict["error"]["updated_at"], initial_updated_at);

        // fresh update_note -> ok
        assert!(phase2[2]["result"].get("isError").is_none());
        let updated = tool_payload(&phase2[2]);
        assert_eq!(updated["changed"], true);
        assert_eq!(updated["note"]["body"], "# Goals\n\n- [x] Ship floret-mcp");

        // append_note -> ok
        let appended = tool_payload(&phase2[3]);
        assert_eq!(
            appended["note"]["body"],
            "# Goals\n\n- [x] Ship floret-mcp\n- [ ] Write docs"
        );

        // search_notes -> finds the note
        let searched = tool_payload(&phase2[4]);
        assert_eq!(searched["total"], 1);
        assert_eq!(searched["notes"][0]["id"], note_id);

        // resources/list -> index + 1 note
        let res_list = phase2[5]["result"]["resources"]
            .as_array()
            .expect("resources");
        assert_eq!(res_list.len(), 2);
        assert_eq!(res_list[0]["uri"], "floret://notes");
        assert_eq!(res_list[1]["uri"], format!("floret://notes/{note_id}"));

        // resources/templates/list
        let templates = phase2[6]["result"]["resourceTemplates"]
            .as_array()
            .expect("templates");
        assert_eq!(templates[0]["uriTemplate"], "floret://notes/{id}");

        // resources/read floret://notes
        let index_text = phase2[7]["result"]["contents"][0]["text"]
            .as_str()
            .expect("index text");
        let index_json: Value = serde_json::from_str(index_text).expect("index json");
        assert_eq!(index_json["total"], 1);

        // resources/read floret://notes/{id}
        assert_eq!(
            phase2[8]["result"]["contents"][0]["text"],
            "# Goals\n\n- [x] Ship floret-mcp\n- [ ] Write docs"
        );

        // stale delete_note -> conflict, note still exists
        assert_eq!(phase2[9]["result"]["isError"], true);
        assert_eq!(tool_payload(&phase2[9])["error"]["code"], "conflict");

        // valid delete_note -> removed
        assert!(phase2[10]["result"].get("isError").is_none());
        let deleted = tool_payload(&phase2[10]);
        assert_eq!(deleted["id"], note_id);
        assert_eq!(service.info().expect("info").note_count, 0);

        // invalid JSON -> -32700 with id: null
        assert_eq!(phase2[11]["id"], Value::Null);
        assert_eq!(phase2[11]["error"]["code"], error_code::PARSE_ERROR);

        // unknown method -> -32601
        assert_eq!(phase2[12]["id"], "unknown-method");
        assert_eq!(phase2[12]["error"]["code"], error_code::METHOD_NOT_FOUND);

        // unknown tool -> -32602
        assert_eq!(phase2[13]["id"], "unknown-tool");
        assert_eq!(phase2[13]["error"]["code"], error_code::INVALID_PARAMS);

        // Notifier received Reload for create, update, append, delete.
        assert_eq!(events.lock().expect("events").len(), 4);
    }

    #[test]
    fn tile_and_focus_tools_propagate_events_and_app_not_running() {
        let (_home, service, events) = test_service(false, true);
        let created = service
            .create_note(crate::backend::NewNote {
                body: "desktop sticky".into(),
                ..crate::backend::NewNote::default()
            })
            .expect("create")
            .note;
        events.lock().expect("events").clear();

        let responses = send_batch(
            &service,
            &[
                json!({
                    "jsonrpc": "2.0",
                    "id": 1,
                    "method": "tools/call",
                    "params": {
                        "name": "open_tile",
                        "arguments": { "id": created.summary.id, "layer": "always-on-top" }
                    }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": 2,
                    "method": "tools/call",
                    "params": { "name": "close_tile", "arguments": { "id": created.summary.id } }
                })
                .to_string(),
                json!({
                    "jsonrpc": "2.0",
                    "id": 3,
                    "method": "tools/call",
                    "params": { "name": "open_note", "arguments": { "id": created.summary.id } }
                })
                .to_string(),
            ],
        );

        assert_eq!(
            tool_payload(&responses[0])["note"]["layer"],
            "always-on-top"
        );
        assert_eq!(tool_payload(&responses[1])["note"]["tile_open"], false);
        assert_eq!(tool_payload(&responses[2])["gui_notified"], true);

        let id = created.summary.id.parse().expect("uuid");
        assert_eq!(
            *events.lock().expect("events"),
            vec![
                ChangeEvent::OpenTile(id),
                ChangeEvent::CloseTile(id),
                ChangeEvent::OpenMain(Some(id)),
            ]
        );

        let (_home2, offline, _events2) = test_service(false, false);
        let note = offline
            .create_note(crate::backend::NewNote {
                body: "offline".into(),
                ..crate::backend::NewNote::default()
            })
            .expect("create")
            .note;
        let offline_resp = send_batch(
            &offline,
            &[json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": "open_note", "arguments": { "id": note.summary.id } }
            })
            .to_string()],
        );
        assert_eq!(offline_resp[0]["result"]["isError"], true);
        assert_eq!(
            tool_payload(&offline_resp[0])["error"]["code"],
            "app_not_running"
        );
    }

    #[test]
    fn link_tools_answer_like_the_command_line() {
        let (_home, service, events) = test_service(false, true);
        let [idea, plan] = ["idea", "plan"].map(|body| {
            let new = crate::backend::NewNote {
                body: body.into(),
                ..crate::backend::NewNote::default()
            };
            service.create_note(new).expect("create").note.summary.id
        });
        // Read back once both exist, which may make the short ids longer.
        let [idea, plan] = [idea, plan].map(|id| service.get_note(&id).expect("get").summary);
        events.lock().expect("events").clear();

        let ends = json!({ "id": idea.id, "target_id": plan.id });
        let labelled = json!({ "id": idea.id, "target_id": plan.id, "label": "next" });
        let calls = [
            ("link_notes", labelled),
            ("link_notes", ends.clone()),
            ("list_links", json!({ "id": plan.id })),
            ("unlink_notes", ends.clone()),
            ("unlink_notes", ends),
        ]
        .map(|(name, arguments)| {
            json!({
                "jsonrpc": "2.0",
                "id": 1,
                "method": "tools/call",
                "params": { "name": name, "arguments": arguments }
            })
            .to_string()
        });
        let payloads: Vec<Value> = send_batch(&service, &calls)
            .iter()
            .map(tool_payload)
            .collect();

        let changed = |changed: bool| {
            json!({
                "note": idea,
                "target": plan,
                "changed": changed,
                "linked_in_text": false,
                "gui_notified": changed,
            })
        };
        assert_eq!(
            payloads,
            [
                changed(true),
                changed(false),
                json!({
                    "note": plan,
                    "links": [{
                        "direction": "incoming",
                        "origin": "stored",
                        "label": "next",
                        "note": idea,
                    }],
                    "total": 1,
                }),
                changed(true),
                changed(false),
            ]
        );
        assert_eq!(
            *events.lock().expect("events"),
            [ChangeEvent::Reload, ChangeEvent::Reload]
        );
    }

    #[test]
    fn batches_are_answered_only_for_the_version_that_has_them() {
        let (_home, service, _events) = test_service(false, true);
        let initialize = |version: &str| {
            json!({
                "jsonrpc": "2.0",
                "id": 0,
                "method": "initialize",
                "params": { "protocolVersion": version }
            })
            .to_string()
        };
        let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});
        let notification = json!({"jsonrpc": "2.0", "method": "notifications/initialized"});
        let response = json!({"jsonrpc": "2.0", "id": null, "result": {}});

        let mixed = json!([
            ping,
            notification,
            response,
            { "jsonrpc": "2.0", "id": 2, "method": "initialize" },
            7,
        ]);
        let replies = send_lines(
            &service,
            &[
                initialize("2025-03-26"),
                mixed.to_string(),
                json!([notification, response]).to_string(),
                "[]".to_owned(),
            ],
        );
        assert_eq!(replies.len(), 3, "a batch of notifications is not answered");
        let batch = replies[1].as_array().expect("array of responses");
        assert_eq!(batch.len(), 3);
        assert_eq!(batch[0]["result"], json!({}));
        assert_eq!(batch[1]["id"], 2);
        assert_eq!(batch[1]["error"]["code"], error_code::INVALID_REQUEST);
        assert_eq!(batch[2]["id"], Value::Null);
        assert_eq!(batch[2]["error"]["code"], error_code::INVALID_REQUEST);
        assert_eq!(replies[2]["id"], Value::Null);
        assert_eq!(replies[2]["error"]["code"], error_code::INVALID_REQUEST);

        let replies = send_lines(
            &service,
            &[initialize("2025-06-18"), json!([ping]).to_string()],
        );
        assert_eq!(replies[1]["error"]["code"], error_code::INVALID_REQUEST);
    }

    #[test]
    fn skips_blank_lines_and_recovers_after_oversized_line() {
        let mut cursor = Cursor::new(
            b"\r\n   \n0123456789abcdef\n{\"jsonrpc\":\"2.0\",\"id\":1,\"method\":\"ping\"}\n"
                .as_slice(),
        );
        let mut buf = Vec::new();
        assert_eq!(
            read_line_bounded(&mut cursor, &mut buf, 10).expect("r1"),
            LineRead::Line
        );
        assert!(buf.is_empty());
        assert_eq!(
            read_line_bounded(&mut cursor, &mut buf, 10).expect("r2"),
            LineRead::Line
        );
        assert_eq!(buf, b"   ");
        assert_eq!(
            read_line_bounded(&mut cursor, &mut buf, 10).expect("r3"),
            LineRead::TooLong
        );
        assert_eq!(
            read_line_bounded(&mut cursor, &mut buf, 100).expect("r4"),
            LineRead::Line
        );
        assert_eq!(
            std::str::from_utf8(&buf).expect("utf8"),
            r#"{"jsonrpc":"2.0","id":1,"method":"ping"}"#
        );
        assert_eq!(
            read_line_bounded(&mut cursor, &mut buf, 100).expect("eof"),
            LineRead::Eof
        );
    }
}
