//! End-to-end tests of `floret-cli setup`, for a copy of the binary in a
//! temporary folder, a user with a temporary home folder and, on Windows, a
//! scratch registry key. The only AI tools on the `PATH` are fake ones.

use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use serde_json::{Value, json};

struct Setup {
    root: tempfile::TempDir,
    /// Relative to `HKCU`; stands in for the user's `Environment`.
    registry_key: String,
}

impl Drop for Setup {
    fn drop(&mut self) {
        if cfg!(windows) {
            // Fails if the test never created it.
            let _ = self.reg(&["delete", &self.registry_path(), "/f"]);
        }
    }
}

impl Setup {
    fn new() -> Self {
        let setup = Self {
            root: tempfile::tempdir().expect("temp dir"),
            registry_key: format!(r"Software\floret-test-{}", uuid::Uuid::now_v7().simple()),
        };
        for folder in ["home", "tools", "Floret App"] {
            std::fs::create_dir(setup.at(folder)).expect("folder");
        }
        setup.install("Floret App");
        setup
    }

    fn at(&self, path: &str) -> PathBuf {
        // The CLI resolves links, and the temp dir of macOS is one.
        let root = self.root.path();
        let root = if cfg!(unix) {
            root.canonicalize().expect("temp dir")
        } else {
            root.to_owned()
        };
        root.join(path)
    }

    /// Puts a copy of the binary into `folder`, where it is alone.
    fn install(&self, folder: &str) -> PathBuf {
        let program = self.program(folder);
        std::fs::create_dir_all(self.at(folder)).expect("folder");
        let built = env!("CARGO_BIN_EXE_floret-cli");
        // A link is enough, unless the temp dir is on another drive.
        if std::fs::hard_link(built, &program).is_err() {
            std::fs::copy(built, &program).expect("copy floret-cli");
        }
        program
    }

    fn program(&self, folder: &str) -> PathBuf {
        self.at(folder)
            .join(format!("floret-cli{}", std::env::consts::EXE_SUFFIX))
    }

    fn write_script(&self, path: &Path, text: &str) {
        let text = text.replace('\r', "");
        if cfg!(windows) {
            let text = format!("@echo off\n{text}").replace('\n', "\r\n");
            std::fs::write(path.with_extension("cmd"), text).expect("write");
            return;
        }
        // Written by another process: see `environment::testing` in
        // floret-platform.
        let mut writer = Command::new("/bin/sh")
            .args(["-c", r#"cat > "$1" && chmod 755 "$1""#, "sh"])
            .arg(path)
            .stdin(Stdio::piped())
            .spawn()
            .expect("sh");
        std::io::Write::write_all(
            &mut writer.stdin.take().expect("stdin"),
            format!("#!/bin/sh\n{text}").as_bytes(),
        )
        .expect("write");
        assert!(writer.wait().expect("wait").success());
    }

    fn add_tool(&self, name: &str) {
        let text = match (name, cfg!(windows)) {
            ("claude", false) => {
                include_str!("../../floret-platform/tests/fake_clients/claude.sh")
            }
            ("claude", true) => {
                include_str!("../../floret-platform/tests/fake_clients/claude.cmd")
            }
            ("codex", false) => include_str!("../../floret-platform/tests/fake_clients/codex.sh"),
            ("codex", true) => include_str!("../../floret-platform/tests/fake_clients/codex.cmd"),
            ("gemini", false) => {
                include_str!("../../floret-platform/tests/fake_clients/gemini.sh")
            }
            ("gemini", true) => {
                include_str!("../../floret-platform/tests/fake_clients/gemini.cmd")
            }
            _ => panic!("no fake {name}"),
        };
        self.write_script(&self.at("tools").join(name), text);
    }

    fn command(&self, args: &[&str]) -> Command {
        self.command_in("Floret App", args)
    }

    fn command_in(&self, folder: &str, args: &[&str]) -> Command {
        let mut command = Command::new(self.program(folder));
        command
            .arg("setup")
            .args(args)
            .stdin(Stdio::null())
            .env("HOME", self.at("home"))
            // Where a library would be created, on every system.
            .env("FLORET_HOME", self.at("library"))
            .env("PATH", self.at("tools"))
            .env_remove("SHELL");
        if args[0] == "path" {
            command.args(["--environment-key", &self.registry_key]);
        }
        command
    }

    fn run(&self, args: &[&str]) -> Output {
        let output = self.command(args).output().expect("run floret-cli");
        assert!(!self.at("library").exists(), "setup created a library");
        output
    }

    fn json(&self, args: &[&str]) -> Value {
        success_json(&self.run(&[args, &["--json"]].concat()))
    }

    fn registry_path(&self) -> String {
        format!(r"HKCU\{}", self.registry_key)
    }

    fn reg(&self, args: &[&str]) -> Output {
        Command::new("reg.exe")
            .args(args)
            .output()
            .expect("run reg.exe")
    }

    /// The user's `Path` with its type, as `reg.exe` prints it.
    #[cfg(windows)]
    fn registry_value(&self) -> String {
        let output = self.reg(&["query", &self.registry_path(), "/v", "Path"]);
        String::from_utf8_lossy(&output.stdout).into_owned()
    }
}

fn success_json(output: &Output) -> Value {
    assert!(
        output.status.success(),
        "exit code {:?}: {}",
        output.status.code(),
        String::from_utf8_lossy(&output.stderr)
    );
    serde_json::from_slice(&output.stdout).expect("JSON on stdout")
}

fn failure_json(output: &Output, exit_code: i32) -> Value {
    assert_eq!(output.status.code(), Some(exit_code));
    assert!(output.stdout.is_empty());
    let error: Value = serde_json::from_slice(&output.stderr).expect("JSON on stderr");
    error["error"].clone()
}

fn text(path: &Path) -> &str {
    path.to_str().expect("Unicode path")
}

// ----- path ------------------------------------------------------------

#[cfg(windows)]
#[test]
fn the_folder_goes_on_the_users_path_and_off_again() {
    let setup = Setup::new();
    let before = r"%USERPROFILE%\bin;;C:\Other Tools\";
    let created = setup.reg(&[
        "add",
        &setup.registry_path(),
        "/v",
        "Path",
        "/t",
        "REG_EXPAND_SZ",
        "/d",
        // The last backslash would escape the closing quote.
        &format!(r"{before}."),
        "/f",
    ]);
    assert!(created.status.success());
    let before = format!("{before}.");

    let program = setup.program("Floret App");
    let folder = setup.at("Floret App");
    let nothing = json!({
        "program": text(&program),
        "status": "not_reachable",
        "found": null,
        "entry": null,
        "advice": null,
    });
    assert_eq!(setup.json(&["path", "status"]), nothing);

    let added = setup.json(&["path", "add"]);
    let reachable = json!({
        "program": text(&program),
        "status": "reachable",
        "found": text(&program),
        "entry": text(&folder),
        "advice": null,
        "changed": true,
    });
    assert_eq!(added, reachable);
    let value = setup.registry_value();
    assert!(value.contains("REG_EXPAND_SZ"), "{value}");
    assert!(
        value.contains(&format!("{before};{}", folder.display())),
        "{value}"
    );
    assert_eq!(setup.json(&["path", "add"])["changed"], false);

    let removed = setup.run(&["path", "remove"]);
    assert!(removed.status.success());
    let printed = String::from_utf8_lossy(&removed.stdout);
    assert!(printed.starts_with("Removed"), "{printed}");
    assert!(setup.registry_value().trim_end().ends_with(&before));
    assert_eq!(setup.json(&["path", "remove"])["changed"], false);
}

#[cfg(windows)]
#[test]
fn another_copy_that_comes_first_is_named() {
    let setup = Setup::new();
    let other = setup.install("other");
    let added = setup
        .command_in("other", &["path", "add"])
        .output()
        .expect("run");
    assert!(added.status.success());
    let status = setup.json(&["path", "add"]);
    assert_eq!(status["status"], "shadowed");
    assert_eq!(status["found"], text(&other));
}

#[cfg(unix)]
#[test]
fn a_link_is_made_where_the_login_shell_looks() {
    let setup = Setup::new();
    let program = setup.program("Floret App");
    let link = setup.at("home/.local/bin/floret-cli");
    // The PATH of the process has no folder for the link, that of the shell has.
    let shell = setup.at("shell");
    setup.write_script(
        &shell,
        "echo Welcome\nPATH=$HOME/.local/bin:/usr/bin:/bin\nexport PATH\neval \"$2\"\n",
    );
    let run = |args: &[&str]| {
        let mut command = setup.command(args);
        command.arg("--json").env("SHELL", &shell);
        success_json(&command.output().expect("run"))
    };

    let added = run(&["path", "add"]);
    assert_eq!(
        added,
        json!({
            "program": text(&program),
            "status": "reachable",
            "found": text(&program),
            "entry": text(&link),
            "advice": null,
            "changed": true,
        })
    );
    assert_eq!(std::fs::read_link(&link).expect("link"), program);

    // Started through the link, it still knows where it lives.
    let status = Command::new(&link)
        .args(["setup", "path", "status", "--json"])
        .env("HOME", setup.at("home"))
        .env("SHELL", &shell)
        .output()
        .expect("run");
    assert_eq!(success_json(&status)["program"], text(&program));

    assert_eq!(run(&["path", "remove"])["changed"], true);
    assert!(link.symlink_metadata().is_err());
    assert_eq!(run(&["path", "remove"])["changed"], false);
}

#[cfg(unix)]
#[test]
fn the_user_is_told_which_line_to_add() {
    let setup = Setup::new();
    let printed = setup.run(&["path", "add"]);
    assert!(printed.status.success());
    let printed = String::from_utf8_lossy(&printed.stdout);
    assert!(
        printed.contains(r#"export PATH="$HOME/.local/bin:$PATH""#),
        "{printed}"
    );
    let status = setup.json(&["path", "status"]);
    assert_eq!(status["status"], "folder_not_on_path");
    assert_eq!(status["advice"]["file"], "~/.profile");
}

#[cfg(unix)]
#[test]
fn a_foreign_file_is_a_conflict() {
    let setup = Setup::new();
    let folder = setup.at("home/.local/bin");
    std::fs::create_dir_all(&folder).expect("folder");
    std::fs::write(folder.join("floret-cli"), "mine").expect("write");
    let error = failure_json(&setup.run(&["path", "add", "--json"]), 4);
    assert_eq!(error["code"], "conflict");
    let kept = std::fs::read_to_string(folder.join("floret-cli")).expect("read");
    assert_eq!(kept, "mine");
}

// ----- mcp -------------------------------------------------------------

#[test]
fn without_any_client_adding_succeeds_and_says_so() {
    let setup = Setup::new();
    // First what changes nothing: should this ever find the tools of whoever runs
    // the tests, it fails before it touches them.
    for action in ["status", "add", "remove"] {
        let output = setup.run(&["mcp", action]);
        assert!(output.status.success(), "{action}");
        let printed = String::from_utf8_lossy(&output.stdout);
        assert!(printed.contains("Claude Code, Codex CLI, Gemini CLI"));
    }
    let added = setup.json(&["mcp", "add"]);
    for client in added["clients"].as_array().expect("clients") {
        assert_eq!(client["status"], "not_installed");
        assert_eq!(client["changed"], false);
    }

    // Asked for by name, its absence is a failure.
    let missing = setup.run(&["mcp", "add", "--client", "codex", "--json"]);
    let error = failure_json(&missing, 3);
    assert_eq!(error["code"], "not_found");
    assert_eq!(error["clients"][0]["client"], "codex");
}

#[test]
fn clients_are_registered_and_removed() {
    let setup = Setup::new();
    for name in ["claude", "codex", "gemini"] {
        setup.add_tool(name);
    }
    let statuses = |args: &[&str]| -> Vec<(String, String, bool)> {
        setup.json(args)["clients"]
            .as_array()
            .expect("clients")
            .iter()
            .map(|client| {
                (
                    client["client"].as_str().expect("id").to_owned(),
                    client["status"].as_str().expect("status").to_owned(),
                    client["changed"].as_bool().unwrap_or_default(),
                )
            })
            .collect()
    };
    let all = |status: &str, changed| {
        ["claude-code", "codex", "gemini"]
            .map(|id| (id.to_owned(), status.to_owned(), changed))
            .to_vec()
    };

    // One by name, then the rest.
    let one = statuses(&["mcp", "add", "--client", "claude-code"]);
    assert_eq!(one, all("registered", true)[..1]);
    let added = statuses(&["mcp", "add"]);
    assert_eq!(added[0], ("claude-code".into(), "registered".into(), false));
    assert_eq!(added[1..], all("registered", true)[1..]);
    assert_eq!(statuses(&["mcp", "status"]), all("registered", false));
    for (log, call) in [
        ("claude-calls.log", "claude mcp add --scope user floret -- "),
        ("codex-calls.log", "codex mcp add floret -- "),
        ("gemini-calls.log", "gemini mcp add --scope user floret "),
    ] {
        let calls = std::fs::read_to_string(setup.at("tools").join(log)).expect(log);
        assert!(calls.contains(call), "{calls}");
    }

    // A second copy takes over, and the first one then has nothing to remove.
    let second = setup.install("second copy");
    let status = setup
        .command_in("second copy", &["mcp", "status", "--json"])
        .output()
        .expect("run");
    let status = success_json(&status);
    assert_eq!(status["program"], text(&second));
    assert_eq!(status["clients"][1]["status"], "registered_elsewhere");
    assert_eq!(
        status["clients"][1]["command"],
        format!("{} mcp", setup.program("Floret App").display())
    );
    let taken = setup
        .command_in("second copy", &["mcp", "add"])
        .output()
        .expect("run");
    assert!(taken.status.success());
    let kept = statuses(&["mcp", "remove"]);
    assert_eq!(kept, all("registered_elsewhere", false));

    let taken_back = statuses(&["mcp", "add"]);
    assert_eq!(taken_back, all("registered", true));
    assert_eq!(statuses(&["mcp", "remove"]), all("not_registered", true));
    assert_eq!(statuses(&["mcp", "remove"]), all("not_registered", false));
}

#[test]
fn one_failing_client_does_not_stop_the_others() {
    let setup = Setup::new();
    setup.add_tool("claude");
    let broken = if cfg!(windows) {
        ">&2 echo config.toml is broken\nexit /b 1\n"
    } else {
        "echo 'config.toml is broken' >&2\nexit 1\n"
    };
    setup.write_script(&setup.at("tools").join("codex"), broken);

    let error = failure_json(&setup.run(&["mcp", "add", "--json"]), 1);
    let message = error["message"].as_str().expect("message");
    assert!(message.contains("Codex CLI") && message.contains("config.toml is broken"));
    assert_eq!(error["clients"][0]["status"], "registered");
    assert_eq!(error["clients"][0]["changed"], true);
    assert_eq!(error["clients"][1]["status"], "error");
    assert_eq!(error["clients"][2]["status"], "not_installed");
}

#[test]
fn an_entry_with_other_options_is_a_conflict() {
    let setup = Setup::new();
    setup.add_tool("claude");
    let entry = "  Scope: User config\n  Command: /elsewhere/floret-cli\n  Args: mcp --read-only\n";
    let state = setup.at("tools").join("claude.txt");
    std::fs::write(&state, entry).expect("write");
    let error = failure_json(&setup.run(&["mcp", "add", "--json"]), 4);
    assert_eq!(error["code"], "conflict");
    assert_eq!(std::fs::read_to_string(&state).expect("read"), entry);
}

#[test]
fn the_configuration_for_other_clients_is_printed_as_json() {
    let setup = Setup::new();
    let expected = json!({
        "mcpServers": {
            "floret": { "command": text(&setup.program("Floret App")), "args": ["mcp"] }
        }
    });
    assert_eq!(setup.json(&["mcp", "config"]), expected);
    assert_eq!(success_json(&setup.run(&["mcp", "config"])), expected);
}
