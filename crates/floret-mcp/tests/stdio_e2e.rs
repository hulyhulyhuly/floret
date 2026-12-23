//! End-to-end subprocess tests for the `floret-mcp` binary over real stdin/stdout pipes.

use std::io::{BufRead, BufReader, Write};
use std::process::{Command, Stdio};
use std::time::Duration;

use floret_platform::single_instance::{InstanceMessage, NativeInstanceGuard};
use serde_json::{Value, json};

const BIN: &str = env!("CARGO_BIN_EXE_floret-mcp");

#[test]
fn binary_keeps_stdout_pure_jsonrpc_even_with_debug_logs() {
    let home = tempfile::tempdir().expect("home");
    let mut child = Command::new(BIN)
        .args(["--home", home.path().to_str().expect("utf8 path")])
        .env("RUST_LOG", "floret_mcp=debug")
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn floret-mcp");

    let mut stdin = child.stdin.take().expect("stdin");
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
            "method": "tools/call",
            "params": { "name": "create_note", "arguments": { "body": "# Hello\n\nFrom e2e" } }
        }),
        json!({
            "jsonrpc": "2.0",
            "id": 3,
            "method": "tools/call",
            "params": { "name": "get_info", "arguments": {} }
        }),
    ];
    for req in &requests {
        writeln!(stdin, "{req}").expect("write request");
    }
    drop(stdin);

    let output = child.wait_with_output().expect("wait");
    assert!(
        output.status.success(),
        "expected exit 0, got {:?}; stderr: {}",
        output.status,
        String::from_utf8_lossy(&output.stderr)
    );

    let stdout = String::from_utf8(output.stdout).expect("utf8 stdout");
    let lines: Vec<Value> = stdout
        .lines()
        .map(|line| {
            serde_json::from_str(line).unwrap_or_else(|error| {
                panic!("non-JSON-RPC line leaked onto stdout: {line:?} ({error})")
            })
        })
        .collect();
    // 3 requests + 1 notification -> exactly 3 JSON-RPC response lines.
    assert_eq!(lines.len(), 3);
    assert_eq!(lines[0]["result"]["protocolVersion"], "2025-06-18");

    let info_text = lines[2]["result"]["content"][0]["text"]
        .as_str()
        .expect("info text");
    let info: Value = serde_json::from_str(info_text).expect("info json");
    assert_eq!(info["note_count"], 1);
    assert_eq!(info["read_only"], false);

    // Debug logs must have gone to stderr, not stdout.
    let stderr = String::from_utf8(output.stderr).expect("utf8 stderr");
    assert!(
        stderr.contains("floret-mcp ready on stdio"),
        "expected diagnostics on stderr, got: {stderr:?}"
    );
}

#[test]
fn binary_supports_read_only_data_dir_and_usage_errors() {
    let data = tempfile::tempdir().expect("data");
    let mut child = Command::new(BIN)
        .args([
            "--data-dir",
            data.path().to_str().expect("utf8 path"),
            "--read-only",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn floret-mcp --read-only");

    let mut stdin = child.stdin.take().expect("stdin");
    writeln!(
        stdin,
        "{}",
        json!({"jsonrpc": "2.0", "id": 1, "method": "tools/list"})
    )
    .expect("write");
    drop(stdin);

    let output = child.wait_with_output().expect("wait");
    assert!(output.status.success());
    let stdout = String::from_utf8(output.stdout).expect("utf8");
    let resp: Value = serde_json::from_str(stdout.trim()).expect("json");
    let tools = resp["result"]["tools"].as_array().expect("tools");
    assert_eq!(tools.len(), 5);

    // Invalid flag exits with code 2 and leaves stdout empty.
    let bad = Command::new(BIN)
        .arg("--bogus-flag")
        .output()
        .expect("run invalid flag");
    assert_eq!(bad.status.code(), Some(2));
    assert!(bad.stdout.is_empty());
    assert!(!bad.stderr.is_empty());

    // --version exits 0.
    let ver = Command::new(BIN)
        .arg("--version")
        .output()
        .expect("run --version");
    assert!(ver.status.success());
    assert!(String::from_utf8_lossy(&ver.stdout).contains("floret-mcp"));
}

#[test]
fn binary_delivers_live_ipc_notifications_and_respects_no_notify() {
    let data = tempfile::tempdir().expect("data");
    let data_str = data.path().to_str().expect("utf8 path");
    let key = format!(
        "floret-mcp-e2e-{}",
        &uuid::Uuid::now_v7().simple().to_string()[..12]
    );

    let (_guard, rx) = NativeInstanceGuard::acquire_with_key(&key).expect("acquire primary");
    let rx = rx.expect("primary receiver");

    // 1. Live IPC delivery for create_note, open_tile, open_note, close_tile.
    let mut child = Command::new(BIN)
        .args(["--data-dir", data_str, "--instance-key", &key])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn floret-mcp");

    let mut stdin = child.stdin.take().expect("stdin");
    writeln!(
        stdin,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "create_note", "arguments": { "body": "# IPC Test" } }
        })
    )
    .expect("write create");
    drop(stdin);

    let out1 = child.wait_with_output().expect("wait");
    assert!(out1.status.success());
    let resp1: Value = serde_json::from_slice(&out1.stdout).expect("resp1 json");
    let created: Value = serde_json::from_str(
        resp1["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("created payload");
    let note_id = created["note"]["id"].as_str().expect("id").to_owned();
    assert_eq!(created["gui_notified"], true);
    assert_eq!(
        rx.recv_timeout(Duration::from_secs(2)).expect("reload"),
        InstanceMessage::Reload
    );

    let mut child2 = Command::new(BIN)
        .args(["--data-dir", data_str, "--instance-key", &key])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn floret-mcp 2");

    let mut stdin2 = child2.stdin.take().expect("stdin");
    for (id, name) in [(1, "open_tile"), (2, "open_note"), (3, "close_tile")] {
        writeln!(
            stdin2,
            "{}",
            json!({
                "jsonrpc": "2.0",
                "id": id,
                "method": "tools/call",
                "params": { "name": name, "arguments": { "id": note_id } }
            })
        )
        .expect("write tool");
    }
    drop(stdin2);

    let out2 = child2.wait_with_output().expect("wait");
    assert!(out2.status.success());
    let stdout2 = String::from_utf8(out2.stdout).expect("utf8");
    let lines2: Vec<Value> = stdout2
        .lines()
        .map(|line| serde_json::from_str(line).expect("json line"))
        .collect();
    assert_eq!(lines2.len(), 3);
    for line in &lines2 {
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
        InstanceMessage::CloseTile(note_id.clone())
    );

    // 2. `--no-notify` suppresses IPC even when `--instance-key` is supplied,
    //    and `open_note` returns `app_not_running`.
    let mut child3 = Command::new(BIN)
        .args([
            "--data-dir",
            data_str,
            "--instance-key",
            &key,
            "--no-notify",
        ])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .expect("spawn floret-mcp --no-notify");

    let mut stdin3 = child3.stdin.take().expect("stdin");
    writeln!(
        stdin3,
        "{}",
        json!({
            "jsonrpc": "2.0",
            "id": 1,
            "method": "tools/call",
            "params": { "name": "open_note", "arguments": { "id": note_id } }
        })
    )
    .expect("write open_note");
    drop(stdin3);

    let out3 = child3.wait_with_output().expect("wait");
    assert!(out3.status.success());
    let resp3: Value = serde_json::from_slice(&out3.stdout).expect("resp3");
    assert_eq!(resp3["result"]["isError"], true);
    let err3: Value = serde_json::from_str(
        resp3["result"]["content"][0]["text"]
            .as_str()
            .expect("text"),
    )
    .expect("err payload");
    assert_eq!(err3["error"]["code"], "app_not_running");
    assert!(
        rx.try_recv().is_err(),
        "no IPC message should be sent under --no-notify"
    );
}

#[test]
fn binary_follows_a_library_moved_in_its_settings() {
    let home = tempfile::tempdir().expect("home");
    let target = tempfile::tempdir().expect("target");
    // No --home / --data-dir: the settings under FLORET_HOME decide. Without
    // --no-notify this would reach the developer's own running app.
    let mut child = Command::new(BIN)
        .arg("--no-notify")
        .env("FLORET_HOME", home.path())
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()
        .expect("spawn floret-mcp");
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

    let before = info();
    let old_dir = std::path::PathBuf::from(before["data_dir"].as_str().expect("data_dir"));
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
