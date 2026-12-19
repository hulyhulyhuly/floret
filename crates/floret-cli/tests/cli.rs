//! End-to-end integration tests for the `floret-cli` binary: CLI parsing,
//! JSON and plain-text output, exit codes, prefix lookup, optimistic
//! concurrency, tasks, categories, tiles, and live IPC delivery to a test
//! primary instance.

use std::io::Write as _;
use std::process::{Command, Output, Stdio};
use std::time::Duration;

use floret_platform::single_instance::{InstanceMessage, NativeInstanceGuard};
use serde_json::Value;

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
fn clap_usage_error_respects_json_flag() {
    let out = run_cli(&["--json", "note", "--no-such-flag"], None);
    assert_eq!(out.status.code(), Some(2));
    let err: Value = serde_json::from_slice(&out.stderr).expect("json stderr");
    assert_eq!(err["error"]["code"], "usage");
}
