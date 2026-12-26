//! End-to-end integration tests for the `floret-cli` binary: CLI parsing,
//! JSON and plain-text output, exit codes, prefix lookup, optimistic
//! concurrency, tasks, categories, tiles, and live IPC delivery to a test
//! primary instance.

use std::io::{BufRead as _, BufReader, Write as _};
use std::path::Path;
use std::process::{Child, Command, Output, Stdio};
use std::time::Duration;

use floret_platform::single_instance::{InstanceMessage, NativeInstanceGuard};
use serde_json::{Value, json};

fn bin() -> &'static str {
    env!("CARGO_BIN_EXE_floret-cli")
}

fn run_cli(args: &[&str], stdin_data: Option<&str>) -> Output {
    let mut cmd = Command::new(bin());
    cmd.args(args);
    cmd.stdout(Stdio::piped()).stderr(Stdio::piped());
    if stdin_data.is_some() {
        cmd.stdin(Stdio::piped());
    } else {
        cmd.stdin(Stdio::null());
    }
    let mut child = cmd.spawn().expect("spawn floret-cli");
    if let Some(input) = stdin_data {
        child
            .stdin
            .take()
            .expect("stdin")
            .write_all(input.as_bytes())
            .expect("write stdin");
    }
    child.wait_with_output().expect("wait floret-cli")
}

fn stdout_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stdout).into_owned()
}

fn stderr_str(out: &Output) -> String {
    String::from_utf8_lossy(&out.stderr).into_owned()
}

fn json_stdout(out: &Output) -> Value {
    assert!(
        out.status.success(),
        "expected exit 0, got {:?}\nstdout: {}\nstderr: {}",
        out.status.code(),
        stdout_str(out),
        stderr_str(out)
    );
    serde_json::from_slice(&out.stdout).unwrap_or_else(|e| {
        panic!("invalid json stdout: {e}\nraw: {}", stdout_str(out));
    })
}

#[test]
fn note_crud_search_append_body_only_and_optimistic_locking() {
    let home = tempfile::tempdir().expect("home");
    let home_str = home.path().to_str().expect("utf8 path");

    // 1. Info on empty library.
    let info = json_stdout(&run_cli(
        &["--home", home_str, "--no-notify", "--json", "info"],
        None,
    ));
    assert_eq!(info["note_count"], 0);
    assert_eq!(info["category_count"], 0);
    assert_eq!(info["open_tile_count"], 0);

    // 2. Create note via --stdin with category, color, pin.
    let created = json_stdout(&run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "create",
            "--stdin",
            "--category",
            "Work",
            "--color",
            "blue",
            "--pinned",
        ],
        Some("# Sprint Plan\n\n- [ ] Ship CLI\n- [x] Lock store\n"),
    ));
    assert_eq!(created["gui_notified"], false);
    let note = &created["note"];
    let id = note["id"].as_str().expect("id").to_owned();
    let short_id = note["short_id"].as_str().expect("short_id").to_owned();
    let updated_at = note["updated_at"].as_str().expect("updated_at").to_owned();
    assert_eq!(note["title"], "Sprint Plan");
    assert_eq!(note["category"], "Work");
    assert_eq!(note["color"], "blue");
    assert_eq!(note["pinned"], true);

    // 3. Get by short prefix, including --body-only verbatim even with --json.
    let got = json_stdout(&run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "get",
            &short_id,
        ],
        None,
    ));
    assert_eq!(got["id"], id);

    let raw = run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "get",
            &short_id,
            "--body-only",
        ],
        None,
    );
    assert!(raw.status.success());
    assert_eq!(
        stdout_str(&raw),
        "# Sprint Plan\n\n- [ ] Ship CLI\n- [x] Lock store\n"
    );

    // 4. Append with matching --if-unmodified-since succeeds.
    let appended = json_stdout(&run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "append",
            &short_id,
            "- [ ] Write docs",
            "--if-unmodified-since",
            &updated_at,
        ],
        None,
    ));
    assert_eq!(appended["changed"], true);
    assert!(
        appended["note"]["body"]
            .as_str()
            .expect("body")
            .ends_with("- [ ] Write docs")
    );

    // 5. Reusing the stale timestamp fails with exit code 4 (conflict).
    let stale_out = run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "update",
            &short_id,
            "--body",
            "overwrite attempt",
            "--if-unmodified-since",
            "2020-01-01T00:00:00Z",
        ],
        None,
    );
    assert_eq!(stale_out.status.code(), Some(4));
    let stale_err: Value = serde_json::from_slice(&stale_out.stderr).expect("json stderr");
    assert_eq!(stale_err["error"]["code"], "conflict");
    assert!(stale_err["error"]["updated_at"].is_string());

    // 6. Search and list filtering.
    let searched = json_stdout(&run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "search",
            "ship sprint",
            "--category",
            "Work",
        ],
        None,
    ));
    assert_eq!(searched["total"], 1);
    assert_eq!(searched["notes"][0]["id"], id);

    // 7. Update with no fields -> exit code 2 (usage).
    let empty_update = run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "update",
            &short_id,
        ],
        None,
    );
    assert_eq!(empty_update.status.code(), Some(2));
    let err_json: Value = serde_json::from_slice(&empty_update.stderr).expect("json stderr");
    assert_eq!(err_json["error"]["code"], "usage");

    // 8. Permanent delete refuses short prefix (exit 2) and stale timestamp (exit 4),
    // then succeeds with the full UUID and current timestamp.
    let short_perm = run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "delete",
            &short_id,
            "--permanent",
        ],
        None,
    );
    assert_eq!(short_perm.status.code(), Some(2));
    let short_perm_err: Value = serde_json::from_slice(&short_perm.stderr).expect("json stderr");
    assert_eq!(short_perm_err["error"]["code"], "usage");
    assert_eq!(short_perm_err["error"]["retryable"], false);

    let stale_delete = run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "delete",
            &id,
            "--permanent",
            "--if-unmodified-since",
            "2020-01-01T00:00:00Z",
        ],
        None,
    );
    assert_eq!(stale_delete.status.code(), Some(4));

    let latest_updated_at = appended["note"]["updated_at"]
        .as_str()
        .expect("latest updated_at");
    let deleted = json_stdout(&run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "delete",
            &id,
            "--permanent",
            "--if-unmodified-since",
            latest_updated_at,
        ],
        None,
    ));
    assert_eq!(deleted["permanent"], true);

    let missing = run_cli(
        &[
            "--home",
            home_str,
            "--no-notify",
            "--json",
            "note",
            "get",
            &short_id,
        ],
        None,
    );
    assert_eq!(missing.status.code(), Some(3));
    let missing_json: Value = serde_json::from_slice(&missing.stderr).expect("json stderr");
    assert_eq!(missing_json["error"]["code"], "not_found");
}

#[test]
fn tasks_categories_and_tiles_round_trip() {
    let data = tempfile::tempdir().expect("data");
    let data_str = data.path().to_str().expect("utf8 path");

    // Create note with tasks.
    let created = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "note",
            "create",
            "--body",
            "- [ ] first\n- [x] second\n",
        ],
        None,
    ));
    let id = created["note"]["id"].as_str().expect("id").to_owned();

    // List tasks.
    let tasks = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "task",
            "list",
            &id,
        ],
        None,
    ));
    assert_eq!(tasks["tasks"].as_array().expect("tasks").len(), 2);
    assert_eq!(tasks["tasks"][0]["checked"], false);
    assert_eq!(tasks["tasks"][1]["checked"], true);

    // Toggle task 0.
    let toggled = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "task",
            "toggle",
            &id,
            "0",
        ],
        None,
    ));
    assert_eq!(toggled["task"]["checked"], true);
    assert_eq!(toggled["task"]["text"], "first");

    // Out-of-bounds task index -> exit code 3.
    let missing_task = run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "task",
            "toggle",
            &id,
            "9",
        ],
        None,
    );
    assert_eq!(missing_task.status.code(), Some(3));

    // Category CRUD.
    json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "category",
            "create",
            "Inbox",
        ],
        None,
    ));
    json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "note",
            "update",
            &id,
            "--category",
            "Inbox",
        ],
        None,
    ));
    let renamed = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "category",
            "rename",
            "Inbox",
            "Done",
        ],
        None,
    ));
    assert_eq!(renamed["updated_notes"], 1);

    let cats = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "category",
            "list",
        ],
        None,
    ));
    assert_eq!(cats["categories"][0]["name"], "Done");
    assert_eq!(cats["categories"][0]["note_count"], 1);

    let deleted_cat = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "category",
            "delete",
            "Done",
        ],
        None,
    ));
    assert_eq!(deleted_cat["updated_notes"], 1);

    // Tile open with layer, list, close.
    let opened = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "tile",
            "open",
            &id,
            "--layer",
            "always-on-top",
        ],
        None,
    ));
    assert_eq!(opened["note"]["tile_open"], true);
    assert_eq!(opened["note"]["layer"], "always-on-top");

    let tiles = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "tile",
            "list",
        ],
        None,
    ));
    assert_eq!(tiles["total"], 1);

    let closed = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--no-notify",
            "--json",
            "tile",
            "close",
            &id,
        ],
        None,
    ));
    assert_eq!(closed["note"]["tile_open"], false);
}

#[test]
fn notifies_running_primary_over_ipc_and_reports_absent_app_for_open() {
    let data = tempfile::tempdir().expect("data");
    let data_str = data.path().to_str().expect("utf8 path");
    let key = format!(
        "floret-cli-test-{}",
        &uuid::Uuid::now_v7().simple().to_string()[..12]
    );

    // With no primary listening, creating succeeds with gui_notified=false.
    let created = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--instance-key",
            &key,
            "--json",
            "note",
            "create",
            "--body",
            "IPC test note",
        ],
        None,
    ));
    let id = created["note"]["id"].as_str().expect("id").to_owned();
    assert_eq!(created["gui_notified"], false);

    // `note open` without a running app exits 6 with code app_not_running.
    let open_offline = run_cli(
        &[
            "--data-dir",
            data_str,
            "--instance-key",
            &key,
            "--json",
            "note",
            "open",
            &id,
        ],
        None,
    );
    assert_eq!(open_offline.status.code(), Some(6));
    let err: Value = serde_json::from_slice(&open_offline.stderr).expect("json stderr");
    assert_eq!(err["error"]["code"], "app_not_running");
    assert_eq!(err["error"]["retryable"], false);

    // Start a test primary instance and confirm IPC messages arrive.
    let (_guard, rx) = NativeInstanceGuard::acquire_with_key(&key).expect("acquire primary");
    let rx = rx.expect("primary receiver");

    let opened = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--instance-key",
            &key,
            "--json",
            "tile",
            "open",
            &id,
        ],
        None,
    ));
    assert_eq!(opened["gui_notified"], true);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).expect("open_tile"),
        InstanceMessage::OpenTile(id.clone())
    );

    let focused = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--instance-key",
            &key,
            "--json",
            "note",
            "open",
            &id,
        ],
        None,
    ));
    assert_eq!(focused["gui_notified"], true);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).expect("focus_note"),
        InstanceMessage::FocusNote(id.clone())
    );

    let closed = json_stdout(&run_cli(
        &[
            "--data-dir",
            data_str,
            "--instance-key",
            &key,
            "--json",
            "tile",
            "close",
            &id,
        ],
        None,
    ));
    assert_eq!(closed["gui_notified"], true);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).expect("close_tile"),
        InstanceMessage::CloseTile(id)
    );
}

#[test]
fn links_can_be_added_listed_and_removed() {
    let data = tempfile::tempdir().expect("data");
    let key = format!(
        "floret-cli-link-{}",
        &uuid::Uuid::now_v7().simple().to_string()[..12]
    );
    let base = [
        "--data-dir",
        data.path().to_str().expect("utf8 path"),
        "--instance-key",
        &key,
    ];
    let run = |args: &[&str]| run_cli(&[&base[..], args].concat(), None);
    let run_json = |args: &[&str]| json_stdout(&run(&[&["--json"], args].concat()));
    let link = |args: &[&str]| run_json(&[&["link"], args].concat());
    let refused = |args: &[&str]| -> (Option<i32>, Value) {
        let out = run(&[&["--json", "link"], args].concat());
        let error: Value = serde_json::from_slice(&out.stderr).expect("json stderr");
        (out.status.code(), error["error"]["code"].clone())
    };

    let [idea, plan] = ["Idea", "Plan"].map(|body| {
        let created = run_json(&["note", "create", "--body", body]);
        created["note"]["id"].as_str().expect("id").to_owned()
    });
    let summary = |id: &str| {
        let mut note = run_json(&["note", "get", id]);
        note.as_object_mut().expect("object").remove("body");
        note
    };
    let (idea_note, plan_note) = (summary(&idea), summary(&plan));
    let short = |note: &Value| note["short_id"].as_str().expect("short_id").to_owned();
    let (idea_short, plan_short) = (short(&idea_note), short(&plan_note));
    let result = |changed: bool, gui_notified: bool| {
        json!({
            "note": idea_note,
            "target": plan_note,
            "changed": changed,
            "linked_in_text": false,
            "gui_notified": gui_notified,
        })
    };

    assert_eq!(stdout_str(&run(&["link", "list", &idea])), "No links.\n");
    assert_eq!(
        link(&["add", &idea_short, &plan_short]),
        result(true, false)
    );

    // A running app is told only if something changed.
    let (guard, rx) = NativeInstanceGuard::acquire_with_key(&key).expect("acquire primary");
    let rx = rx.expect("primary receiver");
    assert_eq!(link(&["add", &idea, &plan]), result(false, false));
    assert_eq!(
        link(&["add", &idea, &plan, "--label", "-next"]),
        result(true, true)
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).expect("reload"),
        InstanceMessage::Reload
    );
    assert!(rx.try_recv().is_err(), "nothing else was sent");
    drop((guard, rx));

    assert_eq!(
        link(&["list", &idea]),
        json!({
            "note": idea_note,
            "links": [{
                "direction": "outgoing",
                "origin": "stored",
                "label": "-next",
                "note": plan_note,
            }],
            "total": 1,
        }),
        "the notes themselves, with their `updated_at`, are as before"
    );
    let table = stdout_str(&run(&["link", "list", &plan]));
    let row = table.lines().nth(1).expect("row");
    assert_eq!(
        row.split_whitespace().collect::<Vec<_>>(),
        [idea_short.as_str(), "incoming", "-next", "Idea"]
    );

    // The link starts at the idea, so the plan has none to remove.
    let reversed = run(&["link", "remove", &plan, &idea]);
    assert!(reversed.status.success());
    let text = stdout_str(&reversed);
    assert!(text.starts_with("not linked"), "{text}");
    assert!(
        text.contains(&format!("`link remove {idea_short} {plan_short}`")),
        "{text}"
    );
    assert_eq!(link(&["remove", &idea, &plan]), result(true, false));
    assert_eq!(link(&["remove", &idea, &plan]), result(false, false));

    let invalid = (Some(2), json!("invalid_input"));
    assert_eq!(refused(&["add", &idea, &idea]), invalid);
    let long = "x".repeat(33);
    assert_eq!(refused(&["add", &idea, &plan, "--label", &long]), invalid);
    let unknown = uuid::Uuid::now_v7().to_string();
    let not_found = (Some(3), json!("not_found"));
    assert_eq!(refused(&["add", &idea, &unknown]), not_found);
    assert_eq!(refused(&["list", &unknown]), not_found);
    // Ids start with the time, so those of new notes begin alike.
    let ambiguous = (Some(3), json!("ambiguous"));
    assert_eq!(refused(&["remove", &idea, &plan[..4]]), ambiguous);

    // What the text says, only the text can take back.
    run_json(&["note", "update", &idea, "--body", "Idea for [[plan]]"]);
    let table = stdout_str(&run(&["link", "list", &idea]));
    assert!(table.contains("(in the text)"), "{table}");
    let listed = link(&["list", &plan])["links"][0].clone();
    assert_eq!(
        [&listed["direction"], &listed["origin"], &listed["label"]],
        [&json!("incoming"), &json!("text"), &Value::Null]
    );
    let not_removed = link(&["remove", &idea, &plan]);
    assert_eq!(
        (&not_removed["changed"], &not_removed["linked_in_text"]),
        (&json!(false), &json!(true))
    );
    let text = stdout_str(&run(&["link", "remove", &idea, &plan]));
    let hint = format!("the text of {idea_short} links to {plan_short}");
    assert!(text.contains(&hint), "{text}");
    let found = |query: &str| -> Vec<Value> {
        let found = run_json(&["note", "search", query]);
        let notes = found["notes"].as_array().expect("notes");
        notes.iter().map(|note| note["id"].clone()).collect()
    };
    assert_eq!(found("has:links").len(), 2);
    assert_eq!(found(&format!("links:{idea}")), [json!(plan)]);
    assert_eq!(found("-has:links"), [] as [Value; 0]);

    link(&["add", &idea, &plan]);
    run_json(&["note", "delete", &plan, "--permanent"]);
    assert_eq!(link(&["list", &idea])["links"], json!([]));
}

/// A link to a deleted note stays, as the note may come back from the trash, until
/// somebody changes the links of the note.
#[test]
fn changing_links_drops_those_to_deleted_notes() {
    let data = tempfile::tempdir().expect("data");
    let base = [
        "--data-dir",
        data.path().to_str().expect("utf8 path"),
        "--no-notify",
        "--json",
    ];
    let run = |args: &[&str]| json_stdout(&run_cli(&[&base[..], args].concat(), None));
    let [idea, plan, log] = ["Idea", "Plan", "Log"].map(|body| {
        let created = run(&["note", "create", "--body", body]);
        created["note"]["id"].as_str().expect("id").to_owned()
    });
    let metadata = data.path().join("meta").join(format!("{idea}.json"));
    let stored = || -> usize {
        let text = std::fs::read_to_string(&metadata).expect("metadata");
        let metadata: Value = serde_json::from_str(&text).expect("json");
        metadata["links"].as_array().map_or(0, Vec::len)
    };

    run(&["link", "add", &idea, &plan]);
    run(&["note", "delete", &plan, "--permanent"]);
    assert_eq!(stored(), 1);
    run(&["link", "add", &idea, &log]);
    assert_eq!(stored(), 1);
    run(&["link", "remove", &idea, &log]);
    assert_eq!(stored(), 0);
}

#[test]
fn clap_usage_error_respects_json_flag() {
    let out = run_cli(&["--json", "note", "--no-such-flag"], None);
    assert_eq!(out.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&out.stderr).expect("json stderr");
    assert_eq!(err["error"]["code"], "usage");
}

#[test]
fn mcp_subcommand_speaks_stdio_jsonrpc_and_persists_notes() {
    let data = tempfile::tempdir().expect("data");
    let data_str = data.path().to_str().expect("utf8 path");

    let requests = [
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "initialize",
            "params": { "protocolVersion": "2025-06-18", "capabilities": {} }
        }),
        json!({
            "jsonrpc": "2.0",
            "method": "notifications/initialized"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 2,
            "method": "tools/list"
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": {
                "name": "create_note",
                "arguments": {
                    "body": "# From CLI MCP\n\n- [ ] verify disk persistence\n",
                    "category": "Agents"
                }
            }
        }),
    ];
    let mut stdin_payload = String::new();
    for req in &requests {
        stdin_payload.push_str(&req.to_string());
        stdin_payload.push('\n');
    }

    let out = run_cli(
        &["--data-dir", data_str, "--no-notify", "mcp"],
        Some(&stdin_payload),
    );
    assert!(
        out.status.success(),
        "expected exit 0, got {:?}; stderr: {}",
        out.status.code(),
        stderr_str(&out)
    );

    let stdout = stdout_str(&out);
    let lines: Vec<Value> = stdout
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|error| {
                panic!("non-JSON-RPC line leaked onto stdout: {line:?} ({error})")
            })
        })
        .collect();
    assert_eq!(lines.len(), 3, "3 requests + 1 notification -> 3 responses");
    assert_eq!(lines[0]["result"]["protocolVersion"], "2025-06-18");

    let tools = lines[1]["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 15);

    assert!(lines[2]["result"].get("isError").is_none());
    let created: Value = serde_json::from_str(
        lines[2]["result"]["content"][0]["text"]
            .as_str()
            .expect("created text"),
    )
    .expect("created payload");
    assert_eq!(created["gui_notified"], false);
    let note_id = created["note"]["id"].as_str().expect("id");
    let note_file = data.path().join("notes").join(format!("{note_id}.md"));
    assert_eq!(
        std::fs::read_to_string(&note_file).expect("read note from disk"),
        "# From CLI MCP\n\n- [ ] verify disk persistence\n"
    );

    // Read-only mode exposes only the 6 read-only tools.
    let ro_req = format!(
        "{}\n",
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
    );
    let ro_out = run_cli(
        &["--data-dir", data_str, "--no-notify", "mcp", "--read-only"],
        Some(&ro_req),
    );
    assert!(ro_out.status.success());
    let ro_resp: Value = serde_json::from_slice(&ro_out.stdout).expect("ro json");
    assert_eq!(
        ro_resp["result"]["tools"]
            .as_array()
            .expect("ro tools")
            .len(),
        6
    );
}

#[test]
fn mcp_subcommand_forwards_live_ipc_and_reports_app_not_running() {
    let data = tempfile::tempdir().expect("data");
    let data_str = data.path().to_str().expect("utf8 path");
    let key = format!(
        "floret-cli-mcp-{}",
        &uuid::Uuid::now_v7().simple().to_string()[..12]
    );

    // 1. Offline: create_note writes with gui_notified=false; open_note returns app_not_running.
    let create_req = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "create_note", "arguments": { "body": "IPC via cli mcp" } }
        })
    );
    let created_out = run_cli(
        &["--data-dir", data_str, "--instance-key", &key, "mcp"],
        Some(&create_req),
    );
    assert!(created_out.status.success());
    let created_resp: Value = serde_json::from_slice(&created_out.stdout).expect("created resp");
    let created: Value = serde_json::from_str(
        created_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("created json");
    assert_eq!(created["gui_notified"], false);
    let note_id = created["note"]["id"].as_str().expect("id").to_owned();

    let open_offline_req = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "open_note", "arguments": { "id": note_id } }
        })
    );
    let offline_out = run_cli(
        &["--data-dir", data_str, "--instance-key", &key, "mcp"],
        Some(&open_offline_req),
    );
    assert!(offline_out.status.success());
    let offline_resp: Value = serde_json::from_slice(&offline_out.stdout).expect("offline resp");
    assert_eq!(offline_resp["result"]["isError"], true);
    let offline_err: Value = serde_json::from_str(
        offline_resp["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("offline err");
    assert_eq!(offline_err["error"]["code"], "app_not_running");

    // 2. Online: live IPC messages arrive at the test primary.
    let (_guard, rx) = NativeInstanceGuard::acquire_with_key(&key).expect("acquire primary");
    let rx = rx.expect("primary receiver");

    let created_out = run_cli(
        &["--data-dir", data_str, "--instance-key", &key, "mcp"],
        Some(&create_req),
    );
    let created: Value = json_stdout(&created_out);
    let created: Value = serde_json::from_str(
        created["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("created json");
    assert_eq!(created["gui_notified"], true);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).expect("reload"),
        InstanceMessage::Reload
    );

    let mut online_reqs = String::new();
    for (id, name) in [(1, "open_tile"), (2, "open_note"), (3, "close_tile")] {
        online_reqs.push_str(
            &json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": { "id": note_id } }
            })
            .to_string(),
        );
        online_reqs.push('\n');
    }

    let online_out = run_cli(
        &["--data-dir", data_str, "--instance-key", &key, "mcp"],
        Some(&online_reqs),
    );
    assert!(online_out.status.success());
    let lines: Vec<Value> = stdout_str(&online_out)
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect();
    assert_eq!(lines.len(), 3);
    for line in &lines {
        assert!(line["result"].get("isError").is_none());
        let payload: Value =
            serde_json::from_str(line["result"]["content"][0]["text"].as_str().expect("text"))
                .expect("payload");
        assert_eq!(payload["gui_notified"], true);
    }

    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).expect("open_tile"),
        InstanceMessage::OpenTile(note_id.clone())
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).expect("focus_note"),
        InstanceMessage::FocusNote(note_id.clone())
    );
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).expect("close_tile"),
        InstanceMessage::CloseTile(note_id)
    );

    // 3. `--no-notify` wins over a key: the app hears nothing.
    let muted_out = run_cli(
        &[
            "--data-dir",
            data_str,
            "--instance-key",
            &key,
            "--no-notify",
            "mcp",
        ],
        Some(&open_offline_req),
    );
    let muted = json_stdout(&muted_out);
    assert_eq!(muted["result"]["isError"], true);
    assert!(rx.try_recv().is_err());
}

/// Starts `floret-cli mcp` with a piped stderr and `RUST_LOG` set to `filter`.
/// Settings and notes are those under `home`, never the developer's own.
fn spawn_mcp(home: &Path, filter: Option<&str>) -> Child {
    let mut command = Command::new(bin());
    command
        .args(["--home", home.to_str().expect("utf8 path")])
        .args(["--no-notify", "mcp"])
        .env_remove("RUST_LOG")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    if let Some(filter) = filter {
        command.env("RUST_LOG", filter);
    }
    command.spawn().expect("spawn floret-cli mcp")
}

/// Sends a single request, then waits for the server to end.
fn request_and_wait(mut child: Child, request: &Value) -> Output {
    writeln!(child.stdin.take().expect("stdin"), "{request}").expect("write request");
    child.wait_with_output().expect("wait")
}

#[test]
fn mcp_logs_go_to_stderr_and_never_to_stdout() {
    let home = tempfile::tempdir().expect("home");
    let ping = json!({"jsonrpc": "2.0", "id": 1, "method": "ping"});

    let verbose = request_and_wait(spawn_mcp(home.path(), Some("floret=debug")), &ping);
    assert_eq!(json_stdout(&verbose)["id"], 1, "one line of JSON-RPC");
    let log = stderr_str(&verbose);
    assert!(log.contains("ready on stdio"), "{log:?}");
    assert!(!log.contains('\u{1b}'), "no color codes: {log:?}");

    let quiet = request_and_wait(spawn_mcp(home.path(), None), &ping);
    assert_eq!(json_stdout(&quiet)["id"], 1);
    assert_eq!(stderr_str(&quiet), "", "warnings and errors only");
}

#[test]
fn mcp_answers_even_if_its_warnings_cannot_be_written() {
    let home = tempfile::tempdir().expect("home");
    let notes = home.path().join("data").join("notes");
    std::fs::create_dir_all(&notes).expect("mkdir");
    // Listing the notes warns about a file that is not one.
    std::fs::write(notes.join("stray.txt"), "").expect("write stray file");
    let create = json!({
        "jsonrpc": "2.0",
        "id": 1,
        "method": "tools/call",
        "params": { "name": "create_note", "arguments": { "body": "# Kept" } }
    });

    let read = request_and_wait(spawn_mcp(home.path(), None), &create);
    assert!(json_stdout(&read)["result"].get("isError").is_none());
    let log = stderr_str(&read);
    assert!(log.contains("stray.txt"), "warnings by default: {log:?}");

    let mut child = spawn_mcp(home.path(), None);
    drop(child.stderr.take());
    let closed = request_and_wait(child, &create);
    assert!(json_stdout(&closed)["result"].get("isError").is_none());
}

#[test]
fn mcp_reports_why_it_cannot_start() {
    let home = tempfile::tempdir().expect("home");
    let config = home.path().join("config");
    std::fs::create_dir_all(&config).expect("mkdir");
    std::fs::write(config.join("config.json"), "{ broken").expect("write config");
    let out = run_cli(
        &[
            "--home",
            home.path().to_str().expect("utf8 path"),
            "--no-notify",
            "--json",
            "mcp",
        ],
        Some(""),
    );
    assert_eq!(out.status.code(), Some(1));
    assert!(out.stdout.is_empty(), "stdout is for the protocol");
    let error: Value = serde_json::from_slice(&out.stderr).expect("json stderr");
    assert_eq!(error["error"]["code"], "io");
    let message = error["error"]["message"].as_str().expect("message");
    assert!(message.contains("config.json"), "{message}");
}

#[test]
fn mcp_follows_a_library_moved_in_its_settings() {
    let home = tempfile::tempdir().expect("home");
    let target = tempfile::tempdir().expect("target");
    // No --home / --data-dir: the settings under FLORET_HOME decide. Without
    // --no-notify this would reach the developer's own running app.
    let mut child = Command::new(bin())
        .args(["--no-notify", "mcp"])
        .env("FLORET_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn floret-cli mcp");
    let mut stdin = child.stdin.take().expect("stdin");
    let mut stdout = BufReader::new(child.stdout.take().expect("stdout"));
    let mut info = || -> Value {
        let request = json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "get_info", "arguments": {} }
        });
        writeln!(stdin, "{request}").expect("write");
        let mut line = String::new();
        stdout.read_line(&mut line).expect("read");
        let response: Value = serde_json::from_str(&line).expect("response");
        let text = response["result"]["content"][0]["text"]
            .as_str()
            .expect("text");
        serde_json::from_str(text).expect("payload")
    };

    let old_dir = home.path().join("data");
    assert_eq!(info()["data_dir"], old_dir.display().to_string());
    let new_dir = target.path().join("library");
    let config = home.path().join("config");
    std::fs::create_dir_all(&config).expect("mkdir");
    std::fs::write(
        config.join("config.json"),
        json!({ "data_dir_override": new_dir }).to_string(),
    )
    .expect("write config");
    std::fs::write(old_dir.join(".floret-moved"), new_dir.display().to_string())
        .expect("write marker");

    assert_eq!(info()["data_dir"], new_dir.display().to_string());
    drop(stdin);
    assert!(child.wait().expect("wait").success());
}

#[test]
fn info_has_the_same_shape_as_mcp_get_info() {
    let data = tempfile::tempdir().expect("data");
    let base = [
        "--data-dir",
        data.path().to_str().expect("utf8 path"),
        "--no-notify",
    ];
    let cli = json_stdout(&run_cli(&[&base[..], &["--json", "info"]].concat(), None));
    let request = format!(
        "{}\n",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "get_info", "arguments": {} }
        })
    );
    let response = json_stdout(&run_cli(&[&base[..], &["mcp"]].concat(), Some(&request)));
    let mcp: Value = serde_json::from_str(
        response["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("payload");
    let keys = |value: &Value| {
        let mut keys: Vec<String> = value.as_object().expect("object").keys().cloned().collect();
        keys.sort();
        keys
    };
    assert_eq!(keys(&cli), keys(&mcp));
    assert_eq!(cli["read_only"], false);
}

#[test]
fn category_filters_are_trimmed_like_mcp() {
    let data = tempfile::tempdir().expect("data");
    let base = [
        "--data-dir",
        data.path().to_str().expect("utf8 path"),
        "--no-notify",
        "--json",
        "note",
    ];
    let run = |args: &[&str]| json_stdout(&run_cli(&[&base[..], args].concat(), None));
    run(&["create", "--body", "filed", "--category", "Work"]);
    run(&["create", "--body", "loose"]);
    assert_eq!(run(&["list", "--category", " Work "])["total"], 1);
    assert_eq!(
        run(&["search", "filed", "--category", " Work "])["total"],
        1
    );
    let loose = run(&["list", "--category", ""]);
    assert_eq!(loose["total"], 1);
    assert_eq!(loose["notes"][0]["title"], "loose");
}

#[test]
fn bom_input_is_stripped_and_appends_respect_the_size_limit() {
    let data = tempfile::tempdir().expect("data");
    let files = tempfile::tempdir().expect("files");
    let base = [
        "--data-dir",
        data.path().to_str().expect("utf8 path"),
        "--no-notify",
        "--json",
        "note",
    ];
    let run = |args: &[&str], stdin: Option<&str>| run_cli(&[&base[..], args].concat(), stdin);

    let draft = files.path().join("draft.md");
    let draft_str = draft.to_str().expect("utf8 path");
    std::fs::write(&draft, "\u{feff}# Draft").expect("write");
    let created = json_stdout(&run(&["create", "--body-file", draft_str], None));
    assert_eq!(created["note"]["body"], "# Draft");
    let id = created["note"]["id"].as_str().expect("id");

    let again = json_stdout(&run(&["update", id, "--body-file", draft_str], None));
    assert_eq!(again["changed"], false);
    let appended = json_stdout(&run(&["append", id, "--stdin"], Some("\u{feff}more")));
    assert_eq!(appended["note"]["body"], "# Draft\nmore");

    // The documented 16 MiB limit.
    let limit = 16 * 1024 * 1024;
    std::fs::write(&draft, "x".repeat(limit)).expect("write");
    let full = run(&["update", id, "--body-file", draft_str], None);
    assert!(full.status.success(), "{}", stderr_str(&full));
    let refused = run(&["append", id, "y"], None);
    assert_eq!(refused.status.code(), Some(2));
    let error: Value = serde_json::from_slice(&refused.stderr).expect("json stderr");
    assert_eq!(error["error"]["code"], "invalid_input");
    let note_file = data.path().join("notes").join(format!("{id}.md"));
    assert_eq!(
        std::fs::metadata(note_file).expect("note").len(),
        limit as u64
    );
}

#[test]
fn a_library_moved_away_from_data_dir_is_not_retryable() {
    let data = tempfile::tempdir().expect("data");
    std::fs::write(data.path().join(".floret-moved"), "/new/library").expect("marker");
    let out = run_cli(
        &[
            "--data-dir",
            data.path().to_str().expect("utf8 path"),
            "--no-notify",
            "--json",
            "note",
            "list",
        ],
        None,
    );
    assert_eq!(out.status.code(), Some(1));
    let error: Value = serde_json::from_slice(&out.stderr).expect("json stderr");
    assert_eq!(error["error"]["retryable"], false);
    assert_eq!(error["error"]["moved_to"], "/new/library");
}

#[test]
fn earlier_texts_can_be_listed_printed_and_restored() {
    let data = tempfile::tempdir().expect("data");
    let run = |json: bool, args: &[&str]| {
        let mut all = vec![
            "--data-dir",
            data.path().to_str().expect("utf8 path"),
            "--no-notify",
        ];
        all.extend(json.then_some("--json"));
        all.push("note");
        all.extend(args);
        run_cli(&all, None)
    };
    let created = json_stdout(&run(true, &["create", "--body", "# Plan\n\nfirst"]));
    let id = created["note"]["id"].as_str().expect("id").to_owned();
    let empty = json_stdout(&run(true, &["history", &id]));
    assert_eq!(empty["versions"], json!([]));

    json_stdout(&run(true, &["update", &id, "--body", "overwritten"]));
    let history = json_stdout(&run(true, &["history", &id]));
    assert_eq!(history["versions"].as_array().map(Vec::len), Some(1));
    assert_eq!(history["versions"][0]["chars"], 13);
    let version = history["versions"][0]["saved_at"]
        .as_str()
        .expect("saved_at")
        .to_owned();
    // The plain list shows the same name for it.
    assert!(stdout_str(&run(false, &["history", &id])).contains(&version));

    // Plain output is the text itself, so it can go into a file or a diff.
    let printed = run(false, &["history", &id, &version]);
    assert_eq!(stdout_str(&printed), "# Plan\n\nfirst");
    let document = json_stdout(&run(true, &["history", &id, &version]));
    assert_eq!(document["body"], "# Plan\n\nfirst");

    let stale = run(
        true,
        &[
            "restore",
            &id,
            &version,
            "--if-unmodified-since",
            "2000-01-01T00:00:00Z",
        ],
    );
    assert_eq!(stale.status.code(), Some(4));
    let restored = json_stdout(&run(true, &["restore", &id, &version]));
    assert_eq!(restored["changed"], true);
    assert_eq!(restored["note"]["body"], "# Plan\n\nfirst");
    let history = json_stdout(&run(true, &["history", &id]));
    assert_eq!(history["versions"][0]["excerpt"], "overwritten");

    let missing = run(true, &["restore", &id, "2000-01-01T00:00:00Z"]);
    assert_eq!(missing.status.code(), Some(3));
}
