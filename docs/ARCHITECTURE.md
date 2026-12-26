# Floret architecture

This document describes how Floret is put together: the crate boundaries,
the on-disk format and its write protocol, how OS integration reaches the
GPUI event loop, and where the system is designed to grow. It is written for
contributors. For using Floret, see the [README](../README.md).

## Goals that shape the design

1. **Native, no WebView.** All UI is GPUI through `gpui-kit` 1.0.0. Markdown
   is parsed by markdown-rs and rendered by `gpui-component`'s `TextView`,
   not by an HTML engine.
2. **Local-first, plain files.** The note library is a folder of Markdown
   files and JSON sidecars. You can inspect and back it up with ordinary
   tools, and the app needs no server or database.
3. **Headless testability.** Every rule that does not need a window lives in
   GPUI-free code, so `cargo test --workspace` runs on a headless CI runner
   with no display server.
4. **No `#[cfg(target_os)]` in the app.** Per-OS behavior sits behind small,
   identical-everywhere contracts in `floret-platform` and, for replacing an
   installed copy, in `floret-update`.

## Workspace layout

```text
floret/
├── Cargo.toml              workspace, shared dependency versions, lints, profiles
├── rust-toolchain.toml     stable + rustfmt + clippy
├── .cargo/config.toml      the alias `cargo xtask`
├── crates/
│   ├── floret-core/        lib: domain model, storage, config, i18n, search, Markdown helpers
│   ├── floret-platform/    lib: tray, hotkeys, autostart, single instance, file watcher, window hints, PATH, AI tools
│   │   └── tests/          single-instance and file-watcher tests against the real OS, and stand-ins for AI tools
│   ├── floret-update/      lib: finds, checks and installs new releases
│   ├── floret-cli/         bin `floret-cli`: GUI-free CLI for scripts and AI agents
│   │   └── tests/          end-to-end binary tests (JSON, exit codes, optimistic locks, IPC, MCP, setup)
│   ├── floret-mcp/         lib: GUI-free stdio MCP server, run by `floret-cli mcp`
│   └── floret-app/         bin `floret`: GPUI application
├── xtask/                  bin: `cargo xtask`, packages and installing from source
├── packaging/              the Windows installer and the Linux install script
├── docs/
│   ├── AGENT_GUIDE.md      MCP client setup and the CLI / MCP capability matrix
│   ├── ARCHITECTURE.md     this file
│   └── RELEASING.md        how a release is made
└── skills/
    └── floret-notes/       Agent Skill for working with a library through CLI or MCP
```

## Dependency graph

```mermaid
flowchart TD
    app["floret-app<br/>bin: floret"]
    cli["floret-cli<br/>bin: floret-cli"]
    mcp["floret-mcp<br/>stdio MCP server"]
    core["floret-core<br/>GUI-free domain, storage, i18n"]
    platform["floret-platform<br/>OS integration boundary"]
    update["floret-update<br/>updates from GitHub releases"]
    xtask["xtask<br/>cargo xtask"]

    kit["gpui-kit 1.0.0<br/>GPUI + gpui-component + Lucide assets"]
    md["markdown<br/>markdown-rs mdast parser"]
    appio["rfd · arboard · image"]
    clap["clap"]
    persist["serde · serde_json · uuid · chrono<br/>tempfile · trash · dirs"]
    osapi["tray-icon (ksni on Linux) · global-hotkey · notify<br/>raw-window-handle · windows-sys · objc2"]
    net["ureq · rustls · ring · semver<br/>zip (Windows) · tar · flate2"]

    app --> core
    app --> platform
    app --> update
    app --> kit
    app --> md
    app --> appio
    cli --> core
    cli --> platform
    cli --> clap
    cli --> mcp
    mcp --> core
    core --> md
    core --> persist
    platform --> osapi
    update --> net
    xtask --> update
```

The same `markdown` crate appears under both `floret-core` and `gpui-kit`
(through `gpui-component`). This is deliberate: Floret derives titles,
excerpts, word counts and task indices with the parser the renderer uses, so
the two can never disagree about what a note contains, and the crate is
compiled only once.

### Boundary rules

| Rule | Why | Enforced by |
| --- | --- | --- |
| `floret-core` depends on neither GPUI nor any OS-integration crate. | Keeps the domain logic unit-testable without a window system. | `crates/floret-core/Cargo.toml` |
| `floret-platform` does not depend on `floret-core`, and `floret-core` does not depend on `floret-platform`. | Either can change without touching the other. Shared concepts cross the boundary as plain data: hotkeys are accelerator strings such as `CmdOrCtrl+Alt+N`, and locales are raw BCP-47 tags. | Both `Cargo.toml` files |
| `floret-update` depends on no other crate of the workspace. | Updates are tested without the app, and `xtask` can write the manifest with the types that read it. | `crates/floret-update/Cargo.toml` |
| Only `floret-app` depends on GPUI. | Rendering and windowing concerns stay out of the libraries. | `crates/floret-app/Cargo.toml` |
| `floret-app` has no OS-specific `#[cfg]` code paths. | Platform differences surface as capability values, never as forks in UI code. | `floret_platform::window_ext::WindowCapabilities` and friends |
| `floret-platform` refuses to compile for unsupported targets. | Anything other than Windows, macOS or Linux fails at compile time. | `compile_error!` in `floret-platform/src/lib.rs` |
| The app reaches GPUI only through `gpui-kit`. | One facade over GPUI, `gpui-component` and assets. | `extern crate gpui_kit as gpui;` in `main.rs` |

## `floret-core`: the GUI-free domain

| Module | Responsibility |
| --- | --- |
| `model` | `NoteId` (UUIDv7, so ids sort by creation time), `Note`, `NoteColor` (one of twelve ready-made paper colors, stored by name, or any other, stored as `#rrggbb`), `NoteKind` (`Sticky` / `Tile`), `ViewMode` (`Edit` / `Split` / `Preview`), `NoteGeometry` (sanitized so NaN or negative sizes never reach disk), `CategoryName`, `search_notes` and `display_order`. |
| `storage` | `AppDirs` (platform folders, or everything under one root), the `NoteStore` trait, `InMemoryNoteStore` for tests, `FsNoteStore` (production), `write_atomic`, `remove_file` with `DeleteMode::{Trash, Permanent}`, and `migrate_data_dir`. |
| `config` | `AppConfig` persisted as JSON. Every field is `#[serde(default)]`, so older files keep loading. `schema_version` tracks the format. Values are clamped (`sanitized`) on load, and fields are read one by one, so an invalid value resets only itself (the GUI backs the file up first). A file that is not a JSON object, or a non-string `data_dir_override`, is an error, never a silent reset. |
| `search` | `SearchQuery` (the search syntax shared by the sidebar, the CLI and the MCP server), `extract_tags` and `collect_tags` for inline `#tag` and front matter `tags:`, and `toggle_tag_in_query`. |
| `fuzzy` | `fuzzy_score`, the dependency-free subsequence matcher behind the command palette. |
| `links` | Links between notes, of which there are two kinds. `NoteLink` is metadata, stored with the note it starts at: no `updated_at`, no history. The others are in the text (`links::text`): `[[Title]]`, `[[Title\|words]]` and Markdown links to `floret://note/<id>`, read from the syntax tree so that code is left alone. `LinkGraph` has both kinds for all notes, in both directions and without the notes that are gone. It reads only texts that have changed, and says what a title means: a note with the same category wins if several have it, and otherwise the link leads nowhere. |
| `url` | Percent-encoding and decoding, for links to notes and for the paths of images. |
| `markdown` | `parse_options()` (GFM plus front matter), `derive_title`, `excerpt`, `word_count` (CJK-aware), `list_tasks`, `task_progress`, `toggle_task_checkbox` (a byte-exact edit), `extract_local_images`, and the `format` submodule behind the editor toolbar (`apply_format`, `FormatAction`). |
| `i18n` | `Locale` (`en`, `zh-TW`, `zh-CN`) and `TextKey`, a compile-time translation table in which every key must name all three translations or the crate does not build. Tags match `gpui-component`'s own locale keys. |
| `error` | `CoreError`, which carries the offending path for every I/O and JSON failure. |

### On-disk layout

`FsNoteStore` owns one data directory:

```text
<data dir>/
├── notes/<uuid>.md       Markdown body only, readable by any editor
├── meta/<uuid>.json      sidecar: kind, color, geometry, always_on_top, category,
│                         pinned, tile_open, shaded, title_override, links,
│                         created_at, updated_at, body_hash, schema_version
├── images/<uuid>.<ext>   pasted or imported images (png, jpg, jpeg, webp, gif, svg)
├── history/<uuid>.jsonl  earlier texts of a note, one JSON object per line
├── categories.json       category names, so empty categories persist
└── .seeded               first-run marker: the welcome note was handled
```

Notes reference images as `images/<file>`, relative to the data directory,
so a library can be moved or migrated without rewriting any note.

### Atomic write protocol

Every file write goes through `storage::write_atomic`:

1. Create a temp file named `.floret-*.tmp` **in the destination directory**,
   so the final rename never crosses a filesystem boundary.
2. Write all bytes, then `fsync` the file (`File::sync_all`).
3. Atomically rename it over the destination (`tempfile`'s `persist`).
   Readers see the old content or the new content, never a torn file.
4. On Unix, also sync the directory so that the new directory entry survives
   a power loss. This is best effort: some network and FUSE filesystems refuse
   it, and Windows has no portable equivalent.

On Unix, new files are private to the user (`0600`), and a replaced file keeps
the permissions it had.

Around that primitive, `FsNoteStore` adds:

- **Body before sidecar.** A crash between the two writes leaves a note with
  stale or missing metadata, never an orphaned sidecar without its body.
- **Skip unchanged writes.** Identical content is not rewritten, which keeps
  file timestamps and sync tools quiet.
- **Self-healing reads.** A missing sidecar is synthesized from file times. In
  a damaged one only the fields that do not fit fall back to defaults; one that
  is not JSON at all is kept as `meta/<uuid>.json.corrupt` when the note is next
  saved. Other I/O errors propagate, so a transient failure never causes the
  next save to overwrite real metadata with defaults.
- **Nothing unknown is deleted.** Sidecars and settings are rewritten as a
  whole, but fields that this version does not know stay in the file, so an
  older `floret-cli` on a synced library or a downgrade cannot delete what a
  newer version stored.
- **External edits are noticed.** The sidecar stores a hash of the body its
  `updated_at` belongs to. If the note file holds something else, another
  program wrote it, and the note loads with a later `updated_at` (the file's
  modification time, but always past the stored one). Sidecars written before
  `body_hash` existed gain this with their next save.
- **Unreadable is not deleted.** `list_all` reports notes that exist but cannot
  be read (another encoding, a file lock) apart from the readable ones. The GUI
  keeps showing them as last seen, and the CLI and MCP server fail with the
  reason instead of "not found".
- **Crash leftovers are swept.** Temp files older than one hour are removed
  when the store opens. Younger ones may belong to an in-flight write and are
  left alone.
- **Bounded reads.** Imported text files and stored or previewed images have
  hard size caps, enforced on the bytes actually read. A stray multi-gigabyte
  file or an endless device file fails with `CoreError::TooLarge` instead of
  exhausting memory.
- **In-process and cross-process serialization.** An in-process `RwLock`
  layered with a cross-process advisory file lock on `<data dir>/.floret.lock`
  (shared locks for reads, exclusive locks for writes) serializes mutations
  across both threads and processes (`floret` and `floret-cli`), so
  read-modify-write cycles (categories, optimistic concurrency updates, image
  clean-up) cannot interleave. `.floret.lock` holds no data and is ignored by
  migration.
- **Conservative image clean-up.** `clean_unused_images` moves images that no
  note references to the OS trash, and never touches images written during the
  current session, because the note that references a just-pasted image may
  not be saved yet. A note it cannot read or decode stops the whole run, and
  images that only an earlier version of a note uses are kept.
- **Version history.** Whenever a save replaces a note's body, the store first
  adds the old text to `history/<uuid>.jsonl`, whoever wrote it. The newest 50
  versions are kept, up to 4 MiB per note, and the newest one always. Three
  rules make this useful rather than complete:
  - A store can be opened with an interval (`with_history_interval`) that thins
    out its *own* consecutive saves, so autosave does not fill the history with
    half-typed words. The GUI uses 10 minutes; the CLI and MCP server keep
    every edit. A text written by anyone else is always kept, and so is the
    text a restore replaces.
  - Keeping a version is best effort: a history that cannot be written is
    logged and never blocks an edit. A damaged line costs one version.
  - Deleting a note deletes its history at once, also when the note goes to the
    trash. Text removed for good must not live on in a hidden file.
  Edits by other programs bypass the store, so the text *they* replace is lost.
- **Safe migration.** `migrate_data_dir` copies `notes/`, `meta/`, `images/`,
  `history/`, `categories.json` and `.seeded`, flushes every file to disk (the source is
  marked as moved right afterwards) and verifies it byte for byte. It
  refuses to copy into the source or one of its subdirectories, or into a
  folder that already holds Floret data. It rolls back on failure and never
  modifies the source (see [Cross-process concurrency](#cross-process-concurrency)
  for how concurrent writers are fenced during a move).

## Cross-process concurrency

`floret` and any number of `floret-cli` processes, MCP servers included, may use
one data folder at the same time. There is no server: each process opens its own
`FsNoteStore`, and the rules below keep the files consistent.

### Invariants

1. **Two locks, one order.** Every store operation takes the store's
   in-process `RwLock`, then the advisory lock on `<data dir>/.floret.lock`
   (shared for reads, exclusive for writes), and releases them in reverse.
   No operation takes either lock twice, and nothing runs under them except
   the pure `change` / `check` closure of `FsNoteStore::update_note`,
   `FsNoteStore::delete_if` and `FsNoteStore::restore_version`, which must not call back into the store (the
   `RwLock` is not reentrant). There is no lock-order cycle, so no deadlock
   within or across processes.
2. **Bounded waits.** A conflicting holder is waited for at most
   `DATA_DIR_LOCK_TIMEOUT` (10 s); then the operation fails with
   `CoreError::DataDirLocked` and changes nothing (`floret-cli` and the MCP
   server report `busy` with `retryable: true`; the CLI exits with `5`). Locks
   are held for milliseconds, so only a stopped or hung process triggers this.
3. **Read-modify-write on disk, never on a cache.** `update_note`, `delete_if`,
   category operations and image clean-up re-read the files after taking the
   exclusive lock. The GUI's `NoteLibrary::modify` applies each field-level
   change (color, pin, category, title, tile flag, layer, geometry, task
   toggle, body) to the stored note, so a change another process made since
   the last reload is kept and a note it deleted is never resurrected. A task
   toggle is dropped if the stored body differs from the text that was
   clicked, because its index may name another task there.
4. **Atomic files.** `write_atomic` (temp file, fsync, rename; body before
   sidecar) means readers in any process see a complete old or new version.
5. **Notifications are hints; the disk is the truth.** After a successful
   write, `floret-cli` and the MCP server send a best-effort
   `InstanceMessage` (`reload`, `open_tile`, `close_tile`, `focus_note`).
   `gui_notified: true` means delivered, not processed. A GUI that misses a
   notification shows stale data until its next reload, but invariant 3 keeps
   it from overwriting newer data. Consecutive IPC notifications arriving in
   the same 50 ms pump tick are coalesced into a single disk reload.
6. **The CLI and MCP server never join the election.**
   `notify_running_primary` only connects to the primary's socket or pipe: it
   returns `false` at once when nothing listens and gives up after
   `DEFAULT_NOTIFY_TIMEOUT` (3 s).
7. **A moving library refuses writers.** While the GUI copies the data
   folder it is read-only in-process and holds a shared `WriterHold` lock on
   the source, so writers elsewhere wait and then fail with `busy`. Once the
   new folder is in use, the old one gets a `.floret-moved` marker naming the
   new location, and every later operation on it fails with `DataDirMoved`.
   A caller that takes the folder from the settings finds the new one by
   trying again: `floret-cli mcp` does so by itself, any other command reports
   `busy` (exit `5`, `retryable: true`). One started with `--data-dir` would only
   find the old folder again, and an MCP server started with `--home` does not
   read the settings again; both get a non-retryable `io` error with `moved_to`
   instead.
8. **Tile flags are edge-triggered.** A reload opens or closes tiles only
   for notes whose `tile_open` changed since the previous snapshot, so tiles
   hidden with "hide notes" stay hidden.

### Known limitations

- **Body edits are last-writer-wins against an editor with unsaved text.**
  The editor's next save replaces a concurrent body change made elsewhere.
  `--if-unmodified-since` (`if_unmodified_since` in MCP) only protects a write
  from changes made before it, not from a later GUI save.
- **`updated_at` tracks content only.** Category, color, pin, tile and
  geometry changes leave it unchanged, so `--if-unmodified-since` detects
  body and title edits only (body edits by other programs included);
  invariant 3 keeps concurrent metadata edits from clobbering each other.
- **Deleting a note elsewhere discards unsaved text in its open editor.**
- **Best-effort file watching.** `floret-platform::watcher::DataDirWatcher`
  watches `notes/*.md`, `meta/*.json` and `categories.json` (debounced at 250
  ms, but never held back for more than 2 s by continuing writes, and
  re-established if the data folder is removed or replaced) so edits made by
  external editors, Git, Syncthing, or `floret-cli --no-notify` appear
  automatically without disrupting dirty editors (`NoteLibrary::reload` skips
  UI notifications when the disk state matches the cache, suppressing churn
  from Floret's own writes). On filesystems or environments where OS file
  watching is unavailable (such as some network mounts), IPC notifications and
  restarts still serve as fallback.
- **Advisory locking only.** Other tools ignore `.floret.lock`. Where it
  cannot be created or the filesystem cannot lock (some network mounts),
  Floret logs one warning and runs without cross-process exclusion.
- **Image clean-up protects only its own process's pastes** (`session_images`
  is per process). It exists only in the GUI today; a clean-up in another
  process would need a cross-process grace period.
- **The UI thread can wait up to `DATA_DIR_LOCK_TIMEOUT`** behind a stopped
  process that holds the lock.

## `floret-platform`: the OS integration boundary

Each module exposes the same public types on every OS and gates only its
implementation.

| Module | Windows | macOS | Linux |
| --- | --- | --- | --- |
| `ai_clients` | Runs the command line of Claude Code, Codex CLI and Gemini CLI to register `floret-cli mcp` | Same | Same |
| `autostart` | Value under `HKCU\Software\Microsoft\Windows\CurrentVersion\Run` | `~/Library/LaunchAgents/<label>.plist` launchd job | `$XDG_CONFIG_HOME/autostart/<app_id>.desktop` |
| `command_line` | The folder of `floret-cli` as an entry of the user's `Path` (`HKCU\Environment`), then `WM_SETTINGCHANGE` | A symbolic link in a folder on the `PATH` | Same as macOS |
| `console` | `AttachConsole(ATTACH_PARENT_PROCESS)` right before CLI output, when the process has no usable stdout (a redirected stderr is kept). A GUI-subsystem release build can then still print `--help` and `--version` to the terminal that launched it. | No-op: the process inherits its terminal | No-op |
| `environment` | `PATH` of the process, for the app also with what the registry has added since; finds and runs programs without a window | `PATH` of the login shell; finds and runs programs without a terminal | Same as macOS |
| `hotkey` | `global-hotkey` (`RegisterHotKey`) | `global-hotkey` (Carbon hotkeys) | `global-hotkey` with X11 key grabs. Under Wayland it works only for XWayland-focused windows. |
| `locale` | `GetUserPreferredUILanguages`, then `GetUserDefaultLocaleName`, then POSIX variables | POSIX variables if a terminal set them, else `NSLocale.preferredLanguages` | The `LANGUAGE` list, then the first set of `LC_ALL`, `LC_MESSAGES` and `LANG`; nothing if that one is `C`, `POSIX` or unset |
| `placement` | Where windows are (`DWMWA_EXTENDED_FRAME_BOUNDS`, without the invisible borders; physical pixels) and moving them (`SetWindowPos`), which GPUI does not do. The geometry itself is in pure functions: `beside` for gathering, `snapped` for lining up | `NSWindow.frame` and `setFrameTopLeftPoint`, turned around to count from the top; points | Unsupported: Wayland tells no program where its windows are |
| `registry` | The few registry calls behind `autostart` and `command_line`; private to the crate | Not compiled | Not compiled |
| `reopen` | No-op: a second start goes through `single_instance` | Makes GPUI's `on_reopen` (Dock icon clicked, app opened again from Finder) also fire while a tile is visible, by wrapping `applicationShouldHandleReopen:hasVisibleWindows:` of its app delegate | No-op, as on Windows |
| `single_instance` | Session-local named mutex (`Local\<key>`) elects the primary; messages travel over a named pipe whose name carries the session id | `flock` on `<dir>/<key>.lock` elects the primary; messages travel over a Unix socket `<dir>/<key>.sock` | Same as macOS, with `<dir>` = `$XDG_RUNTIME_DIR` or the temp dir |
| `tray` | Notification-area icon | Menu-bar status item | StatusNotifierItem over D-Bus through tray-icon's `ksni` backend (pure Rust, no GTK main loop needed); `zbus` asks whether a host shows it |
| `watcher` | `notify` (`ReadDirectoryChangesW`), 250 ms debounce over `notes/*.md`, `meta/*.json` and `categories.json` | `notify` (`macos_fsevent` via pure-Rust `objc2`), same filter & debounce | `notify` (`inotify`, `EventKindMask::CORE`), same filter & debounce |
| `window_ext` | `SetWindowPos` with `HWND_TOPMOST` / `HWND_NOTOPMOST` / `HWND_BOTTOM`, `WS_EX_TOOLWINDOW` to skip the taskbar, `WS_EX_TRANSPARENT \| WS_EX_LAYERED` for click-through | Window level (normal, floating, or just above Finder's desktop icons so tiles stay clickable), `ignoresMouseEvents`, and collection behavior (desktop tiles join all Spaces and stay put in Mission Control) | Only the default hints are accepted. Every other hint returns `PlatformError::Unsupported`. |

Notes on the less obvious parts:

- **Threading.** Tray and hotkey handles must be created on the main thread
  *after* the GPUI event loop is running. macOS enforces this, and Windows
  requires the creating thread to pump messages, which GPUI's main thread does.
- **Events flow through channels, not callbacks.** `tray-icon` and
  `global-hotkey` deliver events on process-global channels, and the
  single-instance listener uses an `mpsc` channel. `floret-platform` exposes
  non-blocking drains (`poll_menu_commands`, `poll_tray_clicks`,
  `poll_hotkey_events`), so nothing ever calls into GPUI from a foreign thread.
- **A tray icon is not necessarily visible.** The `ksni` backend creates one
  even when no StatusNotifierItem host exists (stock GNOME), so
  `tray::host_available` asks the session bus whether
  `org.kde.StatusNotifierWatcher` is owned and has a registered host. It is
  asked when needed, cached for a second and bounded to 200 ms, and no answer
  means no tray. A `--hidden` start waits up to 15 seconds for a host, since a
  panel may start after Floret at login.
- **Tray icon contrast.** The tray variant follows the surface the icon sits
  on (`tray::surface_is_dark`), not Floret's theme: `SystemUsesLightTheme` on
  Windows, the system appearance on macOS, a dark bar on GNOME.
- **Autostart repair keeps the user's switch.** Startup only calls
  `Autostart::refresh`, which updates the command and leaves an entry disabled
  by Task Manager (`StartupApproved\Run`) or a desktop tool (`Hidden`,
  `X-GNOME-Autostart-enabled`) disabled. Only the Settings toggle re-enables.
- **What `command_line` changes.** On Windows, one entry of the user's `Path`
  value; on macOS and Linux, one symbolic link named `floret-cli`, in
  the first of `~/.local/bin`, `/usr/local/bin` and `/opt/homebrew/bin` that is on
  the `PATH` and writable. Everything else is left alone: the machine's `Path`, the other entries
  (kept byte for byte, with their type), shell files, and a file or link that is
  not Floret's, which is an error (`Occupied`). If none of the folders will do, the
  link goes to `~/.local/bin`, and the user gets the line to add to their shell's
  files. Removing takes away only an entry or link of this copy, and not a folder that holds other
  programs too.
- **What `ai_clients` changes.** Nothing by itself: it runs `mcp get`, `mcp list`,
  `mcp add` and `mcp remove` of Claude Code, Codex CLI and Gemini CLI, because their
  files belong to them and change their format. The entry is called `floret`,
  belongs to the user and not to a project, and names the absolute path of this
  `floret-cli`. An entry for another copy is replaced. One with options or
  environment variables of the user's is not (`ForeignRegistration`), as far as the
  tool shows them.
- **Why the login shell is asked.** A program started from the Dock or a desktop
  menu gets a minimal `PATH`, without what the user's shell files add, so it would
  find neither `claude` nor `~/.local/bin`. On macOS and Linux, `environment`
  therefore runs `$SHELL` as an interactive login shell and reads the `PATH` it
  exports. It has 10 seconds, no terminal and a session of its own; without an
  answer, the `PATH` of the process is used. Windows has no such problem, but the
  app may have been running since before a tool was installed, so it also looks in
  the folders that a new terminal would get from the registry
  (`UserEnvironment::of_new_terminals`). `floret-cli` keeps to the `PATH` of its
  terminal (`UserEnvironment::current`); its tests rely on that to stay away from
  the real tools.
- **Desktop id.** `DESKTOP_ID` (`dev.floret.Floret`) is the window `app_id`
  and the icon name on Linux. It is not `floret_core::APP_ID`, which names data
  folders, the IPC key and the autostart entry.
- **Single-instance wire format.** Each message is one compact JSON
  `InstanceMessage` per line: `activate`, `new_note`, `open_file`, `reload`,
  `open_tile`, `close_tile`, `focus_note` or `quit`. The serialized names are pinned by
  a test and may only be extended, because an updated binary may talk to an
  older primary. A file path that is not valid Unicode is sent as raw OS units
  (`open_file_bytes` or `open_file_wide`), which an older primary skips.
  `floret-cli`, a non-electing client, uses
  `notify_running_primary` to deliver notifications without participating in
  primary election. The primary bounds every connection in size and time, and
  both election primitives are released by the kernel when a process dies, so a
  crash never leaves a stale "already running" state behind.
- **Changing places with a running Floret.** `floret --quit`, which installers run,
  sends `quit` and then tries to be elected itself: that works only once the primary
  is gone. It gives up after 15 seconds, for example if the primary is too old to know
  the message. A version that an update has started (`--after-update`) waits in the
  election for up to 30 seconds, instead of handing over to the old version, which is
  still quitting.
- **Window hints and GPUI re-entrancy.** On Windows, changing window styles
  makes the system send synchronous messages that GPUI handles by borrowing
  its app state, which fails during an update. The app therefore takes the
  handle with `raw_handle` inside an update and calls
  `apply_hints_to_raw_handle` after the update returns. `HWND_BOTTOM` is a
  one-shot placement, so desktop tiles re-apply their hints when they lose
  focus.
- **Capabilities are explicit.** `WindowCapabilities::current()` is a
  conservative static view. Linux reports no layer, taskbar or click-through
  support, because Wayland without layer-shell is the worst case. The app
  degrades unsupported layers to a normal window (`TileLayer::window_layer`)
  and hides the toggles.
- **Pure renderers, tested everywhere.** The autostart file formats (the
  launchd plist and the XDG desktop entry) are produced by pure functions that
  compile on every OS, so Windows CI tests the macOS and Linux formats too.
  Tests that do touch the OS stay isolated: a scratch `HKCU` key that is
  deleted on drop, temp directories, and a fake hotkey backend.

## `floret-update`: updates from GitHub releases

GUI-free and blocking; the app calls it on background threads. It has no opinion
on *when* to ask or install. That is up to the app module `updates`, and in the end
to the user.

| Module | Responsibility |
| --- | --- |
| `manifest` | `latest.json`: its types, its signature and `RELEASE_KEYS`, the public keys that count. `cargo xtask manifest` writes the file with the same types. |
| `source` | `Source` asks for the newest release and downloads its package. `Transfer` reports the progress and cancels. |
| `install` | `Installation` is the copy that is running, or `NotReplaceable` says why it cannot replace itself. `PreparedUpdate` is a new version that is ready to take its place. |

### Trust model

The Ed25519 signature of `latest.json` is what counts, not the server. It is checked
over the exact bytes of the file, before anything in them is parsed. The manifest
names the size and SHA-256 of each package, so the signature covers those too. HTTPS
is required, but only as a second line of defence.

- Whoever can change the files of a release, but does not have the key, can stop
  updates and cannot fake one.
- Only a version higher than the running one is offered, so an old signed manifest
  cannot take anybody back.
- File names in the manifest are restricted to plain ones, and sizes are bounded. A
  manifest with another `schema` ends in "too old to install the new one by itself".
- `FLORET_UPDATE_URL` changes the place to ask and allows plain HTTP, but the keys
  stay the same.

[SECURITY.md](../SECURITY.md) says what this does not protect, and
[RELEASING.md](RELEASING.md#the-update-key) how to change the key.

### Steps of an update

1. **Ask.** `Source::latest` fetches `latest.json` and `latest.json.sig` of the
   latest release and checks the signature.
2. **Prepare.** `Installation::prepare` makes a folder `.floret-update-*` next to
   what will be replaced: on the same volume, a file is moved in one step. It
   downloads the package into it, compares size and checksum, unpacks it and runs the
   new `floret --version`. A version that needs a newer system fails here.
3. **Install.** After the app has saved everything, `PreparedUpdate::install` moves
   each old file into the work folder and the new one to its place. Moving works for
   programs that are running, which Windows does not let anybody overwrite. The
   main program comes last, so that a crash in between leaves one that starts.
4. **Start.** The new version is started with `--after-update`, and with `--home` if
   the old one had it. The old one quits.
5. **Clean up.** At every start, `finish_updates` deletes work folders. A
   `floret-cli mcp` that an AI tool still runs from one keeps it until a later start.
   On Windows it also corrects the version in the list of installed apps.

If step 1 or 2 fails or is cancelled, nothing installed has changed, and the work
folder is deleted. If step 3 fails, the moves are undone in reverse order. Only if
that fails as well does the user have to act; the error (`HalfInstalled`) names the
folder with the old files. If step 4 fails, the new version is in place and has to be
started by hand.

### Which copies can replace themselves

`cargo xtask` builds with `FLORET_SELF_UPDATE=1`, which `option_env!` compiles in.
Any other copy is `NotPackaged`: a developer or a package manager looks after it, and
it never asks for updates by itself. A packaged copy must also be laid out like its
package, with `floret-cli` next to `floret`:

| System | Layout | What is replaced |
| --- | --- | --- |
| Windows | All files in one folder | Each file and folder of the package |
| macOS | `Floret.app` | The whole bundle |
| Linux | `bin/` and `share/` below a prefix such as `~/.local` | Each file of the package, except an installed menu entry, which has the full path of the program in it. `install.sh` goes to `share/doc/floret`, as when it installs. |

A copy in another place (`UnknownLayout`), or one that macOS runs from a temporary
place (`Translocated`), still asks and sends the user to the download page. Whether
the folder is writable shows only by trying, in step 2 (`ReadOnly`).

## `xtask`: packages and installing from source

`cargo xtask` is an alias in `.cargo/config.toml` for a small program of the
workspace. It calls Cargo and the tools of the system (`tar`, `codesign`, `hdiutil`,
Inno Setup).

| Command | What it does |
| --- | --- |
| `package` | Builds `floret` and `floret-cli`, lays them out, checks that they start, and writes the packages. |
| `install`, `uninstall` | The same build, installed for the current user, and its removal. `floret-cli setup` does the add-ons. |
| `manifest` | Writes `latest.json` and signs it with `FLORET_UPDATE_KEY`; only the release workflow has that. |

The module `layout` is the one list of what a package contains and what it is called.
The updater and the release workflow rely on it. `packaging/` has what goes with it:
the Windows installer (`windows/floret.iss`) and `linux/install.sh`, which also
decides what a Linux installation looks like. Whatever replaces or removes a copy
makes it save and quit first (`floret --quit`), and nothing deletes notes or
settings.

## `floret-mcp`: the MCP server

A synchronous, GUI-free server that speaks line-delimited JSON-RPC 2.0 over
stdio, with no async runtime. It is a library: `floret-cli mcp` runs it, tells a
running app about its changes and sends its logs to stderr. Stdout carries only
protocol messages.

| Module | Responsibility |
| --- | --- |
| `backend` | `McpService`, the note operations behind every tool and resource, with the same folder resolution, validation and optimistic-concurrency rules as `floret-cli`. It reports changes through a `NoteNotifier`. |
| `tools` | Tool schemas and dispatch onto `McpService`. `--read-only` exposes only the read-only tools. |
| `resources` | The `floret://notes` index and `floret://notes/{id}` note bodies. |
| `protocol`, `server` | JSON-RPC framing, MCP wire types and the stdio loop. |
| `output`, `error`, `note_id` | JSON shapes and error codes matching `floret-cli --json`, and short-id resolution. |

See [AGENT_GUIDE.md](AGENT_GUIDE.md) for client setup and the capability
matrix.

## `floret-app`: the GPUI application

### Module map

| Module | Responsibility |
| --- | --- |
| `main` | Parse the CLI → elect the single instance (a secondary forwards its intent and exits) → start GPUI → `start()` wires everything in dependency order. |
| `cli` | Argument parsing that finishes before any GUI exists: `[FILE]`, `--hidden`, `--home`, `--quit`, `-h`/`--help`, `-V`/`--version`, `--`, and `--after-update`, which is not in the help because only an update passes it. |
| `state` | `AppState` (an `Entity`: dirs, config, locale, library, selection, view mode, search, category filter and `WindowRegistry`), the `FloretAppGlobal` global that holds it, `AppEvent`, `WindowSlot` and `TileLayer`. |
| `library` | `NoteLibrary`, a write-through cache over `FsNoteStore`: disk first, then cache, so the UI never shows a state that failed to persist. It is GPUI-free and unit-tested. |
| `pending` | `PendingChanges`: texts and tile states the store could not take (a folder being moved, a held lock, a full disk) and whose window is gone. `AppState` retries them every 5 seconds and before quitting; an editor that opens such a note gets its text back. |
| `commands` | Global action fallbacks, routing of `AppEvent::RequestOpen*` to window openers, the window lifecycle (close to tray or quit) and dispatch of OS events. |
| `platform_runtime` | Owns the `TrayHandle`, `HotkeyRegistry`, instance receiver and the macOS open-URLs receiver as a GPUI global. A main-thread loop drains the OS channels every 50 ms and hands each `PlatformEvent` to `commands`; about once a second it also follows the OS appearance, so icons and the "System" theme update with no window open. It also owns the `DataDirWatcher` that triggers a reload after external edits, and keeps autostart in sync. |
| `updates` | `Updates`: how far an update is (`UpdateStatus`), and the steps the user can take. Asks for a new version 30 seconds after the start and then every 24 hours, unless `check_for_updates` is off or the copy is `NotPackaged`. An hourly tick decides whether that is due, because timers stand still while a computer sleeps; it is also what tries again after a failure. |
| `integrations` | `Integrations`: how the command line and each AI tool are set up, looked at whenever the settings page is shown and changed from there. |
| `markdown_plugins` | `floret_markdown_extensions` (front matter, optional raw HTML and a GitHub Alerts `block_surface` for each of the five kinds), `PreparedMarkdown` (maps preview checkbox clicks back to task indices), and the local image resolver. |
| `actions` | GPUI actions and `SHORTCUTS`, the single table of in-app key bindings: `register_keybindings`, the Settings cheat sheet and the toolbar tooltips all read it. Keys use the `secondary-` modifier (⌘ on macOS, Ctrl elsewhere) and are scoped by key context: `FloretMain`, `FloretTile` (plus `FloretTileView` while not editing inline), `FloretQuickNote`, `FloretEditor`, or none for app-wide commands. Tests check every binding on Windows, macOS and Linux against each other and against gpui-component's text-input keys. |
| `keycaps` | Pure, per-OS display of bindings: `⇧⌘T` on macOS, `Ctrl+Shift+T` elsewhere, used by tooltips (`Bold (Ctrl+B)`) and key caps. |
| `theme` | Applies the color theme, its light or dark side (which may follow the OS), the UI scale and the fonts. |
| `theme::color_theme` | The windows in each `ColorTheme`: `gpui-component`'s own theme files for *Floret*, `assets/themes/kohaku-gems.json` for *Kohaku Gems*, and the embedded fonts. Tests check that the text of our theme file can be read and that it has no names `gpui-component` would skip. |
| `theme::paper` | `NotePalette` per `NoteColor`, `ColorTheme` and light/dark. A module per theme has the ready-made papers; the paper of any other color is computed from it. Both follow the paper tint of the settings, and tests hold them to minimum contrasts. |
| `text` | App-only UI strings (`AppText`), with the same compile-time completeness rule as `floret_core::i18n`. |
| `assets` | `FloretAssets`: `gpui-kit`'s component icons plus an explicit list of extra Lucide icons embedded via `icon_assets!`. |
| `test_app` | Tests only: the app on a temp data folder in GPUI's headless test platform. |
| `views` | One `open_*` function per window kind. Each is idempotent: a window that is already open is focused, not duplicated. |

### Windows

| View | File | Slot | Notes |
| --- | --- | --- | --- |
| `MainWindow` | `views/main_window.rs` | `Main` | Sidebar (search, categories, tag filter, pinned-first list with task progress), editor and preview workspace, status bar with word count and save state. Hosts the command palette (`views/command_palette.rs`) as an overlay. |
| `NoteEditorPane` | `views/editor.rs` | — | Shared by the main window, tiles and quick notes: debounced auto-save, image paste and, in the main window, the formatting toolbar. |
| `MarkdownPreviewPane` | `views/preview.rs` | — | Renders whatever source its host pushes, so Split mode updates while you type. |
| `TileView` | `views/tile.rs` | `Tile(NoteId)` | Desktop tile: color, layer toggles, opacity, task progress badge, roll-up to the header bar, inline editing on double-click, and geometry saved shortly after each move or resize. Titles and categories are changed in the main window. |
| `NoteText` | `views/note_text.rs` | — | The rendered text of one note, wherever it is shown. It is parsed again only if the text, the data folder or what its links mean has changed. |
| `go_to_note`, `linked_rows`, `toggle_link` | `views/note_links.rs` | — | What links do in every window: a click stays in the kind of window that the link is in, with Ctrl/⌘ it goes to the other one. |
| `PaletteOverlay` | `views/command_palette.rs` | — | The command palette, or with `PaletteContent::LinksOf` the list of notes to link to, over the main window or a tile. |
| `LinkStrip` | `views/tile_links.rs` | — | Experimental. The strip at the bottom of a tile with the link handle and a chip for each linked note, the badge of a rolled-up tile, and the frames that linked tiles get. What tiles have to know about each other for that is in one shared `TileLinks`. While the handle is dragged, `window_ext::window_at` tells which tile the pointer is on. |
| `open_tile_beside`, `gather_linked_tiles`, `snap_after_drag` | `views/tile_placement.rs` | — | Where tiles stand: opens one next to the tile that has a link to it, puts those of linked notes side by side, and lines one up when the user lets go of it. The last two are experimental. |
| `QuickNoteView` | `views/notepad.rs` | `QuickNote` (several allowed) | Capture window with the note's color and category in its header. It drops its note on close if nothing was written. |
| `color_orb` | `views/color_orb.rs` | — | The one-dot color picker in the headers of tiles and quick notes. Its palette opens on hover, on a click or from the keyboard. It never covers the dot, and the buttons beside it only if clicked open in a rolled-up tile that is too narrow for the palette to fit over the title. |
| `Swatches`, `ColorTarget` | `views/color_palette.rs` | — | The dots of a palette (ready-made colors, the user's own, and a + for another one), wherever there is one, and what a palette colors: a note, or the notes to come. |
| `ColorEditor` | `views/color_editor.rs` | `ColorEditor` | A small window beside the one it was opened from, with sliders for a color of the user's own. The note takes the color whenever a slider is let go; *Cancel* undoes that, and closing the window keeps the color in `AppConfig::own_colors`. |
| `SettingsView` | `views/settings.rs` | `Settings` | Pages: General, Appearance, Editor, Desktop Tiles, Shortcuts, Integrations, Storage. |
| `updates_group`, `status_bar_hint` | `views/updates.rs` | — | The group *Updates* of the General page, where everything about updates is done, and the hint in the main window's status bar that leads there. |
| `integrations_page` | `views/integrations.rs` | — | The settings page Integrations: the command line, one row per AI tool, and the configuration to copy for others. |
| `HistoryView` | `views/history.rs` | — | Dialog of the main window: the earlier versions of one note, read in the background, with a rendered preview and a restore button. |
| `AboutView` | `views/about.rs` | `About` | Version, license, source link and the Floral Notepaper credit. |

`WindowRegistry` reserves a slot (`begin_open`) before asking GPUI for a
window, because GPUI opens windows asynchronously. It fills the slot
(`finish_open`) once the window exists, so a double-click on a tray item cannot
open two Settings windows.

### State and event flow

```mermaid
flowchart LR
    subgraph os["OS threads"]
        tray["tray-icon channels"]
        hk["global-hotkey channel"]
        ipc["single-instance listener"]
    end
    pump["platform_runtime<br/>50 ms main-thread pump"]
    cmds["commands"]
    views["views<br/>MainWindow · TileView · QuickNoteView · SettingsView · AboutView"]
    state["AppState entity<br/>FloretAppGlobal"]
    lib["NoteLibrary<br/>write-through cache"]
    store["FsNoteStore<br/>files on disk"]

    tray --> pump
    hk --> pump
    ipc --> pump
    pump -- "PlatformEvent" --> cmds
    views -- "method calls" --> state
    state --> lib --> store
    state -- "AppEvent" --> cmds
    state -- "cx.observe / subscribe" --> views
    cmds -- "open_* / focus" --> views
```

- Views read `AppState` in `render`, mutate it through its methods, and
  observe or subscribe to it for re-rendering and one-off reactions such as
  toasts.
- A view that wants another window emits `AppEvent::RequestOpen*` and does
  not call the other view directly, so views never depend on each other.
  `commands` routes those requests.
- Floret starts GPUI with `QuitMode::Explicit` so it stays alive with no
  windows open. `commands` decides what happens: closing the main window hides
  to the tray when the user enabled it and a tray exists, and losing the last
  window without a tray quits.

### Startup sequence

1. `cli::parse`. `--help` and `--version` print and exit before any GUI or
   logging starts, and `--quit` asks the running instance to quit and waits.
2. Initialize `tracing` (stderr, `RUST_LOG`, default `info`).
3. `NativeInstanceGuard::acquire_within`, which waits for the old version after an
   update and not at all otherwise. A secondary instance forwards `OpenFile`
   or `Activate` and exits (a `--hidden` secondary just exits). If election
   fails, Floret logs a warning and starts anyway: two windows are better than
   none.
4. Start GPUI with `FloretAssets` and run `start()`:
   `gpui_kit::init` → key bindings → `AppDirs` (or `--home` / `FLORET_HOME`) → config →
   locale → `FsNoteStore` and `NoteLibrary` → the welcome note on first run →
   component locale and theme → repair the autostart entry if enabled →
   `AppState` global → `commands::install` → `platform_runtime::install` and
   the event pump → `integrations::install` → `updates::install` (which finds out
   where this copy is installed, before an update can move it) and
   `updates::run_in_background` → restore open tiles → open the main window unless the start
   is hidden and a tray or tile keeps Floret reachable (a hidden start first
   gives a tray host time to appear).

### Markdown rendering pipeline

1. The note source goes into `PreparedMarkdown::new`.
2. `prepare_markdown_for_preview` rewrites `images/<file>` references
   (Markdown images, reference definitions and HTML `<img src>`) to absolute
   `file:` URLs under the data folder. Code spans and blocks are never
   rewritten, and the stored note is never modified.
3. Task item offsets are recorded, so a `TaskToggleEvent` from `TextView` maps
   back to the index that `floret_core::markdown::toggle_task_checkbox`
   expects. Front matter is replaced by as many line breaks as it has bytes:
   it does not show, and every offset after it stays right.
4. `TextView::markdown(...)` renders with `floret_markdown_extensions(raw_html)`
   and `.selectable(true)`, so text can be copied across blocks. Code blocks
   are highlighted by syntect (the `syntect` feature of `gpui-kit`).
5. The image resolver is strictly sandboxed to the data folder's `images/`
   directory: it accepts only `file:` URLs under `images/` (or relative
   `images/<name>` references) whose filename passes safe-name and image
   extension validation, and checks `symlink_metadata` to confirm a regular
   non-symlink file within the 50 MiB cap. Arbitrary `file:` URLs (including
   Windows UNC paths) and traversal attempts are rejected. `data:` URLs are
   decoded inline. Everything else goes to GPUI's default loader, which cannot
   fetch anything, because Floret gives GPUI no HTTP client: images on the web are
   not loaded.

## Design decisions

| Decision | Rationale |
| --- | --- |
| GPUI through `gpui-kit` instead of a WebView shell | Native text rendering, low memory, and no browser engine to ship or patch. The facade pins one coherent GPUI and `gpui-component` pair. |
| Plain Markdown files and JSON sidecars instead of SQLite | Notes stay useful without Floret, diff cleanly and survive partial corruption one file at a time. |
| Advisory lock file plus best-effort IPC instead of a daemon | Notes stay plain files usable without Floret running; correctness rests on locking and on-disk read-modify-write, and notifications only shorten how long the GUI shows stale data. |
| Replacing files in place instead of running an installer | One way for all three systems, also for the zip and a copy built with `cargo xtask install`. It can be undone if it fails, and needs no window of its own. |
| Signed update manifest | An installed copy accepts only what the release key has signed, so an update does not depend on trusting the server or the connection. |
| Always shipping `floret-cli`, and setting it up separately | The app, the command line and the MCP server always have the same version. Installing an add-on needs no download, only an entry on the `PATH` or in an AI tool. |
| UUIDv7 note ids | File listings sort by creation time with no index file. |
| Compile-time translation tables | A missing translation is a build error, never a raw key in the UI. |
| Polling OS channels from a GPUI timer | One threading model: everything that touches app state runs on the main thread. |
| Tile layer persisted through existing fields | `NoteKind::Tile` means pinned to the desktop, and `always_on_top` means floating. The two are mutually exclusive by construction (`TileLayer`), so no new schema was needed. |
| `ksni` tray backend on Linux | The default libappindicator backend needs a GTK main loop, which GPUI does not run, and `ksni` needs no GTK system packages. |
| Conservative Linux window capabilities | It is better to hide a toggle than to offer one that silently does nothing on Wayland. |

## Extension points

### TeX math as an optional `MarkdownPlugin`

Math is out of scope for now, but the renderer is ready for it:

- `gpui-base` (under `gpui-component`) already parses `$…$` and `$$…$$` into
  mdast `InlineMath` and `Math` nodes, whether or not a plugin is registered.
  An unclaimed `InlineMath` node stays literal source text (if it contains
  Markdown markup, that text is parsed as ordinary prose instead). An unclaimed
  `Math` node, from `$$` fences on their own lines, renders as a code block
  holding the source without the fences.
- `floret_core::markdown::parse_options()` does not enable the math constructs,
  so core and the preview can already disagree about the inside of a `$$`
  block: a task list there counts as tasks in core but shows as code in the
  preview.
- `gpui_kit::component::text::MarkdownPlugin` is the hook. A plugin implements
  `name()`, `is_block()`, `parse()` (claim the `Node::Math` or
  `Node::InlineMath` it can render), and `render()` for blocks or
  `render_inline()` for inline math. The output could be, for example, an SVG
  produced by a pure-Rust TeX layout crate and shown as an `ImageSource`.

A sketch of the change:

1. Add an opt-in `math` Cargo feature to `floret-app` that pulls in the
   rendering crate.
2. In `markdown_plugins::floret_markdown_extensions`, register the plugin with
   `MarkdownExtensions::plugin(...)` behind `#[cfg(feature = "math")]`, and
   bump `parser_revision` so cached parses are invalidated.
3. Turn on `constructs.math_text` and `constructs.math_flow` in
   `floret_core::markdown::parse_options()`, so that titles, excerpts, word
   counts and task counts match what the preview shows. The renderer parses
   math with or without the feature, so this does not need to be gated.
4. Add a GPUI-free test in `floret-core` for task indices and titles around
   math blocks.

### Other planned or natural extensions

- **Wayland global shortcuts** through the XDG `GlobalShortcuts` portal
  (`ashpd` is already in the Linux dependency graph via `rfd` and GPUI), behind
  the existing `HotkeyRegistry` backend trait.
- **Runtime capability probing on Linux**: for example, honoring
  `_NET_WM_STATE_ABOVE` on X11 or layer-shell on Wayland, reported through
  `WindowCapabilities` so the UI picks it up with no further changes.
- **Alternative storage backends** implementing `NoteStore`. The UI talks to
  `NoteLibrary`, which needs only the trait plus the `FsNoteStore` extras
  (categories, images and import/export).
- **More AI tools**: add a variant to `AiClient` with the arguments of its `mcp`
  commands and a parser for its answer, and a stand-in under
  `floret-platform/tests/fake_clients/`. The settings list all variants;
  `floret-cli setup mcp --client` needs its name in `floret-cli/src/args.rs`.
- **Packages for more platforms**: add a `Target` in `xtask/src/layout.rs` and a
  machine in `release.yml`, which also checks the list of packages. The updater
  looks for the name of its own platform in the manifest, such as `linux-arm64`.
- **More languages**: add a `Locale` variant, and the compiler then lists every
  `TextKey` and `AppText` entry that needs a translation.

## Testing and CI

- `floret-core`: storage round-trips, crash and leftover handling, migration,
  config sanitizing, Markdown helpers and formatting actions, and i18n
  completeness, search and tag parsing and fuzzy scoring. Tests that touch
  files use temp directories.
- `floret-platform`: pure format renderers, accelerator parsing, hotkey
  rebinding against a fake backend, tray menu ids and icon decoding, locale
  tag selection and window-hint styles (real `HWND`s on Windows). `command_line`
  and `ai_clients` are tested with a `UserEnvironment` of their own: a scratch
  registry key, a temporary home folder, and the scripts in `tests/fake_clients/`
  that answer like the AI tools. The
  integration tests in `tests/single_instance.rs` run election and messaging
  end to end over the real OS transport (named mutex and pipe, or `flock` and
  Unix socket), each with its own random key. `tests/watcher.rs` runs the file
  watcher against real temp directories.
- `floret-update`: signatures with keys made for the test, downloads from a small
  local web server, and whole updates of an installation in a temp directory, also
  with a program that is running, a download that is cut off and a failure halfway.
- `xtask`: arguments, names and contents of the packages, and replacing files. The
  release workflow tries out the packages themselves; for Windows,
  `.github/scripts/test-windows-packages.ps1` installs and uninstalls them.
- `floret-cli`: argument and output handling, plus `tests/cli.rs`, which runs
  the binary against temporary libraries and a test primary instance, and drives
  `floret-cli mcp` over its stdin and stdout. `tests/setup.rs` does the same for
  `floret-cli setup`, with the stand-ins for the AI tools.
- `floret-mcp`: protocol, tools, resources and the service.
- `floret-app`: CLI parsing, `NoteLibrary`, `WindowRegistry`, `TileLayer`,
  Markdown preview preparation and task mapping, the shortcut table (parsing
  and conflicts on every desktop OS), key-cap formatting, sidebar keyboard
  navigation, and the shortcut recorder. What happens *between* a view and the
  state (does typed text survive closing the window, a failed save, a folder
  move?), under the pointer and in the layout (do all buttons of a header fit
  into the narrowest window?) is tested in real windows on GPUI's headless test
  platform; see `test_app`.

No test opens a visible window or a tray icon, or talks to the user's session
bus, so the suite needs no display (the Linux tray-host tests start a private
`dbus-daemon` and skip without one). [`.github/workflows/ci.yml`](../.github/workflows/ci.yml) runs
`cargo fmt --check` once, then on Windows, macOS and Linux it runs
`cargo clippy --workspace --all-targets -- -D warnings`,
`cargo test --workspace` and a release build of `floret` and `floret-cli`, all
with `--locked`. A separate Ubuntu job runs
`cargo check --workspace --all-targets --locked` on Rust 1.100, the
`rust-version` declared in the root `Cargo.toml`.

A commit or pull request that changes only `docs/` or Markdown files does not
start CI. Remove that exception if the build ever embeds such a file.

All jobs run on GitHub's own machines, which are free for a public repository.
Never add a self-hosted runner: anyone could run code on it through a pull
request. Pull requests from forks run with a read-only token and without
secrets, and no check needs more.

[`.github/workflows/release.yml`](../.github/workflows/release.yml) calls the same
workflow for a tagged version, then builds, tests, signs and publishes the
packages. [RELEASING.md](RELEASING.md) describes how to make a release.

### Linux build dependencies

The apt packages in CI are derived from the Linux dependency graph
(`cargo tree --target x86_64-unknown-linux-gnu` against `Cargo.lock`) by
checking every `build.rs` and `#[link]` attribute that applies to the enabled
features:

| Package | Needed by | Reason |
| --- | --- | --- |
| `pkg-config` | `yeslogic-fontconfig-sys`, `freetype-sys` | Locates `fontconfig` (a hard requirement) and `freetype2`. |
| `libfontconfig-dev` | `yeslogic-fontconfig-sys` 6 ← `zed-font-kit` ← `gpui_renderer_wgpu` | Linked at build time, because the `dlopen` feature is not enabled. |
| `libfreetype-dev` | `freetype-sys` 0.20 ← `zed-font-kit` | Links the system FreeType. Without it, the crate compiles a bundled copy with the C++ compiler. |
| `libxcb1-dev` | `x11rb` 0.13 (`allow-unsafe-code`, without `dl-libxcb`) | `-lxcb` for the XCB FFI connection used by GPUI, `arboard` and `global-hotkey`. |
| `libxkbcommon-dev` | `xkbcommon` 0.8 ← `gpui_platform_linux` | `-lxkbcommon` |
| `libxkbcommon-x11-dev` | `xkbcommon` 0.8 `x11` feature | `-lxkbcommon-x11` |

These are deliberately **not** needed to build: Wayland (`wayland-sys` with
`dlopen`), Vulkan (`ash` with `loaded`), EGL and GLES (`khronos-egl` with
`dynamic`), D-Bus (`zbus` is pure Rust, used by `ksni` and `ashpd`), GTK
(`rfd` uses `xdg-portal`, and the tray uses `ksni`), and the libX11 and
`libxcb-*` extension libraries (`x11rb` implements extensions in Rust). If a
dependency update changes any of these features, re-run the audit and update
both workflows and the README.
