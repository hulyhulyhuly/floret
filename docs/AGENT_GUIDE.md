# Floret Agent Integration Guide

Floret stores every note as a plain Markdown file (`notes/<uuid>.md`) paired with a JSON metadata sidecar (`meta/<uuid>.json`). Because storage is local-first and file-based, AI agents can safely read and update the same library as the Floret desktop app through either:

- **`floret-mcp` / `floret-cli mcp`**: A pure-Rust, GUI-free Model Context Protocol (MCP) server over stdio, available both as a standalone binary (`floret-mcp`) and as a built-in subcommand (`floret-cli mcp [--read-only]`). Both wire live GUI notifications over local IPC.
- **`floret-cli`**: A scriptable CLI with `--json` output, deterministic exit codes, and live GUI notifications.

For prompt-ready operational instructions to give your agent, see [skills/floret-notes/SKILL.md](../skills/floret-notes/SKILL.md).

---

## 1. Building `floret-mcp` and `floret-cli`

`floret-mcp` depends on `floret-core` and `floret-platform` (for single-instance IPC); `floret-cli` additionally depends on the `floret-mcp` library for its `mcp` subcommand. Neither needs GPUI, a WebView or a display server, and neither runs an async runtime of its own (on Linux, `floret-platform` does compile a D-Bus stack with an async executor):

```sh
cargo build --release -p floret-mcp --bin floret-mcp
# Standalone MCP binary: target/release/floret-mcp (or target\release\floret-mcp.exe on Windows)

cargo build --release -p floret-cli --bin floret-cli
# Single binary with both CLI commands and `floret-cli mcp`: target/release/floret-cli(.exe)
```

Command-line options (standalone `floret-mcp` or `floret-cli mcp`):

```text
floret-mcp [--home <PATH>] [--data-dir <PATH>] [--read-only] [--no-notify]
floret-cli [--home <PATH>] [--data-dir <PATH>] [--no-notify] mcp [--read-only]
```

| Option | Description |
| --- | --- |
| `--home <PATH>` | Root folder containing `config/` and `data/` (overrides `FLORET_HOME`). |
| `--data-dir <PATH>` | Explicit notes directory, overriding the path stored in `config.json`. |
| `--read-only` | Refuse every write and omit mutating tools from `tools/list`. |
| `--no-notify` | Do not send live reload / tile / focus notifications to a running Floret app. |

Stdout carries strictly single-line JSON-RPC 2.0 messages. All diagnostic logs go to stderr (in standalone `floret-mcp`, filter with `RUST_LOG`, default `warn`, e.g. `RUST_LOG=floret_mcp=debug`).

---

## 2. MCP Client Configuration

You can register either the standalone **`floret-mcp`** binary or **`floret-cli`** with `args: ["mcp"]` (useful if you prefer installing a single binary for both shell scripts and MCP). Replace `/abs/path/to/floret-mcp` (or `/abs/path/to/floret-cli`) with the absolute path to your built binary (on Windows, use double backslashes or forward slashes, e.g. `C:/tools/floret-mcp.exe`).

### Claude Desktop

Add to `claude_desktop_config.json` (`%APPDATA%\Claude\claude_desktop_config.json` on Windows, `~/Library/Application Support/Claude/claude_desktop_config.json` on macOS):

```json
{
  "mcpServers": {
    "floret": {
      "command": "/abs/path/to/floret-mcp",
      "args": []
    }
  }
}
```

Or using `floret-cli mcp` (single binary for CLI + MCP):

```json
{
  "mcpServers": {
    "floret": {
      "command": "/abs/path/to/floret-cli",
      "args": ["mcp"]
    }
  }
}
```

For a read-only or isolated sandbox profile:

```json
{
  "mcpServers": {
    "floret": {
      "command": "/abs/path/to/floret-mcp",
      "args": ["--read-only", "--no-notify"],
      "env": {
        "FLORET_HOME": "/abs/path/to/floret-sandbox",
        "RUST_LOG": "floret_mcp=info"
      }
    }
  }
}
```

### Claude Code

Add a project-scoped `.mcp.json` (or register globally with `claude mcp add`):

```json
{
  "mcpServers": {
    "floret": {
      "type": "stdio",
      "command": "/abs/path/to/floret-mcp",
      "args": []
    }
  }
}
```

Or register via CLI:

```sh
claude mcp add --transport stdio floret -- /abs/path/to/floret-mcp
# Or via the unified CLI binary (read-only example):
claude mcp add --transport stdio floret -- /abs/path/to/floret-cli mcp --read-only
```

### OpenAI Codex

Add to `~/.codex/config.toml` (or project `.codex/config.toml`):

```toml
[mcp_servers.floret]
command = "/abs/path/to/floret-mcp"
args = []

# Or use the unified CLI binary:
# command = "/abs/path/to/floret-cli"
# args = ["mcp"]

# Optional: isolate notes or enable debug logs on stderr
# [mcp_servers.floret.env]
# FLORET_HOME = "/abs/path/to/floret-sandbox"
# RUST_LOG = "floret_mcp=debug"
```

Or in JSON-based MCP configurations that accept `mcpServers`:

```json
{
  "mcpServers": {
    "floret": {
      "command": "/abs/path/to/floret-mcp",
      "args": []
    }
  }
}
```

---

## 3. Library Isolation (`FLORET_HOME`)

Both `floret-mcp` and `floret-cli` resolve directories identically to the desktop app, in descending precedence:

1. `--data-dir <PATH>`: uses `<PATH>` directly for notes (an unreadable `config.json` only falls back to the default note color).
2. `--home <PATH>`: roots config at `<PATH>/config/config.json` and notes at `<PATH>/data/` (unless `data_dir_override` is set inside that config).
3. `FLORET_HOME` environment variable: same layout as `--home`.
4. Platform default folders (`%APPDATA%\floret` on Windows, `~/Library/Application Support/floret` on macOS, `$XDG_CONFIG_HOME/floret` & `$XDG_DATA_HOME/floret` on Linux).

Use `FLORET_HOME` or `--home` whenever evaluating an agent or running automated tests so experimental notes never pollute your personal library:

```sh
FLORET_HOME="$PWD/.floret-agent" floret-mcp --no-notify
```

Add `--no-notify` when `FLORET_HOME` is set for the agent but not for the app: notifications would still reach the GUI serving the default library (only an explicit `--home` / `--data-dir` suppresses them automatically).

---

## 4. Concurrency Safety

Floret is designed so the desktop GUI, CLI, and MCP server can share one folder without corrupting files, and so agents can guard against overwriting each other's or the user's saved edits.

**Known limitation:** an editor in the app that holds unsaved text is the last writer: its next save replaces a body change an agent made meanwhile. `if_unmodified_since` only protects against changes saved before the agent's write, not against a later GUI save (see [ARCHITECTURE.md](ARCHITECTURE.md#known-limitations)).


- **Cross-process advisory locking (`.floret.lock`)**: Every read, write, atomic read-modify-write (`update_note`, `append_note`, `open_tile`, `close_tile`), and guarded delete (`delete_note`) acquires `FsNoteStore`'s cross-process advisory lock and checks the `.floret-moved` migration marker. A contended library fails cleanly with `code: "busy"`, `retryable: true` (CLI exit code `5`).
- **Moved libraries**: when the settings chose the data folder, a running MCP server follows the move and retries by itself. With `--data-dir` or `--home` it returns `code: "io"`, `retryable: false` and `moved_to`; restart it (changing the flag if it names the old folder). The CLI resolves the folder on every run, so a move is `busy` (retry), except with `--data-dir`, which is `io` with `moved_to`.
- **Crash-safe atomic writes**: Every note and metadata write goes to a sibling temp file, is `fsync`ed, and is atomically renamed into place. A reader never sees a half-written file.
- **Optimistic concurrency (`if_unmodified_since`)**: Every note exposes a full-precision RFC 3339 `updated_at` timestamp. Passing it back as `if_unmodified_since` on `update_note`, `append_note`, `delete_note`, `floret-cli note restore`, or `floret-cli task toggle` causes the operation to fail without writing (`code: "conflict"`, CLI exit code `4`) if the note's content changed since it was read. The error includes the stored `updated_at` so the agent can re-read, merge, and retry.
- **Metadata edits preserve `updated_at`**: Filing into a category, recoloring, pinning, or toggling desktop tiles does not bump `updated_at`; only `title` and `body` edits do.
- **Recoverable deletion**: Deleting through `floret-mcp`, `floret-cli mcp`, or `floret-cli note delete` moves the note to the OS trash/Recycle Bin by default. Permanent deletion (`floret-cli note delete --permanent`) requires a full note UUID (any standard spelling) rather than a short prefix.
- **Version history**: Every body change made through the CLI or MCP keeps the text it replaces (the 50 newest versions per note, at most 4 MiB). `floret-cli note history <ID>` lists them, `note history <ID> <VERSION>` prints one, and `note restore <ID> <VERSION>` brings one back while keeping the text it replaces. MCP has no history tools yet. Titles, colors and other metadata are not versioned, and deleting a note deletes its history.
- **Read-only guard**: Starting `floret-mcp --read-only` or `floret-cli mcp --read-only` hides all mutating tools from `tools/list` and rejects any direct write call with `code: "read_only"`.
- **Live GUI refresh (`NoteNotifier` hook)**: Both standalone `floret-mcp` and `floret-cli mcp` wire Floret's non-electing single-instance IPC notifier by default, forwarding `Reload`, `OpenTile`, `CloseTile`, and `FocusNote` events to a running Floret GUI. Pass `--no-notify` to disable IPC; explicit `--home` or `--data-dir` overrides targeting a non-default library suppress default-app notifications automatically. Library consumers of the `floret-mcp` crate still default to `NoopNotifier` and can inject any custom `NoteNotifier`.

---

## 5. CLI vs MCP Capability Matrix

Searching (`search_notes`, `list_notes` `search`, `note search`, `note list --search`) takes a structured query, not a plain word list: words and `"quoted phrases"`, `-` negation, `#tag` / `tag:`, `color:`, `is:pinned|tile`, `has:todo|open|done`, `cat:` / `category:`. So `-v` returns every note **without** `v`; quote it (`"-v"`) to search literally. See [the skill](../skills/floret-notes/SKILL.md#search-syntax) for details. Category names are at most 64 characters.


| Capability | `floret-mcp` / `floret-cli mcp` (MCP stdio) | `floret-cli --json` (Shell CLI) |
| --- | :---: | :---: |
| Transport | Persistent stdio JSON-RPC 2.0 | One-shot process invocation |
| GUI / display required | No | No |
| `FLORET_HOME` / `--home` / `--data-dir` | Yes | Yes |
| Read-only mode (`--read-only`) | Yes (hides & blocks writes) | No (use OS/shell controls) |
| List, filter, search, get notes | Yes (`list_notes`, `search_notes`, `get_note`) | Yes (`note list`, `note search`, `note get`) |
| MCP Resources (`floret://notes`, `floret://notes/{id}`) | Yes (`resources/list`, `resources/read`) | N/A |
| Create, update, append notes | Yes (`create_note`, `update_note`, `append_note`) | Yes (`note create`, `note update`, `note append`) |
| Stdin / file body input | Inline JSON string (up to 16 MiB) | Yes (`--stdin`, `--body-file`) |
| Optimistic concurrency (`if_unmodified_since`) | Yes (`update_note`, `append_note`, `delete_note`) | Yes (`update`, `append`, `delete`, `restore`, `task toggle`) |
| Version history (list, print, restore) | No | Yes (`note history`, `note restore`) |
| Trash deletion (recoverable) | Yes (`delete_note`) | Yes (`note delete`) |
| Permanent deletion (full UUID required) | Not exposed over MCP | Yes (`note delete <FULL_UUID> --permanent`) |
| Markdown task checkbox list & toggle | Use `get_note` + `update_note` | Native (`task list`, `task toggle`) |
| Category listing | Yes (`list_categories`) | Yes (`category list`) |
| Category create / rename / delete | Auto-created on note save | Native (`category create/rename/delete`) |
| Desktop tile open / close & layer | Yes (`open_tile`, `close_tile`) | Yes (`tile list`, `tile open`, `tile close`) |
| Focus note in running app | Yes (`open_note`, reports `app_not_running` offline) | Yes (`note open`) |
| Live GUI reload notifications | Built-in IPC in `floret-mcp` & `floret-cli mcp` (disable with `--no-notify`) | Built-in IPC (disable with `--no-notify`) |
| Shared JSON error envelope + `retryable` | Yes (`isError: true` content) | Yes (stderr JSON + exit codes `0`–`6`) |

---

## 6. Shared Error Codes

Both front ends emit `{"error": {"code": "...", "message": "...", "retryable": bool, ...}}`:

| Code | `retryable` | `floret-cli` Exit | Meaning |
| --- | :---: | :---: | --- |
| `io` | `false` | `1` | Filesystem, JSON, or platform directory failure; with `moved_to`, the library moved away from the folder in use |
| `usage` / `invalid_input` / `read_only` | `false` | `2` | Bad flags, invalid input, oversized body, or `--read-only` |
| `not_found` / `ambiguous` | `false` | `3` | Missing note/category or ambiguous prefix (includes `candidates`) |
| `conflict` | `false` | `4` | `if_unmodified_since` guard failed (includes stored `updated_at`) |
| `busy` | `true` | `5` | Data folder temporarily locked or migrating (CLI: also just moved); retry with backoff |
| `app_not_running` | `false` | `6` | Live Floret desktop instance is not running or not reachable |
