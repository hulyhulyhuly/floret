//! Registers `floret-cli mcp` with the AI tools on this computer.
//!
//! Only through the command line of each tool: their files belong to them, and
//! their formats change. The entry is called `floret` and belongs to the user,
//! so it works in every project.
//!
//! Every call blocks while it runs these tools, for seconds if they are slow.
//! Call them on a background thread.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::OnceLock;
use std::time::Duration;

use serde_json::{Value, json};

use crate::environment::{
    Finished, UserEnvironment, find_program, path_folders, run, same_file, validate_program,
};
use crate::{PlatformError, Result};

/// The name of the entry in every tool.
const SERVER: &str = "floret";

/// What `floret-cli` is started with.
const SERVER_ARG: &str = "mcp";

const TIMEOUT: Duration = Duration::from_secs(20);

/// An AI tool whose command line can register MCP servers.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum AiClient {
    ClaudeCode,
    Codex,
    Gemini,
}

impl AiClient {
    pub const ALL: [Self; 3] = [Self::ClaudeCode, Self::Codex, Self::Gemini];

    /// Stable name for command lines and JSON.
    pub const fn id(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude-code",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Self::ClaudeCode => "Claude Code",
            Self::Codex => "Codex CLI",
            Self::Gemini => "Gemini CLI",
        }
    }

    const fn command(self) -> &'static str {
        match self {
            Self::ClaudeCode => "claude",
            Self::Codex => "codex",
            Self::Gemini => "gemini",
        }
    }

    /// Codex has only entries of the user, the others also some of projects.
    const fn query_args(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeCode => &["mcp", "get", SERVER],
            Self::Codex => &["mcp", "get", SERVER, "--json"],
            // It has no `get`.
            Self::Gemini => &["mcp", "list"],
        }
    }

    const fn add_args(self) -> &'static [&'static str] {
        match self {
            Self::ClaudeCode => &["mcp", "add", "--scope", "user", SERVER, "--"],
            Self::Codex => &["mcp", "add", SERVER, "--"],
            Self::Gemini => &["mcp", "add", "--scope", "user", SERVER],
        }
    }

    const fn remove_args(self) -> &'static [&'static str] {
        match self {
            Self::Codex => &["mcp", "remove", SERVER],
            Self::ClaudeCode | Self::Gemini => &["mcp", "remove", "--scope", "user", SERVER],
        }
    }

    /// Whether `mcp add` replaces an entry of the same name instead of failing.
    const fn add_replaces(self) -> bool {
        !matches!(self, Self::ClaudeCode)
    }

    /// Reads the answer to [`Self::query_args`]: the entry, if there is one, or
    /// `Err` if the answer makes no sense.
    fn parse(self, answer: &Finished) -> Result<Option<Entry>, ()> {
        let succeeded = answer.status.is_some_and(|status| status.success());
        match self {
            Self::ClaudeCode | Self::Codex if !succeeded => {
                let is_missing = answer.stderr.contains("No MCP server")
                    || answer.stdout.contains("No MCP server");
                if is_missing { Ok(None) } else { Err(()) }
            }
            Self::ClaudeCode => parse_claude(&answer.stdout),
            Self::Codex => parse_codex(&answer.stdout).map(Some).ok_or(()),
            Self::Gemini if !succeeded => Err(()),
            // Which of the two it prints to has changed before.
            Self::Gemini => parse_gemini(&format!("{}\n{}", answer.stdout, answer.stderr)),
        }
    }
}

/// How a client is set up.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClientStatus {
    /// Its program is not on the user's `PATH`.
    NotInstalled,
    NotRegistered,
    /// It starts this `floret-cli`.
    Registered,
    /// Its `floret` entry runs something else: another copy of `floret-cli`, or
    /// what the user set up under that name.
    RegisteredElsewhere {
        command: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClientChange {
    /// `false` if there was nothing to do.
    pub changed: bool,
    pub status: ClientStatus,
}

/// Registers one `floret-cli` with AI tools.
///
/// Looks up the user's `PATH` once, when it is first needed; make a new value to
/// notice a tool that was installed since.
#[derive(Debug)]
pub struct AiClients {
    program: PathBuf,
    environment: UserEnvironment,
    path: OnceLock<OsString>,
    timeout: Duration,
}

impl AiClients {
    /// `program` is the absolute path of `floret-cli`, normally
    /// [`bundled_cli`](crate::environment::bundled_cli).
    pub fn new(program: PathBuf, environment: UserEnvironment) -> Self {
        Self {
            program,
            environment,
            path: OnceLock::new(),
            timeout: TIMEOUT,
        }
    }

    pub fn status(&self, client: AiClient) -> Result<ClientStatus> {
        match self.find(client) {
            Some(tool) => Ok(self.status_of(self.query(client, &tool)?.as_ref())),
            None => Ok(ClientStatus::NotInstalled),
        }
    }

    /// Idempotent; replaces an entry for another copy of `floret-cli`.
    ///
    /// Fails if the user has set up something else under the name, also another
    /// `floret-cli` with options of their choice: those would be lost.
    pub fn add(&self, client: AiClient) -> Result<ClientChange> {
        validate_program(&self.program)?;
        let program = self
            .program
            .to_str()
            .ok_or_else(|| PlatformError::InvalidArgument {
                what: "program path",
                value: self.program.display().to_string(),
                reason: "must be valid Unicode",
            })?;
        let Some(tool) = self.find(client) else {
            return Ok(unchanged(ClientStatus::NotInstalled));
        };
        let entry = self.query(client, &tool)?;
        let status = self.status_of(entry.as_ref());
        if status == ClientStatus::Registered {
            return Ok(unchanged(status));
        }
        if let Some(entry) = &entry {
            if !entry.is_plain_floret() {
                return Err(PlatformError::ForeignRegistration {
                    client: client.display_name(),
                    command: entry.command_line(),
                    removal: command_line(client, client.remove_args()),
                });
            }
            if !client.add_replaces() {
                self.change(client, &tool, client.remove_args())?;
            }
        }
        let args = [client.add_args(), &[program, SERVER_ARG]].concat();
        self.change(client, &tool, &args)?;
        Ok(ClientChange {
            changed: true,
            status: ClientStatus::Registered,
        })
    }

    /// Idempotent; removes only an entry that starts this `floret-cli`.
    pub fn remove(&self, client: AiClient) -> Result<ClientChange> {
        let Some(tool) = self.find(client) else {
            return Ok(unchanged(ClientStatus::NotInstalled));
        };
        let status = self.status_of(self.query(client, &tool)?.as_ref());
        if status != ClientStatus::Registered {
            return Ok(unchanged(status));
        }
        self.change(client, &tool, client.remove_args())?;
        Ok(ClientChange {
            changed: true,
            status: ClientStatus::NotRegistered,
        })
    }

    fn path(&self) -> &OsString {
        self.path.get_or_init(|| self.environment.program_path())
    }

    fn find(&self, client: AiClient) -> Option<PathBuf> {
        find_program(client.command(), &path_folders(self.path()))
    }

    fn query(&self, client: AiClient, tool: &Path) -> Result<Option<Entry>> {
        let answer = self.run(client, tool, client.query_args())?;
        client
            .parse(&answer)
            .map_err(|()| failure(client, client.query_args(), &answer))
    }

    fn change(&self, client: AiClient, tool: &Path, args: &[&str]) -> Result<()> {
        let answer = self.run(client, tool, args)?;
        if answer.status.is_some_and(|status| status.success()) {
            tracing::debug!(client = client.id(), ?args, "MCP registration changed");
            Ok(())
        } else {
            Err(failure(client, args, &answer))
        }
    }

    fn run(&self, client: AiClient, tool: &Path, args: &[&str]) -> Result<Finished> {
        let mut command = Command::new(tool);
        command
            .args(args)
            // Many are scripts that look for `node` there.
            .env("PATH", self.path())
            .env("NO_COLOR", "1")
            .env_remove("FORCE_COLOR");
        // The tools also read settings of the project they are started in. The
        // folder of Floret has none, and is not one where they would start the
        // server just to list it.
        if let Some(folder) = self.program.parent().filter(|folder| folder.is_dir()) {
            command.current_dir(folder);
        }
        let answer = run(&mut command, self.timeout)?;
        if answer.status.is_none() {
            return Err(PlatformError::CommandTimedOut {
                command: command_line(client, args),
                seconds: self.timeout.as_secs(),
            });
        }
        Ok(answer)
    }

    fn status_of(&self, entry: Option<&Entry>) -> ClientStatus {
        match entry {
            None => ClientStatus::NotRegistered,
            Some(entry) if self.is_started_by(entry) => ClientStatus::Registered,
            Some(entry) => ClientStatus::RegisteredElsewhere {
                command: entry.command_line(),
            },
        }
    }

    fn is_started_by(&self, entry: &Entry) -> bool {
        let command = Path::new(&entry.command);
        let program = if command.is_absolute() {
            Some(command.to_owned())
        } else {
            find_program(&entry.command, &path_folders(self.path()))
        };
        entry.args.split_whitespace().any(|arg| arg == SERVER_ARG)
            && program.is_some_and(|program| same_file(&program, &self.program))
    }
}

fn unchanged(status: ClientStatus) -> ClientChange {
    ClientChange {
        changed: false,
        status,
    }
}

fn command_line(client: AiClient, args: &[&str]) -> String {
    format!("{} {}", client.command(), args.join(" "))
}

fn failure(client: AiClient, args: &[&str], answer: &Finished) -> PlatformError {
    let printed = [&answer.stderr, &answer.stdout]
        .map(|text| text.trim())
        .into_iter()
        .filter(|text| !text.is_empty())
        .collect::<Vec<_>>()
        .join("\n");
    let output = match answer.status {
        Some(status) if printed.is_empty() => status.to_string(),
        _ => printed,
    };
    PlatformError::CommandFailed {
        command: command_line(client, args),
        output,
    }
}

/// The configuration most other MCP clients take, as in Claude Desktop's
/// `claude_desktop_config.json`.
pub fn config_snippet(program: &Path) -> String {
    let snippet = json!({
        "mcpServers": {
            SERVER: { "command": program.to_string_lossy(), "args": [SERVER_ARG] }
        }
    });
    format!("{snippet:#}")
}

// ---------------------------------------------------------------------------
// What the tools print
// ---------------------------------------------------------------------------

/// The `floret` entry of a client.
#[derive(Debug, Clone, PartialEq, Eq)]
struct Entry {
    /// The program, or the address of a remote server.
    command: String,
    /// Joined by spaces, as most tools print them.
    args: String,
    /// It sets environment variables.
    has_env: bool,
}

impl Entry {
    fn command_line(&self) -> String {
        format!("{} {}", self.command, self.args).trim().to_owned()
    }

    /// Whether this is what Floret registers, for any copy of it, so that nothing
    /// of the user's is lost with it.
    fn is_plain_floret(&self) -> bool {
        let name = self.command.rsplit(['/', '\\']).next().unwrap_or_default();
        let name = name.to_lowercase();
        let expected_args = match name.strip_suffix(".exe").unwrap_or(&name) {
            "floret-cli" => SERVER_ARG,
            // The server was a program of its own before 1.0.
            "floret-mcp" => "",
            _ => return false,
        };
        self.args == expected_args && !self.has_env
    }
}

/// `claude mcp get`: indented `Name: value` lines.
fn parse_claude(text: &str) -> Result<Option<Entry>, ()> {
    let value = |name: &str| {
        text.lines()
            .find_map(|line| line.trim().strip_prefix(name)?.strip_prefix(':'))
            .map(str::trim)
    };
    // An entry of the folder hides the user's, which is the one that matters.
    if value("Scope").is_some_and(|scope| !scope.starts_with("User")) {
        return Ok(None);
    }
    let command = value("Command").or_else(|| value("URL")).ok_or(())?;
    Ok(Some(Entry {
        command: command.to_owned(),
        args: value("Args").unwrap_or_default().to_owned(),
        has_env: value("Environment").is_some(),
    }))
}

/// `codex mcp get --json`.
fn parse_codex(text: &str) -> Option<Entry> {
    let answer: Value = serde_json::from_str(text).ok()?;
    let transport = answer.get("transport")?;
    let command = transport.get("command").or_else(|| transport.get("url"))?;
    let args: Vec<&str> = match transport.get("args").and_then(Value::as_array) {
        Some(args) => args.iter().filter_map(Value::as_str).collect(),
        None => Vec::new(),
    };
    Some(Entry {
        command: command.as_str()?.to_owned(),
        args: args.join(" "),
        has_env: transport
            .get("env")
            .and_then(Value::as_object)
            .is_some_and(|env| !env.is_empty()),
    })
}

/// `gemini mcp list`: `✓ name: command args (stdio) - Connected` for each server.
/// It does not tell about environment variables.
fn parse_gemini(text: &str) -> Result<Option<Entry>, ()> {
    if text.contains("No MCP servers configured") {
        return Ok(None);
    }
    if !text.contains("Configured MCP servers") {
        return Err(());
    }
    let entry = text.lines().find_map(|line| {
        let (_, server) = line.trim().split_once(' ')?;
        let server = server.strip_prefix(SERVER)?.strip_prefix(": ")?;
        let (server, _) = server.rsplit_once(" - ")?;
        // The kind of connection.
        let (server, _) = server.rsplit_once(" (")?;
        let (command, args) = split_command_line(server.trim());
        Some(Entry {
            command: command.to_owned(),
            args: args.trim().to_owned(),
            has_env: false,
        })
    });
    Ok(entry)
}

/// Splits an unquoted command line. Spaces in the path of a `floret-cli` are part
/// of it; for any other program the first space is as good as any.
fn split_command_line(line: &str) -> (&str, &str) {
    let floret = ["floret-cli.exe", "floret-cli"].iter().find_map(|name| {
        let end = line.find(name)? + name.len();
        let (command, args) = line.split_at(end);
        (args.is_empty() || args.starts_with(' ')).then_some((command, args))
    });
    floret.unwrap_or_else(|| line.split_once(' ').unwrap_or((line, "")))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::environment::testing::write_program;

    fn entry(command: &str, args: &str) -> Entry {
        Entry {
            command: command.to_owned(),
            args: args.to_owned(),
            has_env: false,
        }
    }

    #[test]
    fn the_api_works_from_a_background_thread() {
        fn assert_send<T: Send + 'static>() {}
        assert_send::<AiClients>();
        assert_send::<Result<ClientStatus>>();
        assert_send::<Result<ClientChange>>();
    }

    // --- What the tools print ---------------------------------------------------

    /// Captured from Claude Code 2.1.358.
    #[test]
    fn claude_entries_are_read() {
        let text = r"floret:
  Scope: User config (available in all your projects)
  Status: - Not checked (folder not trusted; run `claude` here)
  Type: stdio
  Command: C:\No Such Dir\floret-cli.exe
  Args: mcp

To remove this server, run: claude mcp remove floret -s user
";
        let plain = entry(r"C:\No Such Dir\floret-cli.exe", "mcp");
        assert_eq!(parse_claude(text), Ok(Some(plain.clone())));

        let with_env = text.replace(
            "  Args: mcp\n",
            "  Args: mcp --read-only\n  Environment:\n    FLORET_HOME=C:\\a b\n",
        );
        let parsed = parse_claude(&with_env).expect("valid").expect("entry");
        assert_eq!(parsed.args, "mcp --read-only");
        assert!(parsed.has_env);

        let without_args = parse_claude(&text.replace("  Args: mcp\n", ""));
        assert_eq!(without_args, Ok(Some(entry(&plain.command, ""))));

        let local = text.replace("User config", "Local config");
        assert_eq!(parse_claude(&local), Ok(None));
        assert_eq!(parse_claude("something new"), Err(()));
    }

    #[test]
    fn remote_servers_are_read_by_their_address() {
        let url = "http://127.0.0.1:9/mcp";
        let claude = format!("floret:\n  Scope: User config\n  Type: http\n  URL: {url}\n");
        assert_eq!(parse_claude(&claude), Ok(Some(entry(url, ""))));
        let codex = format!(r#"{{"transport":{{"type":"streamable_http","url":"{url}"}}}}"#);
        assert_eq!(parse_codex(&codex), Some(entry(url, "")));
        let gemini = format!("Configured MCP servers:\n\n✓ floret: {url} (http) - Connected\n");
        assert_eq!(parse_gemini(&gemini), Ok(Some(entry(url, ""))));
    }

    /// Captured from Codex CLI 0.163.0.
    #[test]
    fn codex_entries_are_read() {
        let text = r#"{
  "name": "floret", "enabled": true, "disabled_reason": null,
  "transport": {
    "type": "stdio", "command": "C:\\No Such Dir\\floret-cli.exe",
    "args": ["mcp", "--read-only"], "env": {"A": "b"}, "env_vars": [], "cwd": null
  },
  "enabled_tools": null, "startup_timeout_sec": null
}"#;
        let parsed = parse_codex(text).expect("entry");
        assert_eq!(parsed.command, r"C:\No Such Dir\floret-cli.exe");
        assert_eq!(parsed.args, "mcp --read-only");
        assert!(parsed.has_env);
        let plain = parse_codex(&text.replace(r#"{"A": "b"}"#, "null")).expect("entry");
        assert!(!plain.has_env);
        assert_eq!(parse_codex("not JSON"), None);
    }

    /// After the source of Gemini CLI (`packages/cli/src/commands/mcp/list.ts`).
    #[test]
    fn gemini_entries_are_read() {
        let list = |lines: &str| parse_gemini(&format!("Configured MCP servers:\n\n{lines}\n"));
        assert_eq!(
            list(
                "✓ other: npx -y floret: (stdio) - Connected\n\
                 ○ floret: /Applications/My Apps/floret-cli mcp (stdio) - Disabled"
            ),
            Ok(Some(entry("/Applications/My Apps/floret-cli", "mcp")))
        );
        assert_eq!(
            list(
                r"✗ floret: C:\Program Files (x86)\Floret\floret-cli.exe mcp (stdio) - Disconnected"
            ),
            Ok(Some(entry(
                r"C:\Program Files (x86)\Floret\floret-cli.exe",
                "mcp"
            )))
        );
        assert_eq!(
            list("✗ floret: node server.js --x (stdio) - Disconnected"),
            Ok(Some(entry("node", "server.js --x")))
        );
        assert_eq!(list("✓ floret-dev: a b (stdio) - Connected"), Ok(None));
        assert_eq!(parse_gemini("No MCP servers configured.\n"), Ok(None));
        assert_eq!(parse_gemini("Please sign in"), Err(()));
    }

    #[test]
    fn only_plain_entries_of_floret_may_be_replaced() {
        for ours in [
            entry("/old/floret-cli", "mcp"),
            entry(r"C:\old\Floret-CLI.exe", "mcp"),
            entry("floret-cli", "mcp"),
            entry("/old/floret-mcp", ""),
        ] {
            assert!(ours.is_plain_floret(), "{ours:?}");
        }
        for custom in [
            entry("/old/floret-cli", "mcp --read-only"),
            entry("/old/floret-cli", "--home /x mcp"),
            entry("npx", "floret-cli mcp"),
            entry("https://example.com/floret-cli/mcp", ""),
            Entry {
                has_env: true,
                ..entry("/old/floret-cli", "mcp")
            },
        ] {
            assert!(!custom.is_plain_floret(), "{custom:?}");
        }
    }

    #[test]
    fn the_snippet_is_what_other_clients_take() {
        let snippet = config_snippet(Path::new(r#"C:\My "Notes"\floret-cli.exe"#));
        let parsed: Value = serde_json::from_str(&snippet).expect("JSON");
        assert_eq!(
            parsed,
            json!({"mcpServers": {"floret": {
                "command": r#"C:\My "Notes"\floret-cli.exe"#,
                "args": ["mcp"]
            }}})
        );
    }

    // --- With fake tools ----------------------------------------------------------

    struct Setup {
        root: tempfile::TempDir,
    }

    impl Setup {
        fn new(installed: &[AiClient]) -> Self {
            let setup = Self {
                root: tempfile::tempdir().expect("temp dir"),
            };
            for client in installed {
                let (sh, batch) = match client {
                    AiClient::ClaudeCode => (
                        include_str!("../tests/fake_clients/claude.sh"),
                        include_str!("../tests/fake_clients/claude.cmd"),
                    ),
                    AiClient::Codex => (
                        include_str!("../tests/fake_clients/codex.sh"),
                        include_str!("../tests/fake_clients/codex.cmd"),
                    ),
                    AiClient::Gemini => (
                        include_str!("../tests/fake_clients/gemini.sh"),
                        include_str!("../tests/fake_clients/gemini.cmd"),
                    ),
                };
                setup.write_tool(client.command(), sh, batch);
            }
            setup
        }

        fn write_tool(&self, name: &str, sh: &str, batch: &str) {
            write_program(&self.tools(), name, sh, batch);
        }

        /// The only folder on the `PATH`, so no real tool is ever run.
        fn tools(&self) -> PathBuf {
            self.root.path().join("my tools")
        }

        /// The clients as seen by a `floret-cli` in `folder`.
        fn clients(&self, folder: &str) -> AiClients {
            let folder = self.root.path().join(folder);
            std::fs::create_dir_all(&folder).expect("folder");
            let program = folder.join(format!("floret-cli{}", std::env::consts::EXE_SUFFIX));
            std::fs::write(&program, "").expect("write");
            let environment = UserEnvironment {
                home: None,
                path: self.tools().into_os_string(),
                shell: None,
                registry_key: None,
            };
            AiClients::new(program, environment)
        }

        /// The commands run so far, except queries.
        fn changes(&self) -> usize {
            AiClient::ALL
                .map(|client| format!("{}-calls.log", client.command()))
                .map(|log| std::fs::read_to_string(self.tools().join(log)).unwrap_or_default())
                .iter()
                .flat_map(|calls| calls.lines())
                .filter(|line| line.contains(" add ") || line.contains(" remove "))
                .count()
        }
    }

    #[test]
    fn missing_tools_are_no_error() {
        let setup = Setup::new(&[]);
        let clients = setup.clients("app");
        for client in AiClient::ALL {
            let nothing = unchanged(ClientStatus::NotInstalled);
            assert_eq!(clients.status(client).expect("status"), nothing.status);
            assert_eq!(clients.add(client).expect("add"), nothing);
            assert_eq!(clients.remove(client).expect("remove"), nothing);
        }
    }

    #[test]
    fn registrations_are_added_once_and_removed() {
        let setup = Setup::new(&AiClient::ALL);
        let clients = setup.clients("Floret App");
        for client in AiClient::ALL {
            let before = setup.changes();
            assert_eq!(
                clients.remove(client).expect("nothing to remove"),
                unchanged(ClientStatus::NotRegistered)
            );

            let added = clients.add(client).expect("add");
            assert!(added.changed);
            assert_eq!(added.status, ClientStatus::Registered);
            assert_eq!(clients.status(client).expect("status"), added.status);
            assert_eq!(
                clients.add(client).expect("add twice"),
                unchanged(ClientStatus::Registered)
            );
            assert_eq!(setup.changes(), before + 1, "{client:?}");

            assert!(clients.remove(client).expect("remove").changed);
            assert_eq!(
                clients.status(client).expect("status"),
                ClientStatus::NotRegistered
            );
        }
    }

    #[test]
    fn another_copy_of_floret_is_replaced_but_not_removed() {
        let setup = Setup::new(&AiClient::ALL);
        let (old, new) = (setup.clients("old copy"), setup.clients("new copy"));
        for client in AiClient::ALL {
            old.add(client).expect("add old");
            let elsewhere = ClientStatus::RegisteredElsewhere {
                command: format!("{} mcp", old.program.display()),
            };
            assert_eq!(new.status(client).expect("status"), elsewhere);
            assert_eq!(new.remove(client).expect("remove"), unchanged(elsewhere));

            assert!(new.add(client).expect("replace").changed);
            assert_eq!(
                new.status(client).expect("status"),
                ClientStatus::Registered
            );
            assert!(matches!(
                old.status(client).expect("status"),
                ClientStatus::RegisteredElsewhere { .. }
            ));
        }
    }

    #[test]
    fn entries_the_user_set_up_are_kept() {
        let setup = Setup::new(&[AiClient::ClaudeCode]);
        let clients = setup.clients("app");
        let state = setup.tools().join("claude.txt");
        let entry = |command: &str, args: &str| {
            let text = format!("  Scope: User config\n  Command: {command}\n  Args: {args}\n");
            std::fs::write(&state, text).expect("write");
        };

        entry("/elsewhere/floret-cli", "mcp --read-only");
        let refused = clients.add(AiClient::ClaudeCode).expect_err("refused");
        let message = refused.to_string();
        assert!(matches!(refused, PlatformError::ForeignRegistration { .. }));
        assert!(
            message.contains("/elsewhere/floret-cli mcp --read-only"),
            "{message}"
        );
        assert!(
            message.contains("claude mcp remove --scope user floret"),
            "{message}"
        );

        // The same options with this program are fine as they are.
        entry(&clients.program.display().to_string(), "mcp --read-only");
        assert_eq!(
            clients.add(AiClient::ClaudeCode).expect("add"),
            unchanged(ClientStatus::Registered)
        );
        assert_eq!(setup.changes(), 0);
    }

    #[test]
    fn failures_carry_what_the_tool_printed() {
        let setup = Setup::new(&[]);
        setup.write_tool(
            "codex",
            "echo 'config.toml is broken' >&2\nexit 1\n",
            ">&2 echo config.toml is broken\nexit /b 1\n",
        );
        let clients = setup.clients("app");
        for result in [
            clients.status(AiClient::Codex).map(|_| ()),
            clients.add(AiClient::Codex).map(|_| ()),
        ] {
            let message = result.expect_err("fails").to_string();
            assert!(message.contains("codex mcp get floret --json"), "{message}");
            assert!(message.contains("config.toml is broken"), "{message}");
        }
    }

    #[test]
    fn a_tool_that_hangs_is_given_up() {
        let setup = Setup::new(&[]);
        setup.write_tool("gemini", "while :; do :; done\n", ":again\ngoto again\n");
        let mut clients = setup.clients("app");
        clients.timeout = Duration::from_secs(1);
        assert!(matches!(
            clients.status(AiClient::Gemini),
            Err(PlatformError::CommandTimedOut { seconds: 1, .. })
        ));
    }

    #[test]
    fn a_relative_command_is_looked_up_on_the_path() {
        let setup = Setup::new(&[AiClient::ClaudeCode]);
        let mut clients = setup.clients("app");
        clients.program = write_program(&setup.tools(), "floret-cli", "", "");
        std::fs::write(
            setup.tools().join("claude.txt"),
            "  Scope: User config\n  Command: floret-cli\n  Args: mcp\n",
        )
        .expect("write");
        assert_eq!(
            clients.status(AiClient::ClaudeCode).expect("status"),
            ClientStatus::Registered
        );
    }
}
