//! MCP tool schemas and dispatch onto [`McpService`].
//!
//! Each tool maps one-to-one onto a [`McpService`] operation and serializes the
//! exact same JSON shapes as `floret-cli --json`. Domain failures (`not_found`,
//! `ambiguous`, `conflict`, `invalid_input`, `read_only`, `app_not_running`,
//! `busy`, `io`) are returned as MCP tool errors (`isError: true`) carrying
//! `{"error": {...}}` so an agent can inspect `code`, `retryable`, and extra
//! fields (`updated_at`, `candidates`) and recover cleanly. Protocol errors
//! (malformed `tools/call` params or unknown tool names) return JSON-RPC
//! `-32602` (`Invalid params`).

use chrono::{DateTime, Utc};
use floret_core::links::MAX_LABEL_CHARS;
use floret_core::model::NoteColor;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};
use serde_json::{Map, Value, json};

use crate::backend::{AppendText, McpService, NewNote, NoteFilter, NotePatch};
use crate::error::{ServiceError, ServiceResult};
use crate::output::Layer;
use crate::protocol::{
    CallToolResult, JsonRpcError, ListToolsResult, ToolAnnotations, ToolDefinition,
};

const READ_ONLY_ANNOTATIONS: ToolAnnotations = ToolAnnotations {
    read_only_hint: true,
    destructive_hint: false,
    idempotent_hint: true,
    open_world_hint: false,
};

const WRITE_ANNOTATIONS: ToolAnnotations = ToolAnnotations {
    read_only_hint: false,
    destructive_hint: false,
    idempotent_hint: false,
    open_world_hint: false,
};

const IDEMPOTENT_WRITE_ANNOTATIONS: ToolAnnotations = ToolAnnotations {
    read_only_hint: false,
    destructive_hint: false,
    idempotent_hint: true,
    open_world_hint: false,
};

const DESTRUCTIVE_ANNOTATIONS: ToolAnnotations = ToolAnnotations {
    read_only_hint: false,
    destructive_hint: true,
    idempotent_hint: false,
    open_world_hint: false,
};

const COLOR_ENUM: [&str; 6] = ["yellow", "green", "blue", "pink", "purple", "gray"];
const LAYER_ENUM: [&str; 3] = ["normal", "always-on-top", "desktop"];

/// The query language of [`floret_core::search`], as agents need to know it:
/// without this, searching for `-v` silently means "everything without v".
const SEARCH_SYNTAX: &str = "Structured query; every clause must match (case-insensitive). \
    Words and \"quoted phrases\" match text in the title, body or category. A leading - negates \
    any clause (-draft, -#tag). Filters: #tag or tag:x, color:gray, is:pinned, is:tile, \
    has:todo (any task), has:open, has:done, cat:x or category:\"my x\" (cat:\"\" is \
    uncategorized). Quote to search literally: \"-v\" finds the text -v, while -v excludes \
    every note containing v.";

/// Returns the tool catalog for `tools/list`.
///
/// When `service.is_read_only()` is true, only read-only tools are advertised.
pub fn list(service: &McpService) -> ListToolsResult {
    let mut tools = read_only_tools();
    if !service.is_read_only() {
        tools.extend(write_tools());
    }
    ListToolsResult { tools }
}

/// Handles a `tools/call` request.
pub fn call(service: &McpService, params: Value) -> Result<Value, JsonRpcError> {
    let Value::Object(mut map) = params else {
        return Err(JsonRpcError::invalid_params(
            "tools/call params must be a JSON object",
        ));
    };

    let Some(Value::String(name)) = map.remove("name") else {
        return Err(JsonRpcError::invalid_params(
            "tools/call requires a string \"name\"",
        ));
    };

    let arguments = match map.remove("arguments") {
        None | Some(Value::Null) => Value::Object(Map::new()),
        Some(obj @ Value::Object(_)) => obj,
        Some(_) => {
            return Err(JsonRpcError::invalid_params(
                "tools/call \"arguments\" must be a JSON object",
            ));
        }
    };

    let tool_result = match dispatch(service, &name, arguments)? {
        Ok(payload) => CallToolResult::ok_json(&payload)?,
        Err(error) => CallToolResult::error_json(&error.to_json()),
    };

    serde_json::to_value(tool_result).map_err(|error| {
        JsonRpcError::internal_error(format!("failed to encode CallToolResult: {error}"))
    })
}

fn dispatch(
    service: &McpService,
    name: &str,
    arguments: Value,
) -> Result<ServiceResult<Value>, JsonRpcError> {
    match name {
        "get_info" => Ok(run_get_info(service, arguments)),
        "list_notes" => Ok(run_list_notes(service, arguments)),
        "search_notes" => Ok(run_search_notes(service, arguments)),
        "get_note" => Ok(run_get_note(service, arguments)),
        "list_categories" => Ok(run_list_categories(service, arguments)),
        "list_links" => Ok(run_list_links(service, arguments)),
        "create_note" => Ok(run_create_note(service, arguments)),
        "update_note" => Ok(run_update_note(service, arguments)),
        "append_note" => Ok(run_append_note(service, arguments)),
        "delete_note" => Ok(run_delete_note(service, arguments)),
        "open_tile" => Ok(run_open_tile(service, arguments)),
        "close_tile" => Ok(run_close_tile(service, arguments)),
        "link_notes" => Ok(run_link_notes(service, arguments)),
        "unlink_notes" => Ok(run_unlink_notes(service, arguments)),
        "open_note" => Ok(run_open_note(service, arguments)),
        _ => Err(JsonRpcError::invalid_params(format!(
            "unknown tool: {name}"
        ))),
    }
}

// ----- Tool Argument Types & Handlers ----------------------------------------

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct EmptyArgs {}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct ListNotesArgs {
    category: Option<String>,
    color: Option<NoteColor>,
    pinned: Option<bool>,
    tile_open: Option<bool>,
    search: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct SearchNotesArgs {
    query: String,
    category: Option<String>,
    limit: Option<usize>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct IdArgs {
    id: String,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct CreateNoteArgs {
    body: String,
    title: Option<String>,
    category: Option<String>,
    color: Option<NoteColor>,
    #[serde(default)]
    pinned: bool,
    #[serde(default)]
    open_tile: bool,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UpdateNoteArgs {
    id: String,
    body: Option<String>,
    title: Option<String>,
    category: Option<String>,
    color: Option<NoteColor>,
    pinned: Option<bool>,
    if_unmodified_since: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct AppendNoteArgs {
    id: String,
    text: String,
    separator: Option<String>,
    if_unmodified_since: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct DeleteNoteArgs {
    id: String,
    if_unmodified_since: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct OpenTileArgs {
    id: String,
    layer: Option<Layer>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct LinkNotesArgs {
    id: String,
    target_id: String,
    label: Option<String>,
}

#[derive(Debug, Deserialize)]
#[serde(deny_unknown_fields)]
struct UnlinkNotesArgs {
    id: String,
    target_id: String,
}

fn run_get_info(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let _args: EmptyArgs = parse_args(arguments)?;
    to_json_value(service.info()?)
}

fn run_list_notes(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: ListNotesArgs = parse_args(arguments)?;
    let filter = NoteFilter {
        category: args.category,
        color: args.color,
        pinned: args.pinned,
        tile_open: args.tile_open,
        search: args.search,
        limit: args.limit,
    };
    to_json_value(service.list_notes(&filter)?)
}

fn run_search_notes(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: SearchNotesArgs = parse_args(arguments)?;
    if args.query.trim().is_empty() {
        return Err(ServiceError::invalid("search query must not be empty"));
    }
    let filter = NoteFilter {
        category: args.category,
        search: Some(args.query),
        limit: args.limit,
        ..NoteFilter::default()
    };
    to_json_value(service.list_notes(&filter)?)
}

fn run_get_note(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: IdArgs = parse_args(arguments)?;
    to_json_value(service.get_note(&args.id)?)
}

fn run_list_categories(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let _args: EmptyArgs = parse_args(arguments)?;
    to_json_value(service.list_categories()?)
}

fn run_list_links(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: IdArgs = parse_args(arguments)?;
    to_json_value(service.list_links(&args.id)?)
}

fn run_create_note(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: CreateNoteArgs = parse_args(arguments)?;
    let created = service.create_note(NewNote {
        body: args.body,
        title: args.title,
        category: args.category,
        color: args.color,
        pinned: args.pinned,
        open_tile: args.open_tile,
    })?;
    to_json_value(created)
}

fn run_update_note(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: UpdateNoteArgs = parse_args(arguments)?;
    let if_unmodified_since = parse_optional_rfc3339(args.if_unmodified_since.as_deref())?;
    let edited = service.update_note(
        &args.id,
        NotePatch {
            body: args.body,
            title: args.title,
            category: args.category,
            color: args.color,
            pinned: args.pinned,
            if_unmodified_since,
        },
    )?;
    to_json_value(edited)
}

fn run_append_note(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: AppendNoteArgs = parse_args(arguments)?;
    let if_unmodified_since = parse_optional_rfc3339(args.if_unmodified_since.as_deref())?;
    let edited = service.append_note(
        &args.id,
        &AppendText {
            text: args.text,
            separator: args.separator,
            if_unmodified_since,
        },
    )?;
    to_json_value(edited)
}

fn run_delete_note(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: DeleteNoteArgs = parse_args(arguments)?;
    let if_unmodified_since = parse_optional_rfc3339(args.if_unmodified_since.as_deref())?;
    let deleted = service.delete_note(&args.id, if_unmodified_since)?;
    to_json_value(deleted)
}

fn run_open_tile(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: OpenTileArgs = parse_args(arguments)?;
    to_json_value(service.open_tile(&args.id, args.layer)?)
}

fn run_close_tile(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: IdArgs = parse_args(arguments)?;
    to_json_value(service.close_tile(&args.id)?)
}

fn run_link_notes(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: LinkNotesArgs = parse_args(arguments)?;
    to_json_value(service.link_notes(&args.id, &args.target_id, args.label.as_deref())?)
}

fn run_unlink_notes(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: UnlinkNotesArgs = parse_args(arguments)?;
    to_json_value(service.unlink_notes(&args.id, &args.target_id)?)
}

fn run_open_note(service: &McpService, arguments: Value) -> ServiceResult<Value> {
    let args: IdArgs = parse_args(arguments)?;
    to_json_value(service.focus_note(&args.id)?)
}

fn parse_args<T: DeserializeOwned>(arguments: Value) -> ServiceResult<T> {
    serde_json::from_value(arguments)
        .map_err(|error| ServiceError::invalid(format!("invalid arguments: {error}")))
}

fn parse_optional_rfc3339(raw: Option<&str>) -> ServiceResult<Option<DateTime<Utc>>> {
    let Some(raw) = raw else {
        return Ok(None);
    };
    let parsed = DateTime::parse_from_rfc3339(raw.trim()).map_err(|error| {
        ServiceError::invalid(format!(
            "if_unmodified_since must be an RFC 3339 timestamp such as 2026-01-31T09:30:00Z: {error}"
        ))
    })?;
    Ok(Some(parsed.with_timezone(&Utc)))
}

fn to_json_value(value: impl Serialize) -> ServiceResult<Value> {
    serde_json::to_value(value).map_err(|error| {
        ServiceError::new(
            crate::error::ErrorKind::Io,
            format!("failed to serialize result: {error}"),
        )
    })
}

// ----- Tool Schemas ----------------------------------------------------------

fn id_property_schema() -> Value {
    json!({
        "type": "string",
        "description": "Note id: full UUID or a unique hex prefix of at least 4 hex digits."
    })
}

fn target_id_property_schema() -> Value {
    json!({
        "type": "string",
        "description": "Id of the note the link leads to, given like `id`."
    })
}

fn if_unmodified_since_schema() -> Value {
    json!({
        "type": "string",
        "format": "date-time",
        "description": "Optimistic concurrency guard: RFC 3339 timestamp (`updated_at` from a prior read). Refuses the change with code \"conflict\" if the note was edited more recently."
    })
}

fn read_only_tools() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "get_info",
            description: "Return Floret version, resolved config/data paths, note/category/tile counts, and whether the server is read-only.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            annotations: READ_ONLY_ANNOTATIONS,
        },
        ToolDefinition {
            name: "list_notes",
            description: "List notes (summaries without full body) in sidebar order (pinned first, then most recently edited). All set filters combine with AND.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "category": {
                        "type": "string",
                        "description": "Filter by category name. Pass \"\" (empty string) for uncategorized notes only."
                    },
                    "color": {
                        "type": "string",
                        "enum": COLOR_ENUM,
                        "description": "Filter by stationery color."
                    },
                    "pinned": {
                        "type": "boolean",
                        "description": "Filter by pin state."
                    },
                    "tile_open": {
                        "type": "boolean",
                        "description": "Filter by whether the note is shown as a desktop tile."
                    },
                    "search": {
                        "type": "string",
                        "description": SEARCH_SYNTAX
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Maximum number of notes to return (`total` still reports the full match count)."
                    }
                },
                "additionalProperties": false
            }),
            annotations: READ_ONLY_ANNOTATIONS,
        },
        ToolDefinition {
            name: "search_notes",
            description: "Search notes with a structured query (see `query`); every clause must match.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "query": {
                        "type": "string",
                        "minLength": 1,
                        "description": SEARCH_SYNTAX
                    },
                    "category": {
                        "type": "string",
                        "description": "Restrict search to this category (\"\" for uncategorized notes)."
                    },
                    "limit": {
                        "type": "integer",
                        "minimum": 0,
                        "description": "Maximum number of matching notes to return."
                    }
                },
                "required": ["query"],
                "additionalProperties": false
            }),
            annotations: READ_ONLY_ANNOTATIONS,
        },
        ToolDefinition {
            name: "get_note",
            description: "Read one note including its full Markdown `body` and `updated_at` timestamp (use `updated_at` as `if_unmodified_since` before editing).",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema()
                },
                "required": ["id"],
                "additionalProperties": false
            }),
            annotations: READ_ONLY_ANNOTATIONS,
        },
        ToolDefinition {
            name: "list_categories",
            description: "List all categories with their note counts, plus the count of uncategorized notes.",
            input_schema: json!({
                "type": "object",
                "properties": {},
                "additionalProperties": false
            }),
            annotations: READ_ONLY_ANNOTATIONS,
        },
        ToolDefinition {
            name: "list_links",
            description: "List the notes linked with a note, each with the `direction` of the link as seen from it (outgoing, incoming or both) and the `label`. Links are experimental: desktop tiles show them only if Settings > Desktop Tiles > Experiments is on, but the link tools work either way.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema()
                },
                "required": ["id"],
                "additionalProperties": false
            }),
            annotations: READ_ONLY_ANNOTATIONS,
        },
    ]
}

fn write_tools() -> Vec<ToolDefinition> {
    vec![
        ToolDefinition {
            name: "create_note",
            description: "Create a new Markdown note. Uses the app's default color unless `color` is specified, and creates `category` automatically if new.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "body": {
                        "type": "string",
                        "description": "Markdown body of the note."
                    },
                    "title": {
                        "type": "string",
                        "description": "Optional explicit title; omit or leave blank to derive the title from the body's first heading or line."
                    },
                    "category": {
                        "type": "string",
                        "description": "Optional category name (created if new; omit or leave blank for uncategorized)."
                    },
                    "color": {
                        "type": "string",
                        "enum": COLOR_ENUM,
                        "description": "Stationery color (defaults to the app's configured default)."
                    },
                    "pinned": {
                        "type": "boolean",
                        "description": "Pin the note to the top of the sidebar (default: false)."
                    },
                    "open_tile": {
                        "type": "boolean",
                        "description": "Also open the note as a desktop tile (default: false)."
                    }
                },
                "required": ["body"],
                "additionalProperties": false
            }),
            annotations: WRITE_ANNOTATIONS,
        },
        ToolDefinition {
            name: "update_note",
            description: "Update a note's body, title, category, color, or pin state. Pass `if_unmodified_since` from a prior `get_note` to avoid overwriting concurrent edits. Only `title` and `body` edits advance `updated_at`.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema(),
                    "body": {
                        "type": "string",
                        "description": "Replacement Markdown body."
                    },
                    "title": {
                        "type": "string",
                        "description": "New explicit title. Pass \"\" (blank) to clear the override and derive the title from the body."
                    },
                    "category": {
                        "type": "string",
                        "description": "Move to this category (created if new). Pass \"\" (blank) to make uncategorized."
                    },
                    "color": {
                        "type": "string",
                        "enum": COLOR_ENUM,
                        "description": "New stationery color."
                    },
                    "pinned": {
                        "type": "boolean",
                        "description": "Set pin state."
                    },
                    "if_unmodified_since": if_unmodified_since_schema()
                },
                "required": ["id"],
                "additionalProperties": false
            }),
            annotations: WRITE_ANNOTATIONS,
        },
        ToolDefinition {
            name: "append_note",
            description: "Append Markdown text to the end of a note's body without replacing existing content. Inserts `separator` (default \"\\n\") unless the body is empty or already ends with it.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema(),
                    "text": {
                        "type": "string",
                        "description": "Text to append to the note body."
                    },
                    "separator": {
                        "type": "string",
                        "description": "Separator inserted between existing body and `text` (default: \"\\n\")."
                    },
                    "if_unmodified_since": if_unmodified_since_schema()
                },
                "required": ["id", "text"],
                "additionalProperties": false
            }),
            annotations: WRITE_ANNOTATIONS,
        },
        ToolDefinition {
            name: "delete_note",
            description: "Move a note to the OS trash (recoverable). Pass `if_unmodified_since` from a prior read to avoid deleting a note edited concurrently.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema(),
                    "if_unmodified_since": if_unmodified_since_schema()
                },
                "required": ["id"],
                "additionalProperties": false
            }),
            annotations: DESTRUCTIVE_ANNOTATIONS,
        },
        ToolDefinition {
            name: "open_tile",
            description: "Mark a note as shown on the desktop (optionally setting its window layer) and notify a running Floret app.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema(),
                    "layer": {
                        "type": "string",
                        "enum": LAYER_ENUM,
                        "description": "Optional desktop tile window layer."
                    }
                },
                "required": ["id"],
                "additionalProperties": false
            }),
            annotations: IDEMPOTENT_WRITE_ANNOTATIONS,
        },
        ToolDefinition {
            name: "close_tile",
            description: "Close a note's desktop tile and notify a running Floret app.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema()
                },
                "required": ["id"],
                "additionalProperties": false
            }),
            annotations: IDEMPOTENT_WRITE_ANNOTATIONS,
        },
        ToolDefinition {
            name: "link_notes",
            description: "Link a note to another one, or change the label of that link. Does not advance `updated_at`. Experimental; see `list_links`.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema(),
                    "target_id": target_id_property_schema(),
                    "label": {
                        "type": "string",
                        "maxLength": MAX_LABEL_CHARS,
                        "description": format!(
                            "What the link means, such as \"next\": one line of at most {MAX_LABEL_CHARS} characters. Omit to keep the label of an existing link; pass \"\" (blank) to remove it."
                        )
                    }
                },
                "required": ["id", "target_id"],
                "additionalProperties": false
            }),
            annotations: IDEMPOTENT_WRITE_ANNOTATIONS,
        },
        ToolDefinition {
            name: "unlink_notes",
            description: "Remove the link from a note to another one. A link that leads the other way stays; swap the ids to remove it. Experimental; see `list_links`.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema(),
                    "target_id": target_id_property_schema()
                },
                "required": ["id", "target_id"],
                "additionalProperties": false
            }),
            annotations: IDEMPOTENT_WRITE_ANNOTATIONS,
        },
        ToolDefinition {
            name: "open_note",
            description: "Select a note in the running Floret app and raise its main window. Returns code \"app_not_running\" when no running app is reachable.",
            input_schema: json!({
                "type": "object",
                "properties": {
                    "id": id_property_schema()
                },
                "required": ["id"],
                "additionalProperties": false
            }),
            annotations: IDEMPOTENT_WRITE_ANNOTATIONS,
        },
    ]
}

#[cfg(test)]
mod tests {
    use floret_core::storage::DeleteMode;
    use tempfile::TempDir;

    use super::*;
    use crate::backend::ServiceOptions;
    use crate::protocol::error_code;

    fn test_service(read_only: bool) -> (TempDir, McpService) {
        let home = tempfile::tempdir().expect("home");
        let service = McpService::open(&ServiceOptions {
            home: Some(home.path().to_path_buf()),
            read_only,
            ..ServiceOptions::default()
        })
        .expect("open")
        .with_delete_mode(DeleteMode::Permanent);
        (home, service)
    }

    fn decode_tool_payload(result: &Value) -> Value {
        let text = result["content"][0]["text"].as_str().expect("text content");
        serde_json::from_str(text).expect("valid JSON payload")
    }

    #[test]
    fn read_only_hides_write_tools_and_refuses_direct_calls() {
        let (_home, rw) = test_service(false);
        let (_home_ro, ro) = test_service(true);

        let rw_names: Vec<&str> = list(&rw).tools.into_iter().map(|t| t.name).collect();
        let ro_names: Vec<&str> = list(&ro).tools.into_iter().map(|t| t.name).collect();

        assert_eq!(rw_names.len(), 15);
        assert_eq!(
            ro_names,
            vec![
                "get_info",
                "list_notes",
                "search_notes",
                "get_note",
                "list_categories",
                "list_links"
            ]
        );

        let link = json!({"id": "0193abcd", "target_id": "0193abce"});
        for (name, arguments) in [
            ("create_note", json!({"body": "nope"})),
            ("link_notes", link.clone()),
            ("unlink_notes", link),
        ] {
            let refused = call(&ro, json!({"name": name, "arguments": arguments}))
                .expect("domain error, not protocol error");
            assert_eq!(refused["isError"], true);
            let payload = decode_tool_payload(&refused);
            assert_eq!(payload["error"]["code"], "read_only");
        }
    }

    #[test]
    fn a_leading_hyphen_negates_unless_quoted() {
        let (_home, service) = test_service(false);
        for body in ["run it with -v", "vanilla", "milk"] {
            call(
                &service,
                json!({"name": "create_note", "arguments": {"body": body}}),
            )
            .expect("create");
        }
        let found = |tool: &str, key: &str, query: &str| -> Vec<String> {
            let result = call(
                &service,
                json!({"name": tool, "arguments": { (key): query }}),
            )
            .expect("call");
            decode_tool_payload(&result)["notes"]
                .as_array()
                .expect("notes")
                .iter()
                .map(|note| note["title"].as_str().expect("title").to_owned())
                .collect()
        };
        for (tool, key) in [("search_notes", "query"), ("list_notes", "search")] {
            assert_eq!(found(tool, key, "-v"), ["milk"]);
            assert_eq!(found(tool, key, "\"-v\""), ["run it with -v"]);
        }
    }

    #[test]
    fn unknown_tool_and_malformed_call_params_return_protocol_errors() {
        let (_home, service) = test_service(false);

        let unknown = call(&service, json!({"name": "does_not_exist"}))
            .expect_err("unknown tool is invalid params");
        assert_eq!(unknown.code, error_code::INVALID_PARAMS);
        assert!(unknown.message.contains("does_not_exist"));

        let missing_name = call(&service, json!({})).expect_err("missing name");
        assert_eq!(missing_name.code, error_code::INVALID_PARAMS);

        let bad_args_type = call(&service, json!({"name": "get_info", "arguments": [1, 2]}))
            .expect_err("non-object arguments");
        assert_eq!(bad_args_type.code, error_code::INVALID_PARAMS);
    }

    #[test]
    fn unknown_argument_fields_and_bad_timestamps_return_tool_errors() {
        let (_home, service) = test_service(false);

        let extra_field = call(
            &service,
            json!({"name": "create_note", "arguments": {"body": "hi", "tags": ["a"]}}),
        )
        .expect("tool error");
        assert_eq!(extra_field["isError"], true);
        assert_eq!(
            decode_tool_payload(&extra_field)["error"]["code"],
            "invalid_input"
        );

        let bad_time = call(
            &service,
            json!({
                "name": "update_note",
                "arguments": {
                    "id": "0193abcd",
                    "body": "x",
                    "if_unmodified_since": "yesterday"
                }
            }),
        )
        .expect("tool error");
        assert_eq!(bad_time["isError"], true);
        let payload = decode_tool_payload(&bad_time);
        assert_eq!(payload["error"]["code"], "invalid_input");
        assert!(
            payload["error"]["message"]
                .as_str()
                .is_some_and(|m| m.contains("RFC 3339"))
        );

        let blank_search = call(
            &service,
            json!({"name": "search_notes", "arguments": {"query": "   "}}),
        )
        .expect("tool error");
        assert_eq!(blank_search["isError"], true);
        assert_eq!(
            decode_tool_payload(&blank_search)["error"]["code"],
            "invalid_input"
        );
    }
}
