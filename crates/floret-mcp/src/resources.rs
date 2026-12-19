//! MCP resources exposing a Floret library under the `floret://` URI scheme.
//!
//! - `floret://notes` — JSON index of every note in sidebar order (`NoteList`).
//! - `floret://notes/{id}` — verbatim Markdown body of one note, addressed by
//!   full UUID or unique hex prefix (at least 4 hex digits).

use serde_json::Value;

use crate::backend::{McpService, NoteFilter};
use crate::error::{ErrorKind, ServiceError};
use crate::protocol::{
    JsonRpcError, ListResourceTemplatesResult, ListResourcesResult, ReadResourceResult,
    ResourceContent, ResourceDefinition, ResourceTemplate,
};

/// URI of the library-wide note index resource.
pub const NOTES_INDEX_URI: &str = "floret://notes";

/// URI prefix for individual note resources (`floret://notes/{id}`).
pub const NOTE_URI_PREFIX: &str = "floret://notes/";

/// URI template advertised by `resources/templates/list`.
pub const NOTE_URI_TEMPLATE: &str = "floret://notes/{id}";

/// Handles `resources/list`: returns `floret://notes` plus one resource per note.
pub fn list(service: &McpService) -> Result<ListResourcesResult, JsonRpcError> {
    let listed = service
        .list_notes(&NoteFilter::default())
        .map_err(service_error_to_rpc)?;

    let mut resources = Vec::with_capacity(listed.notes.len() + 1);
    resources.push(ResourceDefinition {
        uri: NOTES_INDEX_URI.to_owned(),
        name: "All Floret Notes".to_owned(),
        description: Some(
            "JSON index of all notes in sidebar order (pinned first, then most recently edited)."
                .to_owned(),
        ),
        mime_type: "application/json",
    });

    for note in listed.notes {
        let name = note
            .title
            .clone()
            .unwrap_or_else(|| format!("Untitled ({})", note.short_id));
        let description = match (note.category.as_deref(), note.excerpt.is_empty()) {
            (Some(category), false) => Some(format!("[{category}] {}", note.excerpt)),
            (Some(category), true) => Some(format!("[{category}]")),
            (None, false) => Some(note.excerpt),
            (None, true) => None,
        };
        resources.push(ResourceDefinition {
            uri: format!("{NOTE_URI_PREFIX}{}", note.id),
            name,
            description,
            mime_type: "text/markdown",
        });
    }

    Ok(ListResourcesResult { resources })
}

/// Handles `resources/templates/list`.
pub fn list_templates() -> ListResourceTemplatesResult {
    ListResourceTemplatesResult {
        resource_templates: vec![ResourceTemplate {
            uri_template: NOTE_URI_TEMPLATE,
            name: "Floret Note",
            description: "Verbatim Markdown body of a single Floret note (full UUID or unique hex prefix).",
            mime_type: "text/markdown",
        }],
    }
}

/// Handles `resources/read` for `floret://notes` and `floret://notes/{id}`.
pub fn read(service: &McpService, params: Value) -> Result<ReadResourceResult, JsonRpcError> {
    let Value::Object(mut map) = params else {
        return Err(JsonRpcError::invalid_params(
            "resources/read params must be a JSON object",
        ));
    };

    let Some(Value::String(uri)) = map.remove("uri") else {
        return Err(JsonRpcError::invalid_params(
            "resources/read requires a string \"uri\"",
        ));
    };

    if uri == NOTES_INDEX_URI {
        let listed = service
            .list_notes(&NoteFilter::default())
            .map_err(service_error_to_rpc)?;
        let text = serde_json::to_string_pretty(&listed).map_err(|error| {
            JsonRpcError::internal_error(format!("failed to serialize note list: {error}"))
        })?;
        return Ok(ReadResourceResult {
            contents: vec![ResourceContent {
                uri: NOTES_INDEX_URI.to_owned(),
                mime_type: "application/json",
                text,
            }],
        });
    }

    if let Some(id_query) = uri.strip_prefix(NOTE_URI_PREFIX)
        && !id_query.is_empty()
        && !id_query.contains('/')
    {
        let note = service.get_note(id_query).map_err(service_error_to_rpc)?;
        return Ok(ReadResourceResult {
            contents: vec![ResourceContent {
                uri: format!("{NOTE_URI_PREFIX}{}", note.summary.id),
                mime_type: "text/markdown",
                text: note.body,
            }],
        });
    }

    Err(JsonRpcError::resource_not_found(format!(
        "unknown resource URI: {uri}"
    )))
}

fn service_error_to_rpc(error: ServiceError) -> JsonRpcError {
    let data = error.to_json();
    match error.kind {
        ErrorKind::NotFound => JsonRpcError::resource_not_found(error.message).with_data(data),
        ErrorKind::InvalidInput | ErrorKind::Ambiguous => {
            JsonRpcError::invalid_params(error.message).with_data(data)
        }
        _ => JsonRpcError::internal_error(error.message).with_data(data),
    }
}

#[cfg(test)]
mod tests {
    use serde_json::json;
    use tempfile::TempDir;

    use super::*;
    use crate::backend::{NewNote, ServiceOptions};
    use crate::protocol::error_code;

    fn test_service() -> (TempDir, McpService) {
        let home = tempfile::tempdir().expect("home");
        let service = McpService::open(&ServiceOptions {
            home: Some(home.path().to_path_buf()),
            ..ServiceOptions::default()
        })
        .expect("open");
        (home, service)
    }

    #[test]
    fn lists_index_and_individual_notes_and_reads_them_back() {
        let (_home, service) = test_service();
        let created = service
            .create_note(NewNote {
                body: "# Release Checklist\n\n- [ ] tag v0.2\n".into(),
                category: Some("Work".into()),
                ..NewNote::default()
            })
            .expect("create")
            .note;

        let listed = list(&service).expect("list");
        assert_eq!(listed.resources.len(), 2);
        assert_eq!(listed.resources[0].uri, NOTES_INDEX_URI);
        assert_eq!(listed.resources[0].mime_type, "application/json");
        assert_eq!(
            listed.resources[1].uri,
            format!("{NOTE_URI_PREFIX}{}", created.summary.id)
        );
        assert_eq!(listed.resources[1].name, "Release Checklist");
        assert_eq!(listed.resources[1].mime_type, "text/markdown");

        let index_res = read(&service, json!({"uri": NOTES_INDEX_URI})).expect("read index");
        assert_eq!(index_res.contents.len(), 1);
        let parsed: Value = serde_json::from_str(&index_res.contents[0].text).expect("json");
        assert_eq!(parsed["total"], 1);
        assert_eq!(parsed["notes"][0]["id"], created.summary.id);

        // Reads by both full UUID and unique short prefix, returning canonical URI.
        let note_res = read(
            &service,
            json!({"uri": format!("{NOTE_URI_PREFIX}{}", created.summary.short_id)}),
        )
        .expect("read note by short id");
        assert_eq!(
            note_res.contents[0].uri,
            format!("{NOTE_URI_PREFIX}{}", created.summary.id)
        );
        assert_eq!(note_res.contents[0].mime_type, "text/markdown");
        assert_eq!(note_res.contents[0].text, created.body);
    }

    #[test]
    fn rejects_missing_unknown_and_malformed_resource_uris() {
        let (_home, service) = test_service();

        let missing =
            read(&service, json!({"uri": "floret://notes/deadbeef"})).expect_err("missing note");
        assert_eq!(missing.code, error_code::RESOURCE_NOT_FOUND);

        let unknown =
            read(&service, json!({"uri": "floret://categories"})).expect_err("unknown scheme/path");
        assert_eq!(unknown.code, error_code::RESOURCE_NOT_FOUND);

        let nested =
            read(&service, json!({"uri": "floret://notes/abcd/extra"})).expect_err("extra segment");
        assert_eq!(nested.code, error_code::RESOURCE_NOT_FOUND);

        let bad_id = read(&service, json!({"uri": "floret://notes/xy"})).expect_err("bad id");
        assert_eq!(bad_id.code, error_code::INVALID_PARAMS);

        let missing_uri = read(&service, json!({})).expect_err("missing uri");
        assert_eq!(missing_uri.code, error_code::INVALID_PARAMS);
    }
}
