//! `setup`: makes this `floret-cli` available to the user's terminal and AI
//! tools. Needs no library, and neither opens nor creates one.

use std::path::Path;

use floret_platform::ai_clients::{
    AiClient, AiClients, ClientChange, ClientStatus, config_snippet,
};
use floret_platform::command_line::{CommandLine, CommandLineStatus, Reach};
use floret_platform::environment::{UserEnvironment, bundled_cli};
use serde_json::{Value, json};

use crate::args::{McpSetup, PathAction, PathSetup, SetupCommand};
use crate::error::{CliError, CliResult, ErrorKind};
use crate::output::Report;

pub fn run(command: SetupCommand) -> CliResult<Report> {
    match command {
        SetupCommand::Path(setup) => setup_path(setup),
        SetupCommand::Mcp(McpSetup::Add(args)) => setup_mcp(McpAction::Add, &args.clients()),
        SetupCommand::Mcp(McpSetup::Remove(args)) => setup_mcp(McpAction::Remove, &args.clients()),
        SetupCommand::Mcp(McpSetup::Status(args)) => setup_mcp(McpAction::Status, &args.clients()),
        SetupCommand::Mcp(McpSetup::Config) => mcp_config(),
    }
}

// ----- path ------------------------------------------------------------

fn setup_path(setup: PathSetup) -> CliResult<Report> {
    let program = bundled_cli()?;
    let environment = UserEnvironment {
        registry_key: setup.environment_key,
        ..UserEnvironment::current()
    };
    let command_line = CommandLine::new(program.clone(), environment);
    let (status, changed) = match setup.action {
        PathAction::Status => (command_line.status()?, None),
        PathAction::Add => {
            let change = command_line.add()?;
            (change.status, Some(change.changed))
        }
        PathAction::Remove => {
            let change = command_line.remove()?;
            (change.status, Some(change.changed))
        }
    };

    let mut text = match (setup.action, changed) {
        (PathAction::Add, Some(true)) => "Added floret-cli.\n",
        (PathAction::Remove, Some(true)) => "Removed floret-cli from your PATH.\n",
        (PathAction::Remove, _) => "Nothing to remove: Floret has no PATH entry of its own.\n",
        _ => "",
    }
    .to_owned();
    // Not being reachable is what the user wants of a removal.
    if setup.action != PathAction::Remove || status.reach != Reach::Nowhere {
        text.push_str(&path_text(&program, &status));
    }
    if changed == Some(true) && status.reach == Reach::ThisProgram {
        text.push_str("Terminals that are already open may not know it yet; open a new one.\n");
    }
    Ok(Report::new(path_json(&program, &status, changed), text))
}

fn path_json(program: &Path, status: &CommandLineStatus, changed: Option<bool>) -> Value {
    let (name, found, advice) = match &status.reach {
        Reach::ThisProgram => ("reachable", Some(program), None),
        Reach::OtherProgram(other) => ("shadowed", Some(other.as_path()), None),
        Reach::FolderNotOnPath(advice) => ("folder_not_on_path", None, Some(advice)),
        Reach::Nowhere => ("not_reachable", None, None),
    };
    let mut json = json!({
        "program": program.to_string_lossy(),
        "status": name,
        // The program that `floret-cli` starts in a new terminal.
        "found": found.map(Path::to_string_lossy),
        // What `setup path remove` would take away.
        "entry": status.entry.as_deref().map(Path::to_string_lossy),
        "advice": advice.map(|advice| json!({
            "folder": advice.folder.to_string_lossy(),
            "line": advice.line,
            "file": advice.file,
        })),
    });
    if let Some(changed) = changed {
        json["changed"] = json!(changed);
    }
    json
}

fn path_text(program: &Path, status: &CommandLineStatus) -> String {
    match &status.reach {
        Reach::ThisProgram => format!(
            "`floret-cli` is on your PATH and runs {}\n",
            program.display()
        ),
        Reach::OtherProgram(other) => format!(
            "`floret-cli` runs another copy, which comes first on your PATH: {}\n",
            other.display()
        ),
        Reach::FolderNotOnPath(advice) => {
            let how = match advice.file {
                Some(file) => format!("Add this line to {file}"),
                None => "Run this once".to_owned(),
            };
            format!(
                "{} is not on your PATH yet. {how}, then open a new terminal:\n\n    {}\n",
                advice.folder.display(),
                advice.line
            )
        }
        Reach::Nowhere => "`floret-cli` is not on your PATH.\n".to_owned(),
    }
}

// ----- mcp -------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum McpAction {
    Add,
    Remove,
    Status,
}

type ClientResult = (AiClient, CliResult<ClientChange>);

/// `named` is empty if the user leaves the choice to us.
fn setup_mcp(action: McpAction, named: &[AiClient]) -> CliResult<Report> {
    let program = bundled_cli()?;
    let tools = AiClients::new(program.clone(), UserEnvironment::current());
    let clients = if named.is_empty() {
        &AiClient::ALL
    } else {
        named
    };

    let run = |client| -> CliResult<ClientChange> {
        let change = match action {
            McpAction::Add => tools.add(client)?,
            McpAction::Remove => tools.remove(client)?,
            McpAction::Status => ClientChange {
                changed: false,
                status: tools.status(client)?,
            },
        };
        // Asked for by name, so doing nothing would be a surprise.
        if action == McpAction::Add
            && !named.is_empty()
            && change.status == ClientStatus::NotInstalled
        {
            return Err(CliError::not_found("not found on your PATH"));
        }
        Ok(change)
    };
    // Each tool takes its time to start, so they run side by side.
    let results: Vec<ClientResult> = std::thread::scope(|scope| {
        let running: Vec<_> = clients
            .iter()
            .map(|&client| (client, scope.spawn(move || run(client))))
            .collect();
        running
            .into_iter()
            .map(|(client, thread)| {
                let result = thread
                    .join()
                    .unwrap_or_else(|_| Err(CliError::new(ErrorKind::Io, "failed unexpectedly")));
                (client, result)
            })
            .collect()
    });

    let json = json!({
        "program": program.to_string_lossy(),
        "clients": results
            .iter()
            .map(|(client, result)| client_json(action, *client, result))
            .collect::<Vec<_>>(),
    });
    if let Some(error) = combined_error(&results) {
        // What did work is told as well.
        return Err(error.with_detail("clients", json["clients"].clone()));
    }
    Ok(Report::new(json, mcp_text(action, &results)))
}

fn client_json(action: McpAction, client: AiClient, result: &CliResult<ClientChange>) -> Value {
    let mut json = json!({ "client": client.id(), "name": client.display_name() });
    match result {
        Ok(change) => {
            let (status, command) = match &change.status {
                ClientStatus::NotInstalled => ("not_installed", None),
                ClientStatus::NotRegistered => ("not_registered", None),
                ClientStatus::Registered => ("registered", None),
                ClientStatus::RegisteredElsewhere { command } => {
                    ("registered_elsewhere", Some(command))
                }
            };
            json["status"] = json!(status);
            // What the client runs instead of this program.
            json["command"] = json!(command);
            if action != McpAction::Status {
                json["changed"] = json!(change.changed);
            }
        }
        Err(error) => {
            json["status"] = json!("error");
            json["error"] = error.to_json()["error"].clone();
        }
    }
    json
}

/// One error for all clients that failed, or `None`.
fn combined_error(results: &[ClientResult]) -> Option<CliError> {
    let failed: Vec<(AiClient, &CliError)> = results
        .iter()
        .filter_map(|(client, result)| Some((*client, result.as_ref().err()?)))
        .collect();
    let (_, first) = failed.first()?;
    let kind = if failed.iter().all(|(_, error)| error.kind == first.kind) {
        first.kind
    } else {
        ErrorKind::Io
    };
    let message = failed
        .iter()
        .map(|(client, error)| format!("{}: {error}", client.display_name()))
        .collect::<Vec<_>>()
        .join("\n");
    Some(CliError::new(kind, message))
}

fn mcp_text(action: McpAction, results: &[ClientResult]) -> String {
    let changes: Vec<(AiClient, &ClientChange)> = results
        .iter()
        .filter_map(|(client, result)| Some((*client, result.as_ref().ok()?)))
        .collect();
    let is_missing =
        |(_, change): &(AiClient, &ClientChange)| change.status == ClientStatus::NotInstalled;
    if changes.iter().all(is_missing) {
        let names: Vec<&str> = changes
            .iter()
            .map(|(client, _)| client.display_name())
            .collect();
        return format!(
            "Not found on this computer: {}. Nothing to do.\n\
             For other tools, `floret-cli setup mcp config` prints what to add to their settings.\n",
            names.join(", ")
        );
    }
    changes
        .into_iter()
        .map(|(client, change)| {
            format!("{}: {}\n", client.display_name(), describe(action, change))
        })
        .collect()
}

fn describe(action: McpAction, change: &ClientChange) -> String {
    let text = match (&change.status, change.changed) {
        (ClientStatus::NotInstalled, _) => "not installed",
        (ClientStatus::NotRegistered, true) => "removed",
        (ClientStatus::NotRegistered, false) => "not registered",
        (ClientStatus::Registered, false) if action == McpAction::Add => "already registered",
        (ClientStatus::Registered, _) => "registered",
        (ClientStatus::RegisteredElsewhere { command }, _) => {
            let kept = if action == McpAction::Remove {
                "left alone, "
            } else {
                ""
            };
            return format!("{kept}registered with something else: {command}");
        }
    };
    text.to_owned()
}

fn mcp_config() -> CliResult<Report> {
    let snippet = config_snippet(&bundled_cli()?);
    let json = serde_json::from_str(&snippet)
        .map_err(|error| CliError::new(ErrorKind::Io, format!("invalid snippet: {error}")))?;
    Ok(Report::new(json, format!("{snippet}\n")))
}

#[cfg(test)]
mod tests {
    use floret_platform::command_line::PathAdvice;

    use super::*;

    fn registered() -> CliResult<ClientChange> {
        Ok(ClientChange {
            changed: true,
            status: ClientStatus::Registered,
        })
    }

    #[test]
    fn the_line_for_the_shell_is_told_in_both_forms() {
        let program = Path::new("/opt/floret/floret-cli");
        let status = |file| CommandLineStatus {
            reach: Reach::FolderNotOnPath(PathAdvice {
                folder: "/home/me/.local/bin".into(),
                line: "the line".to_owned(),
                file,
            }),
            entry: Some("/home/me/.local/bin/floret-cli".into()),
        };
        let text = path_text(program, &status(Some("~/.zshrc")));
        assert!(text.contains("~/.zshrc") && text.contains("\n    the line\n"));
        assert!(path_text(program, &status(None)).contains("Run this once"));

        let json = path_json(program, &status(Some("~/.zshrc")), Some(true));
        assert_eq!(
            json,
            json!({
                "program": "/opt/floret/floret-cli",
                "status": "folder_not_on_path",
                "found": null,
                "entry": "/home/me/.local/bin/floret-cli",
                "advice": {
                    "folder": "/home/me/.local/bin",
                    "line": "the line",
                    "file": "~/.zshrc",
                },
                "changed": true,
            })
        );
    }

    #[test]
    fn failures_of_several_clients_become_one_error() {
        let failure = |kind| Err(CliError::new(kind, "broken"));
        assert!(combined_error(&[(AiClient::ClaudeCode, registered())]).is_none());

        let error = combined_error(&[
            (AiClient::ClaudeCode, registered()),
            (AiClient::Codex, failure(ErrorKind::Conflict)),
        ])
        .expect("error");
        assert_eq!(error.kind, ErrorKind::Conflict);
        assert_eq!(error.message, "Codex CLI: broken");

        let error = combined_error(&[
            (AiClient::Codex, failure(ErrorKind::Conflict)),
            (AiClient::Gemini, failure(ErrorKind::NotFound)),
        ])
        .expect("error");
        assert_eq!(error.kind, ErrorKind::Io);
        assert_eq!(error.message, "Codex CLI: broken\nGemini CLI: broken");
    }
}
