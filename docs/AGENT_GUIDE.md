# Floret Agent Integration Guide

Floret stores every note as a plain Markdown file (`notes/<uuid>.md`) paired with a JSON metadata sidecar (`meta/<uuid>.json`). Because storage is local-first and file-based, AI agents can safely read and update the same library as the Floret desktop app through either:

- **`floret-cli mcp`**: A pure-Rust, GUI-free Model Context Protocol (MCP) server over stdio, with live GUI notifications over local IPC.
- **`floret-cli`**: A scriptable CLI with `--json` output, deterministic exit codes, and live GUI notifications.

Both are the same binary.

For prompt-ready operational instructions to give your agent, see [skills/floret-notes/SKILL.md](../skills/floret-notes/SKILL.md).

---

## 1. Where `floret-cli` is

Every copy of Floret comes with `floret-cli`, so there is nothing to build or to download separately:

| | Full path |
| --- | --- |
| Windows, installer | `%LOCALAPPDATA%\Programs\Floret\floret-cli.exe`, or in the folder chosen while installing |
| Windows, zip | Next to `floret.exe` |
| macOS | `/Applications/Floret.app/Contents/MacOS/floret-cli` |
| Linux | `~/.local/bin/floret-cli` |

To type `floret-cli` in a terminal without its path, use *Settings → Integrations* in the app, or run `setup path add` once with the full path. `setup path status` and `setup path remove` show and undo it:

```sh
/abs/path/to/floret-cli setup path add
```

On Windows, this adds the folder to the `Path` of your account. On macOS and Linux, it makes a link in a folder that is on your `PATH`; if there is none, the link goes to `~/.local/bin`, and you are told which line to add to the files of your shell. Open a new terminal afterwards.

From the source code, `cargo build --release -p floret-cli` builds it alone. It needs neither GPUI nor a WebView nor a display server.

Command-line options of the MCP server:

```text
floret-cli [--home <PATH>] [--data-dir <PATH>] [--no-notify] mcp [--read-only]
```

| Option | Description |
| --- | --- |
| `--home <PATH>` | Root folder containing `config/` and `data/` (overrides `FLORET_HOME`). |
| `--data-dir <PATH>` | Explicit notes directory, overriding the path stored in `config.json`. |
| `--read-only` | Refuse every write and omit mutating tools from `tools/list`. |
| `--no-notify` | Do not send live reload / tile / focus notifications to a running Floret app. |

Stdout carries strictly single-line JSON-RPC 2.0 messages. All diagnostic logs go to stderr; filter them with `RUST_LOG` (default `warn`, e.g. `RUST_LOG=floret=debug`). A client that pipes stderr must keep reading it or set `RUST_LOG=off`; once the pipe is full, the server stops until someone does.

A server that cannot open the library says why on stderr (as JSON with `--json`) and exits with a code of [section 6](#6-shared-error-codes). Log lines may come before that error; `RUST_LOG=off` leaves only the error.

---

## 2. MCP Client Configuration

### Claude Code, Codex CLI and Gemini CLI

One command registers the MCP server with all of them that are on your `PATH`:

```sh
floret-cli setup mcp add
```

*Settings → Integrations* in the app does the same for each tool, and so does the Windows installer if you choose the add-on. Start a new session of the tool afterwards.

It runs the `mcp add` command of each tool, never edits their files, and registers the absolute path of this `floret-cli` under the name `floret` for all your projects. Running it again changes nothing, except that it replaces an entry for another copy of `floret-cli`. An entry with options or environment variables of your own (such as `--read-only`) is never replaced: the command fails with `conflict` and says how to remove it. (Gemini CLI does not show the environment variables of an entry, so there only other options are noticed.)

| Command | What it does |
| --- | --- |
| `floret-cli setup mcp status` | Shows which tools are installed and what their `floret` entry runs |
| `floret-cli setup mcp remove` | Removes the entries that run this `floret-cli` |
| `floret-cli setup mcp config` | Prints the JSON for any other client, with the right path filled in |

`--client claude-code`, `--client codex` and `--client gemini` limit the first two and `add` to the tools you name. With `--json`, each tool is reported with a `status` of `registered`, `not_registered`, `registered_elsewhere` (`command` says what it runs) or `not_installed`. If a tool fails, the others are still set up, and the error lists the result of each one under `clients`.

No `setup` command opens or creates a note library.

### Setting it up by hand

For any other client, or for options of your own such as `--read-only`, register **`floret-cli`** with the argument `mcp`. `floret-cli setup mcp config` prints the JSON that most clients take, with the right path in it; *Other Tools* in the settings copies the same.

In the examples below, replace `/abs/path/to/floret-cli` with the [full path](#1-where-floret-cli-is) of yours. Write it out: not every client resolves `~` or `%LOCALAPPDATA%`. In JSON and TOML on Windows, use forward slashes or double backslashes, e.g. `C:/Users/you/AppData/Local/Programs/Floret/floret-cli.exe`.

An entry made by hand with options or environment variables is yours: `setup mcp add` does not replace it.

### Claude Desktop

Add to `claude_desktop_config.json` (`%APPDATA%\Claude\claude_desktop_config.json` on Windows, `~/Library/Application Support/Claude/claude_desktop_config.json` on macOS):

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
      "command": "/abs/path/to/floret-cli",
      "args": ["--no-notify", "mcp", "--read-only"],
      "env": {
        "FLORET_HOME": "/abs/path/to/floret-sandbox",
        "RUST_LOG": "floret=info"
      }
    }
  }
}
```

### Claude Code by hand

Register it for all your projects (without `--scope user`, only the current project gets it):

```sh
claude mcp add --scope user --transport stdio floret -- /abs/path/to/floret-cli mcp
# Or without write access:
claude mcp add --scope user --transport stdio floret -- /abs/path/to/floret-cli mcp --read-only
```

Or add a project-scoped `.mcp.json`:

```json
{
  "mcpServers": {
    "floret": {
      "type": "stdio",
      "command": "/abs/path/to/floret-cli",
      "args": ["mcp"]
    }
  }
}
```

### OpenAI Codex by hand

```sh
codex mcp add floret -- /abs/path/to/floret-cli mcp
```

Or add to `~/.codex/config.toml` (or project `.codex/config.toml`):

```toml
[mcp_servers.floret]
command = "/abs/path/to/floret-cli"
args = ["mcp"]

# Optional: isolate notes or enable debug logs on stderr
# [mcp_servers.floret.env]
# FLORET_HOME = "/abs/path/to/floret-sandbox"
# RUST_LOG = "floret=debug"
```

### Gemini CLI by hand

```sh
gemini mcp add --scope user floret /abs/path/to/floret-cli mcp
```

### Other clients

Most take the same JSON as Claude Desktop: the output of `floret-cli setup mcp config`.

---

## 3. Library Isolation (`FLORET_HOME`)

`floret-cli` resolves directories identically to the desktop app, in descending precedence:

1. `--data-dir <PATH>`: uses `<PATH>` directly for notes (an unreadable `config.json` only falls back to the default note color).
2. `--home <PATH>`: roots config at `<PATH>/config/config.json` and notes at `<PATH>/data/` (unless `data_dir_override` is set inside that config).
3. `FLORET_HOME` environment variable: same layout as `--home`.
4. Platform default folders (`%APPDATA%\floret` on Windows, `~/Library/Application Support/floret` on macOS, `$XDG_CONFIG_HOME/floret` & `$XDG_DATA_HOME/floret` on Linux).

Use `FLORET_HOME` or `--home` whenever evaluating an agent or running automated tests so experimental notes never pollute your personal library:

```sh
FLORET_HOME="$PWD/.floret-agent" floret-cli --no-notify mcp
```

Add `--no-notify` when `FLORET_HOME` is set for the agent but not for the app: notifications would still reach the GUI serving the default library (only an explicit `--home` / `--data-dir` suppresses them automatically).

---

## 4. Concurrency Safety

Floret is designed so the desktop GUI, CLI, and MCP server can share one folder without corrupting files, and so agents can guard against overwriting each other's or the user's saved edits.

**Known limitation:** an editor in the app that holds unsaved text is the last writer: its next save replaces a body change an agent made meanwhile. `if_unmodified_since` only protects against changes saved before the agent's write, not against a later GUI save (see [ARCHITECTURE.md](ARCHITECTURE.md#known-limitations)).


- **Cross-process advisory locking (`.floret.lock`)**: Every read, write, atomic read-modify-write (`update_note`, `append_note`, `open_tile`, `close_tile`, `link_notes`, `unlink_notes`), and guarded delete (`delete_note`) acquires `FsNoteStore`'s cross-process advisory lock and checks the `.floret-moved` migration marker. A contended library fails cleanly with `code: "busy"`, `retryable: true` (CLI exit code `5`).
- **Moved libraries**: when the settings chose the data folder, a running MCP server follows the move and retries by itself. With `--data-dir` or `--home` it returns `code: "io"`, `retryable: false` and `moved_to`; restart it (changing the flag if it names the old folder). The CLI resolves the folder on every run, so a move is `busy` (retry), except with `--data-dir`, which is `io` with `moved_to`.
- **Crash-safe atomic writes**: Every note and metadata write goes to a sibling temp file, is `fsync`ed, and is atomically renamed into place. A reader never sees a half-written file.
- **Optimistic concurrency (`if_unmodified_since`)**: Every note exposes a full-precision RFC 3339 `updated_at` timestamp. Passing it back as `if_unmodified_since` on `update_note`, `append_note`, `delete_note`, `floret-cli note restore`, or `floret-cli task toggle` causes the operation to fail without writing (`code: "conflict"`, CLI exit code `4`) if the note's content changed since it was read. The error includes the stored `updated_at` so the agent can re-read, merge, and retry.
- **Metadata edits preserve `updated_at`**: Filing into a category, recoloring, pinning, linking, or toggling desktop tiles does not bump `updated_at`; only `title` and `body` edits do.
- **Recoverable deletion**: Deleting through `floret-cli mcp` or `floret-cli note delete` moves the note to the OS trash/Recycle Bin by default. Permanent deletion (`floret-cli note delete --permanent`) requires a full note UUID (any standard spelling) rather than a short prefix.
- **Version history**: Every body change made through the CLI or MCP keeps the text it replaces (the 50 newest versions per note, at most 4 MiB). `floret-cli note history <ID>` lists them, `note history <ID> <VERSION>` prints one, and `note restore <ID> <VERSION>` brings one back while keeping the text it replaces. MCP has no history tools yet. Titles, colors and other metadata are not versioned, and deleting a note deletes its history.
- **Read-only guard**: Starting `floret-cli mcp --read-only` hides all mutating tools from `tools/list` and rejects any direct write call with `code: "read_only"`.
- **Live GUI refresh (`NoteNotifier` hook)**: `floret-cli mcp` wires Floret's non-electing single-instance IPC notifier by default, forwarding `Reload`, `OpenTile`, `CloseTile`, and `FocusNote` events to a running Floret GUI. Pass `--no-notify` to disable IPC; explicit `--home` or `--data-dir` overrides targeting a non-default library suppress default-app notifications automatically. Library consumers of the `floret-mcp` crate still default to `NoopNotifier` and can inject any custom `NoteNotifier`.

---

## 5. CLI vs MCP Capability Matrix

Searching (`search_notes`, `list_notes` `search`, `note search`, `note list --search`) takes a structured query, not a plain word list: words and `"quoted phrases"`, `-` negation, `#tag` / `tag:`, `color:` (a name, or a code such as `color:#7c3aed`), `is:pinned|tile`, `has:todo|open|done|links`, `links:<id>`, `cat:` / `category:`. So `-v` returns every note **without** `v`; quote it (`"-v"`) to search literally. See [the skill](../skills/floret-notes/SKILL.md#search-syntax) for details. Category names are at most 64 characters.


| Capability | `floret-cli mcp` (MCP stdio) | `floret-cli --json` (Shell CLI) |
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
| Links between notes | Yes (`list_links`, `link_notes`, `unlink_notes`) | Yes (`link list`, `link add`, `link remove`) |
| Focus note in running app | Yes (`open_note`, reports `app_not_running` offline) | Yes (`note open`) |
| Live GUI reload notifications | Built-in IPC (disable with `--no-notify`) | Built-in IPC (disable with `--no-notify`) |
| Shared JSON error envelope + `retryable` | Yes (`isError: true` content) | Yes (stderr JSON + exit codes `0`–`6`) |

A link starts at one note and leads to another. There are two kinds, and `origin` says which one it is:

- `stored`: kept next to the text of the note. `link_notes` / `link add` make these, and they can have a label of at most 32 characters.
- `text`: in the text itself, as `[[Title]]`, `[[Title|other words]]` or `[words](floret://note/<id>)`. Only an edit of the text makes or removes them. If one stays after `unlink_notes` / `link remove`, the answer says so with `linked_in_text`.

A title in brackets means the note with that title. If several have it, the one in the same category counts, and if that is not clear either, the link leads nowhere: use the `floret://note/<id>` form, which also survives a new title. Links to deleted notes are kept, in case the note comes back from the trash, but not listed.

---

## 6. Shared Error Codes

Both front ends emit `{"error": {"code": "...", "message": "...", "retryable": bool, ...}}`:

| Code | `retryable` | `floret-cli` Exit | Meaning |
| --- | :---: | :---: | --- |
| `io` | `false` | `1` | Filesystem, JSON, or platform directory failure; with `moved_to`, the library moved away from the folder in use |
| `usage` / `invalid_input` / `read_only` | `false` | `2` | Bad flags, invalid input, oversized body, or `--read-only` |
| `not_found` / `ambiguous` | `false` | `3` | Missing note/category or ambiguous prefix (includes `candidates`) |
| `conflict` | `false` | `4` | `if_unmodified_since` guard failed (includes stored `updated_at`), or `floret-cli setup` would have to replace a file or MCP entry that is not Floret's |
| `busy` | `true` | `5` | Data folder temporarily locked or migrating (CLI: also just moved); retry with backoff |
| `app_not_running` | `false` | `6` | Live Floret desktop instance is not running or not reachable |
