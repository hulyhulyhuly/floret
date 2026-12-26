---
name: floret-notes
description: Read, search, create, update, append, organize, and manage local Floret Markdown sticky notes and desktop tiles safely using either MCP (`floret-cli mcp`) or `floret-cli --json`. Use when the user asks to work with their Floret notes, checklists, categories, or desktop tiles.
---

# Floret Notes Agent Skill

Work safely on a local Floret Markdown notes library using either the **MCP server (`floret-cli mcp [--read-only]`)** or the **CLI (`floret-cli --json`)**. Both operate directly on the same plain-file storage (`notes/<uuid>.md` + `meta/<uuid>.json`) under `FsNoteStore`'s cross-process advisory lock and notify a running Floret desktop app over local IPC.

## 1. Choosing MCP vs CLI

- **Prefer MCP (`floret-cli mcp`)** when an MCP connection is available: structured JSON schemas, single stdio process, live GUI notifications (disable with `--no-notify`), no shell quoting issues, and read-only enforcement via `--read-only`.
- **Use `floret-cli --json`** when working in a shell without MCP, or when you need CLI-only features:
  - Markdown checkbox operations (`task list`, `task toggle`)
  - Category lifecycle management (`category create`, `category rename`, `category delete`)
  - Reading bodies from files or stdin (`--body-file`, `--stdin`)
  - Earlier texts of a note (`note history`, `note restore`)

- **If there is no MCP connection yet** and the user wants one, `floret-cli setup mcp add` registers the server with Claude Code, Codex CLI and Gemini CLI (`--client <NAME>` limits it to one). It changes the settings of those tools, so ask first. The tools only see it in a new session. For other clients, `floret-cli setup mcp config` prints the JSON.
- **If `floret-cli` is not found**, it is not on the `PATH`. It comes with the app: `%LOCALAPPDATA%\Programs\Floret\floret-cli.exe` (Windows), `/Applications/Floret.app/Contents/MacOS/floret-cli` (macOS) or `~/.local/bin/floret-cli` (Linux), unless the user chose another folder. Use the full path, or offer to run its `setup path add`.

Always pass `--json` to `floret-cli` so stdout and stderr are machine-readable and match the MCP server's JSON shapes field for field.

## 2. Mandatory Safety Rules

Follow these rules on every mutating operation:

1. **Read before modifying, and always guard with `if_unmodified_since`.**
   - Fetch the note first (`get_note` / `floret-cli note get <ID> --json`) and capture its exact `updated_at` RFC 3339 timestamp.
   - Pass that timestamp as `if_unmodified_since` (`--if-unmodified-since` on CLI) on `update_note`, `append_note`, `delete_note`, and `task toggle`.
2. **Handle conflicts by merging, never by blindly overwriting.**
   - On `conflict` (MCP `isError: true` with `error.code == "conflict"`, or CLI exit code `4`), the user or another tool edited the note after you read it. The error includes the current `updated_at`.
   - Re-read the note, inspect what changed, merge your change with the latest body, and retry using the new `updated_at`.
3. **Prefer `append_note` over `update_note` for additions.**
   - When adding log entries, meeting bullets, or new tasks, use `append_note` (`floret-cli note append`) so existing content cannot be accidentally dropped.
4. **Never permanently delete notes without explicit user confirmation.**
   - Both MCP `delete_note` and `floret-cli note delete` move notes to the OS trash by default (recoverable).
   - `floret-cli note delete --permanent` is irreversible, requires a **full note UUID** (any standard spelling; short prefixes are rejected), and must only be run when the user explicitly requests permanent deletion.
5. **Respect `retryable` errors.**
   - If `error.retryable == true` (`code == "busy"`, CLI exit code `5`), wait briefly (100–500 ms with backoff) and retry up to 3 times.
   - An error carrying `moved_to` with `retryable: false` means the library was moved away from the folder in use. Do not retry: tell the user where it went, so the server can be restarted or `--data-dir` changed.
6. **Isolate tests and scratchpads with `FLORET_HOME`.**
   - Never create test notes in the user's real library. Set `FLORET_HOME=/path/to/sandbox` (or pass `--home <PATH>` / `--data-dir <PATH>`).
   - With `FLORET_HOME` set only for the agent, change notifications still reach the app serving the default library: add `--no-notify`.
7. **Remember timestamp semantics.**
   - Only `title` and `body` edits advance `updated_at`. Changing `category`, `color`, `pinned`, `tile_open`, or links preserves `updated_at`.

## 3. Note IDs, Colors, Categories, and Layers

- **IDs**: Full UUIDv7 (e.g. `0193a4b2-c3d4-7e5f-8a6b-1c2d3e4f5a6b`) or any unique hex prefix of at least 4 hex digits (hyphenated or hyphen-free). On `ambiguous`, inspect `error.candidates` and use a longer prefix or full UUID.
- **Colors**: `yellow`, `green`, `blue`, `pink`, `purple`, `gray`, `orange`, `teal`, `indigo`, `red`, `brown`, `white`, or any other as a code such as `#7c3aed` (quote it in a shell). Users can make colors of their own, so expect codes in results.
- **Categories**: Pass `""` (empty string) to clear a note's category or filter for uncategorized notes (`--uncategorized` in `floret-cli note list`). Category names are at most 64 characters and cannot contain path separators, `..`, or control characters.
- **Tile layers**: `normal`, `always-on-top`, `desktop`.
- **Links**: A link starts at one note and leads to another. Its `direction` is seen from the note you ask about: `outgoing`, `incoming`, or `both`. Its `origin` is `stored` (made with `link_notes` / `link add`, next to the text) or `text` (written in the Markdown as `[[Title]]`, `[[Title|other words]]` or `[words](floret://note/<ID>)`). A label is one line of at most 32 characters, for stored links only; adding a link again without a label keeps the label, and `""` removes it. Removing a link leaves one that goes the other way, and one in the text: then `linked_in_text` is `true`, and only an edit of the body removes it. In a body, prefer `floret://note/<ID>`: a title can change, and several notes can have the same one.
- **Size limit**: Note bodies, titles, and appended text are capped at 16 MiB (`16,777,216` bytes); so is the body that results from an append.

### Search syntax

`search_notes` `query`, `list_notes` `search`, `floret-cli note search` and `note list --search` share one structured query language. Every clause must match (case-insensitive):

| Clause | Matches |
| --- | --- |
| `word`, `"quoted phrase"` | Text in the title, body or category |
| `-clause` | Notes that do **not** match it (`-draft`, `-"old plan"`, `-#tag`, `-is:pinned`) |
| `#tag`, `tag:x` | A tag in the Markdown (`#x` in prose or front matter `tags:`) |
| `color:gray`, `color:#7c3aed` | Note color |
| `is:pinned`, `is:tile` | Pinned notes, open desktop tiles |
| `has:todo`, `has:open`, `has:done` | Any task item, an unchecked one, a checked one |
| `has:links`, `links:<ID>` | Linked with any other note; linked with this one (either direction) |
| `cat:x`, `category:"my x"` | Exact category (`cat:""` is uncategorized) |

To search for text that looks like an operator, quote it: `-v` returns every note **without** `v`, while `"-v"` finds the text `-v`. In a shell, the quotes must reach the program: `floret-cli --json note search '"-v"'` (PowerShell 7.3+ and POSIX shells).

## 4. `floret-cli mcp` Tools & Resources

Launch the stdio MCP server with `floret-cli [--home <PATH>] [--data-dir <PATH>] [--no-notify] mcp [--read-only]`.

### Read-Only Tools (always available, including under `--read-only`)

| Tool | Purpose | Key Arguments |
| --- | --- | --- |
| `get_info` | Library paths, Floret version, counts, `read_only` flag | *(none)* |
| `list_notes` | List note summaries in sidebar order (pinned first, newest edited) | `category?`, `color?`, `pinned?`, `tile_open?`, `search?`, `limit?` |
| `search_notes` | Structured search (see Search syntax above) | `query` (required), `category?`, `limit?` |
| `get_note` | Read full note including Markdown `body` and `updated_at` | `id` (required) |
| `list_categories` | List all categories with note counts + `uncategorized_count` | *(none)* |
| `list_links` | List the notes linked with a note, with `direction`, `origin` and `label` | `id` (required) |

### Mutating & Desktop Tools (omitted when started with `--read-only`)

| Tool | Purpose | Key Arguments |
| --- | --- | --- |
| `create_note` | Create a new Markdown note (creates category if new) | `body` (required), `title?`, `category?`, `color?`, `pinned?`, `open_tile?` |
| `update_note` | Patch title, body, category, color, or pin state | `id` (required), at least one of `body`, `title`, `category`, `color`, `pinned`; `if_unmodified_since?` |
| `append_note` | Append text with separator (default `"\n"`, avoided if already present) | `id` (required), `text` (required), `separator?`, `if_unmodified_since?` |
| `delete_note` | Move note to OS trash (recoverable) | `id` (required), `if_unmodified_since?` |
| `open_tile` | Open note as desktop tile, optionally setting window layer | `id` (required), `layer?` |
| `close_tile` | Close note's desktop tile | `id` (required) |
| `link_notes` | Link a note to another one, or change the label of that link | `id` (required), `target_id` (required), `label?` |
| `unlink_notes` | Remove the stored link from a note to another one | `id` (required), `target_id` (required) |
| `open_note` | Select note in running Floret app (`app_not_running` if unreachable) | `id` (required) |

### MCP Resources

| URI | MIME Type | Contents |
| --- | --- | --- |
| `floret://notes` | `application/json` | Full `NoteList` index (`notes`, `total`) in sidebar order |
| `floret://notes/{id}` | `text/markdown` | Verbatim Markdown body of one note (full UUID or unique prefix) |

## 5. `floret-cli` Quick Reference

Global flags (valid before or after subcommands): `--json`, `--home <PATH>`, `--data-dir <PATH>`, `--no-notify`.

```sh
# Library info & discovery
floret-cli --json info
floret-cli --json note list [--category <NAME> | --uncategorized] [--pinned] [--color <COLOR>] [--tile-open] [--search <QUERY>] [--limit <N>]
floret-cli --json note search "<QUERY>" [--category <NAME>] [--limit <N>]
floret-cli --json note get <ID>
floret-cli note get <ID> --body-only

# Create, update, append, delete
# Multi-line bodies: pipe them in (POSIX shells; "\n" inside --body stays a literal backslash-n).
# In other shells, write the text to a UTF-8 file and use --body-file.
floret-cli --json note create --title "Title" --stdin [--category <NAME>] [--color <COLOR>] [--pinned] [--open-tile] <<'EOF'
# Heading

Body
EOF
floret-cli --json note create --body-file ./draft.md
floret-cli --json note update <ID> --body "New body" --if-unmodified-since "<UPDATED_AT>"
floret-cli --json note update <ID> --clear-title --pin --color blue
floret-cli --json note append <ID> "- [ ] Follow up" [--separator "\n"] --if-unmodified-since "<UPDATED_AT>"
floret-cli --json note delete <ID> --if-unmodified-since "<UPDATED_AT>"
floret-cli --json note delete <FULL_UUID> --permanent   # Irreversible; full UUID required; ask user first
floret-cli --json note open <ID>

# Earlier texts of a note, newest first; <VERSION> is a listed `saved_at`
floret-cli --json note history <ID>
floret-cli note history <ID> <VERSION>
floret-cli --json note restore <ID> <VERSION> --if-unmodified-since "<UPDATED_AT>"

# Markdown task checkboxes (0-based document order, preserves formatting & CRLF)
floret-cli --json task list <ID>
floret-cli --json task toggle <ID> <INDEX> --if-unmodified-since "<UPDATED_AT>"

# Categories & desktop tiles
floret-cli --json category list
floret-cli --json category create <NAME>
floret-cli --json category rename <OLD> <NEW>
floret-cli --json category delete <NAME>
floret-cli --json tile list
floret-cli --json tile open <ID> [--layer normal|always-on-top|desktop]
floret-cli --json tile close <ID>

# Links between notes
floret-cli --json link list <ID>
floret-cli --json link add <ID> <TARGET> [--label <TEXT>]
floret-cli --json link remove <ID> <TARGET>

# MCP stdio server
floret-cli mcp
floret-cli mcp --read-only
floret-cli --home <PATH> --no-notify mcp
```

## 6. Error Contract & Exit Codes

Both `floret-cli mcp` (`isError: true` text body) and `floret-cli --json` (stderr) use the same error envelope:

```json
{
  "error": {
    "code": "conflict",
    "message": "note <uuid> was edited at <stored>, after <expected>; read it again and retry",
    "retryable": false,
    "updated_at": "2026-02-01T10:00:00.500Z"
  }
}
```

| `floret-cli` Exit Code | `error.code` | `retryable` | Recovery Action |
| :---: | --- | :---: | --- |
| `0` | — | — | Success |
| `1` | `io` | `false` | Check paths, permissions, or disk health; with `moved_to`, restart the server or change `--data-dir` |
| `2` | `usage`, `invalid_input`, `read_only` | `false` | Fix arguments, category name, size limit, or writable mode |
| `3` | `not_found`, `ambiguous` | `false` | Re-list notes or disambiguate using `error.candidates` |
| `4` | `conflict` | `false` | Re-read note, merge concurrent edits, retry with new `updated_at` |
| `5` | `busy` | `true` | Sleep briefly (100–500 ms) and retry |
| `6` | `app_not_running` | `false` | Inform user that Floret desktop app is not running |

## 7. Standard Safe Workflows

### Safe Edit (Read -> Modify -> Save)

1. Search or list notes (`search_notes` / `floret-cli --json note search`) to locate the target `id`.
2. Read the note (`get_note` / `floret-cli --json note get <ID>`) and record `updated_at` and `body`.
3. Compute the updated Markdown preserving unrelated sections and formatting.
4. Save with `update_note` (passing `if_unmodified_since: updated_at`) or `append_note` if only adding text.
5. If `conflict` is returned, repeat from step 2 and merge both sets of edits.

### Ticking a Checklist Item (CLI)

1. Run `floret-cli --json note get <ID>` for `updated_at` and `floret-cli --json task list <ID>` for the 0-based task `index`.
2. Run `floret-cli --json task toggle <ID> <INDEX> --if-unmodified-since "<UPDATED_AT>"`.
3. Only the single `[ ]` / `[x]` byte changes; surrounding Markdown and line endings stay untouched.
