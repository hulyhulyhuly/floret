<div align="center">

# Floret

**A lightweight, local-first native Markdown sticky-note and desktop tile application,
built with pure Rust and [GPUI](https://www.gpui.rs/).**

No WebView. No Electron. No Tauri.

[![CI](https://github.com/hulyhulyhuly/floret/actions/workflows/ci.yml/badge.svg)](https://github.com/hulyhulyhuly/floret/actions/workflows/ci.yml)
[![License: MIT](https://img.shields.io/badge/license-MIT-blue.svg)](LICENSE)
![Platforms](https://img.shields.io/badge/platforms-Windows%20%7C%20macOS%20%7C%20Linux-informational)

<picture>
  <source media="(prefers-color-scheme: dark)" srcset="docs/images/floret-dark.png">
  <img src="docs/images/floret-light.png" width="875" alt="The main window of Floret: a list of notes, and one of them as Markdown next to its preview. In front of it lie three other notes as colored paper tiles on the desktop.">
</picture>

</div>

Floret keeps your notes as plain Markdown files on your own disk and puts them
where you need them: in a three-pane workspace, in quick-capture windows, or
as floral paper tiles on your desktop. The whole UI is rendered natively by
GPUI (Direct3D 11 on Windows, Metal on macOS, wgpu on Linux) through
[`gpui-kit`](https://crates.io/crates/gpui-kit) 1.0.0. There is no embedded
browser engine anywhere in the stack.

**[Download the latest release](https://github.com/hulyhulyhuly/floret/releases/latest)**
and see [Install](#install) for what to do with it.

## Contents

- [Features](#features)
- [Scope and non-goals](#scope-and-non-goals)
- [Platform support](#platform-support)
- [Install](#install)
- [Updates](#updates)
- [Add-ons](#add-ons)
- [Building from source](#building-from-source)
- [Usage](#usage)
- [Where your data lives](#where-your-data-lives)
- [Architecture](#architecture)
- [Development](#development)
- [Acknowledgements](#acknowledgements)
- [License](#license)

## Features

### Markdown workspace

- **Three view modes**: *Edit*, *Split* (the preview follows your typing) and
  *Preview*, switchable with `Ctrl/Cmd+1`, `+2` and `+3`.
- **GitHub-Flavored Markdown** parsed by [markdown-rs](https://crates.io/crates/markdown):
  tables, task lists, strikethrough and autolinks. YAML/TOML front matter is
  hidden from the preview and from derived note titles.
- **Interactive task checkboxes**: clicking a checkbox in the preview flips
  `[ ]` ⇄ `[x]` in the source. Only that single byte changes, so your
  indentation, list markers and `\r\n` line endings survive untouched.
- **GitHub Alerts**: `> [!NOTE]`, `> [!TIP]`, `> [!IMPORTANT]`,
  `> [!WARNING]` and `> [!CAUTION]` render as tinted callouts with an icon and
  a localized title.
- **Links between notes**: write `[[Title of a note]]`, or `[[Title|other words]]`,
  or paste what *Copy Link* in the menu of a note gives you, which keeps leading there
  when the title changes. `Ctrl/Cmd+L` links a note to any other one without a change
  to its text. The status bar shows the linked notes, in both directions.
- **Command palette / quick switcher** (`Ctrl/Cmd+J`): fuzzy search over notes
  and built-in commands. Start with `>` to list commands only.
- **Task progress badges**: notes with checklists show how many tasks are done,
  in the sidebar and, where there is room, in tile headers.
- **Syntax-highlighted code blocks** powered by [syntect](https://crates.io/crates/syntect).
- **Optional raw HTML rendering** (on by default, toggle in *Settings →
  Editor*).
- **Copyable rendered text**: preview text is selectable across blocks, not
  just inside one paragraph.
- **Formatting toolbar**: bold, italic, strikethrough, inline code, headings,
  bullet/ordered/task lists, blockquotes, code blocks, links and tables.
  Inline and line formats toggle, so applying one again removes it.
- **Auto-save** after a configurable idle delay (150–5000 ms), plus on blur,
  on `Ctrl/Cmd+S`, when switching notes, when a window closes and on quit.
- A CJK-aware live **word count** in the status bar.

### Desktop tiles and quick notes

- **Desktop tiles**: any note can open in its own small window with a compact
  drag header. It shows the live title, the note's color, layer toggles, *open
  in main window* and *close*.
- **Floral stationery palette**: twelve paper colors, from Buttercup and Sage
  leaf to Poppy and Lily of the valley, each with light and dark variants. Tiles
  and quick notes show the color as a single dot: rest the pointer on it, or
  click it, to pick another one.
- **Your own colors**: the + in every palette opens a window with sliders for
  hue, saturation and lightness, and a field for the color code. Text stays
  readable on any color, in light and in dark windows, and the colors you make
  stay in the palette. *Settings → Appearance → Paper Tint* makes all papers
  paler or stronger.
- **Translucency**: tile opacity is adjustable from 40 % to 100 %.
- **Window layers**: keep a tile *always on top*, or *pin it to the desktop*
  beneath your other windows (Windows and macOS, see [Platform support](#platform-support)).
- **Geometry persistence**: tiles remember their position and size, and the
  tiles that were open when you quit reopen at the next launch.
- **Inline editing**: double-click a tile to edit it in place (configurable).
  Tiles show rendered Markdown with clickable tasks, or plain text if you
  prefer.
- **Roll-up**: shrink a tile to its header bar by double-clicking the title or
  pressing `Ctrl/Cmd+Shift+S`; the same again restores its height.
- **Quick notes**: a small capture window, opened from the tray, a global
  shortcut or `Ctrl/Cmd+Shift+N`, with the note's color and category in its
  header. A quick note you leave empty is discarded when its window closes.
- **Experiments** (off until you switch them on under *Settings → Desktop Tiles*):
  - *Links between tiles*: drag the link icon at the bottom of a tile onto another
    one. Linked tiles light up together and open each other, and the menu of the
    icon gathers them side by side. A rolled-up tile has a badge with the number of
    its links instead.
  - *Snapping tiles*: a tile that you let go near another one, or near the edge of
    the screen, lines up with it.

### Local-first, plain-file storage

- **One Markdown file per note** (`notes/<uuid>.md`, body only, readable by
  any editor) plus a **JSON metadata sidecar** (`meta/<uuid>.json`: color,
  geometry, category, pin state and so on).
- **Crash-safe writes**: every file is written to a temp file in the same
  directory, `fsync`ed, then atomically renamed over the original. Reads are
  self-healing: a note whose sidecar is missing or damaged still loads.
- **Categories, pinning and search**: the sidebar filters by category and has
  a case-insensitive search with phrases, exclusions and filters (see
  [Search and tags](#search-and-tags)). Add a category in the sidebar or from
  the category menu of any note. Pinned notes sort first.
- **Tags**: write `#tag` in a note or list `tags:` in its front matter. The
  sidebar lists the tags in use; click one to filter by it.
- **Live reload**: edits made to the files by other programs (an editor, Git, a
  sync tool) show up in the running app.
- **Import and export**: import `.md`, `.markdown` or `.txt` files (or pass
  one on the command line) and export any note as pure Markdown.
- **Images**: paste an image from the clipboard (`Ctrl/Cmd+Shift+V`) and it is
  stored as `images/<uuid>.<ext>` and linked with a relative path. *Settings →
  Storage* can move images that no note references any more to the OS trash.
- **Version history**: changing a note keeps the text it replaces, so an
  overwritten note can be brought back, also after an edit by a script or an AI
  agent. Open it from a note's context menu or the command palette. The 50
  newest versions of each note are kept (at most 4 MiB); while you type, Floret
  keeps one every 10 minutes.
- **Deleting is recoverable**: deleted notes go to the OS trash or Recycle
  Bin. Their version history does not; it is deleted at once.
- **Data folder migration**: move the whole library to another folder from
  *Settings → Storage*. Every file is copied and verified byte for byte, and
  the original is left untouched.
- **Portable mode**: set `FLORET_HOME` or pass `--home <DIR>` to keep config,
  notes and images under one folder (see [Usage](#usage)).

### Native OS integration

- **Command line and AI tools**: `floret-cli` lets scripts and AI tools work on
  the same notes. Set it up in *Settings → Integrations* (see
  [Add-ons](#add-ons)).
- **Updates from inside the app**: Floret tells you about a new version, and
  installs it when you say so (see [Updates](#updates)).
- **System tray** menu: *Open main window*, *New note*, *Show notes*,
  *Hide notes*, *Settings* and *Quit*. Closing the main window can hide Floret
  to the tray (on by default).
- **Global shortcuts**, rebindable in *Settings → Shortcuts*. A new shortcut is
  checked for conflicts and registered with the OS before it is saved.
- **Launch at login**: the login entry starts Floret with `--hidden`, plus
  `--home` for a portable folder. An entry you switch off in Task Manager or
  your desktop's startup tool stays off until you turn the setting off and on
  again.
- **Single instance**: launching Floret again activates the running instance
  and forwards the file to open, if any.
- **Trilingual UI**: English (`en`), 繁體中文 (`zh-TW`) and 简体中文
  (`zh-CN`). The language follows the OS by default and can be overridden in
  Settings. Every UI string is checked at compile time to exist in all three
  languages.
- **Two themes**, each light, dark or following the system: *Floret*, and
  *Kohaku Gems* with warm stone colors, gem accents, papers of its own, and the
  fonts Inter and JetBrains Mono.
- **Interface scaling (75 %–200 %)** and **custom interface / editor fonts** in
  *Settings → Appearance*, with live `Ctrl/Cmd+=`, `-` and `0` zoom shortcuts
  for high-DPI and 4K displays.

## Scope and non-goals

These are deliberate choices, not oversights:

- **No TeX math rendering yet.** Inline `$…$` shows as literal text, and a
  `$$` block on its own lines shows as a code block of its TeX source. The
  renderer has a plugin interface (`MarkdownPlugin` in `gpui-component`), so
  math can be added later as an optional feature. See
  [Extension points](docs/ARCHITECTURE.md#extension-points).
- **No accounts, sync service or telemetry.** Floret is local-first and works
  offline. All it does on the network is to ask GitHub for a new version, which
  you can switch off, and to download one when you say so (see
  [Updates](#updates)). Images on the web that a note links to are not loaded,
  and links open in your browser. An AI tool that you connect is a program of
  its own: what it reads in your notes goes to the service it uses.
- **No built-in sync.** Notes are plain files. Back them up or version them
  with the tools you already trust.

## Platform support

| Capability | Windows | macOS | Linux (X11) | Linux (Wayland) |
| --- | :---: | :---: | :---: | :---: |
| Rendering backend | Direct3D 11 | Metal | wgpu (Vulkan / GLES) | wgpu (Vulkan / GLES) |
| Main window, editor, preview | ✅ | ✅ | ✅ | ✅ |
| Desktop tiles and quick notes | ✅ | ✅ | ✅ | ✅ |
| Translucent tiles | ✅ | ✅ | ⚠️ needs a compositor | ✅ |
| Tile *always on top* | ✅ | ✅ | ❌ | ❌ |
| Tile *pinned to desktop* | ✅ | ✅ | ❌ | ❌ |
| Tiles hidden from taskbar | ✅ | ✅ ¹ | ❌ | ❌ |
| Linking tiles (experimental) | ✅ | ✅ | ✅ in the menu | ✅ in the menu |
| Gathering and snapping tiles (experimental) | ✅ | ✅ | ❌ | ❌ |
| System tray | ✅ | ✅ menu bar | ✅ SNI ² | ✅ SNI ² |
| Global shortcuts | ✅ | ✅ | ✅ | ⚠️ XWayland focus only ³ |
| Launch at login | ✅ `HKCU\…\Run` | ✅ LaunchAgent | ✅ XDG autostart | ✅ XDG autostart |
| Single instance + file forwarding | ✅ | ✅ | ✅ | ✅ |
| OS language detection | ✅ | ✅ | ✅ `LC_*` / `LANG` | ✅ `LC_*` / `LANG` |
| Native file dialogs | ✅ | ✅ | ✅ XDG portal ⁴ | ✅ XDG portal ⁴ |

1. macOS has no per-window Dock entry. Tiles leave the `` Cmd+` `` window cycle
   and the *Window* menu instead.
2. StatusNotifierItem over D-Bus (the pure-Rust `ksni` backend, no GTK). This
   needs an SNI host: KDE Plasma and most wlroots panels have one built in,
   and GNOME needs the AppIndicator extension. Without a tray, Floret keeps the
   main window reachable: a hidden start opens it (after waiting up to 15
   seconds for a panel that is still starting), and closing it quits.
3. Shortcuts use X11 key grabs. Under Wayland they only fire while an XWayland
   window has focus. A `GlobalShortcuts` portal backend is planned.
4. File dialogs go through the XDG Desktop Portal, so `xdg-desktop-portal` and
   a backend (GTK, KDE or GNOME) must be running.

On Linux, the window-layer and taskbar hints are reported as unsupported, and
the UI hides those toggles rather than offering controls that do nothing.

## Install

The [latest release](https://github.com/hulyhulyhuly/floret/releases/latest) has
the files, under *Assets*. `<version>` stands for its number, such as `1.0.0`.

| Your computer | File |
| --- | --- |
| Windows 10 version 1703 or newer, 64-bit (x64) | `floret-<version>-windows-x64-setup.exe` (installer) or `floret-<version>-windows-x64.zip` (portable) |
| Mac with Apple silicon (M1 or newer), macOS 12 or newer | `floret-<version>-macos-arm64.dmg` |
| Linux on a 64-bit PC (x64) | `floret-<version>-linux-x64.tar.gz` |

There is no package for Macs with an Intel processor; *About This Mac* in the Apple
menu says which kind you have. The `.app.tar.gz` and `latest.json` files are for
Floret's own updates. For other systems, see
[Building from source](#building-from-source).

To check a download, compare its checksum with the one in `SHA256SUMS`, or run
`gh attestation verify <file> --repo hulyhulyhuly/floret`.
[SECURITY.md](SECURITY.md#checking-a-download) says how.

### Windows

Open the installer and follow it. It installs Floret for your account only and
needs no administrator rights. On the way you can choose an icon on the desktop
and the [add-ons](#add-ons). None of them is chosen beforehand.

The files are not signed with a certificate that Windows knows. If Windows says
*Windows protected your PC*, choose *More info* and then *Run anyway*. On some
Windows 11 computers, Smart App Control blocks unknown programs without such a
button, and
[allows no exception for a single program](https://support.microsoft.com/en-us/windows/smart-app-control-frequently-asked-questions-285ea03d-fa88-4d56-882e-6698afdb7003).

Without the installer: unpack the zip into a new folder that you can keep, and
open `floret.exe` there. Your notes are in the
[usual place](#where-your-data-lives) all the same, unless you start it with
[`--home`](#usage).

### macOS

1. Open the disk image and drag Floret onto *Applications*.
2. Open Floret from the Applications folder. Do not skip the first step: macOS
   otherwise runs Floret from a temporary place, where it can neither update
   itself nor start at login.
3. The first time, macOS refuses, because Apple has not checked (*notarized*)
   Floret. Choose *Done*, not *Move to Trash*.
4. Open *System Settings → Privacy & Security*, scroll down to *Security* and
   click *Open Anyway*. The button is there for about an hour after you tried to
   open Floret. Confirm that you want to open it; macOS may ask for your
   password.

You need to do this only once. Apple describes it in
[Open a Mac app from an unknown developer](https://support.apple.com/guide/mac-help/open-a-mac-app-from-an-unknown-developer-mh40616/mac).

### Linux

Unpack the archive, open a terminal in the folder `floret` that comes out of it,
and run:

```sh
./install.sh
```

This installs Floret into `~/.local` for your account, without root rights, and
adds it to the menu of your desktop. `./install.sh --prefix DIR` installs it
somewhere else.

Floret needs glibc 2.35 or newer (`ldd --version` prints yours). Ubuntu 22.04,
Debian 12, Fedora 36, openSUSE Leap 15.6, AlmaLinux 10 and their later versions
have it; Debian 11 and AlmaLinux 9 do not. It also needs a Vulkan or OpenGL ES
driver, which desktop systems usually have.

### Uninstall

Your notes and settings are kept. To delete them too, remove the folders in
[Where your data lives](#where-your-data-lives).

- **Windows, with the installer**: remove Floret in the Windows settings, under
  *Apps*. This also takes back the add-ons and *Launch at Login*.
- **macOS, or the zip on Windows**: in Floret's settings, switch off *Launch at
  Login* and undo what you set up under *Integrations*. Then quit Floret and
  delete `Floret.app` or the folder.
- **Linux**: run `~/.local/share/doc/floret/install.sh --uninstall`. This also
  takes back the add-ons and *Launch at Login*.

## Updates

Floret asks GitHub whether there is a new version: half a minute after it starts,
and then once a day while it runs. If that fails, it tries again every hour. It
fetches two small files of the latest release: the list of its packages and the
signature of that list. The request names the version of Floret that asks, and
says nothing about you or your notes.

To switch this off, use *Settings → General → Updates → Check Automatically*.
*Check Now*, in the same place, works either way.

The rest is up to you:

1. If there is a new version, the status bar of the main window shows *New
   Version*, which leads to the settings. *Update* downloads it.
2. Floret checks the signature, the size and the SHA-256 checksum, and tries
   whether the new version starts on your computer.
3. *Restart Now* saves your notes, replaces the old version and starts the new
   one. If replacing it fails, the old files are put back.

[SECURITY.md](SECURITY.md#what-protects-an-update) explains what the signature
protects. If Floret cannot replace itself, for example because you may not write
to its folder, it says so and leads to the download page. Then install the new
version over the old one; notes and settings stay.

A copy that was built with plain `cargo build`, or packaged by somebody else, such
as a Linux distribution, never asks by itself. *Check Now* tells you about a new
version there too, but you update such a copy the way you got it.

## Add-ons

Your notes can also be used outside the app, in two ways. Both are the program
`floret-cli`, which comes with every download, so there is nothing more to
download, only something to set up:

- **Command line**: type `floret-cli` in a terminal to read and change notes.
  Setting it up puts it on your `PATH`.
- **AI tools (MCP)**: let an AI tool search, read and change your notes. Setting
  it up registers `floret-cli mcp` with the tool. What the tool reads goes to the
  AI service it uses.

There are three ways to set them up:

- in the Windows installer, or when you
  [install from source](#install-from-source);
- in *Settings → Integrations*, at any time;
- with `floret-cli setup path add` and `floret-cli setup mcp add`.

The last two can also undo it (`remove` instead of `add`) and show how things are
(`status`). As long as `floret-cli` is not on your `PATH`, start it with its full
path:

| | `floret-cli` |
| --- | --- |
| Windows | `%LOCALAPPDATA%\Programs\Floret\floret-cli.exe`, or in the folder you chose |
| macOS | `/Applications/Floret.app/Contents/MacOS/floret-cli` |
| Linux | `~/.local/bin/floret-cli`; many systems have this folder on the `PATH` already |

On macOS and Linux, Floret never edits the files of your shell. If a line is
missing there, it shows you which one to add.

Floret knows **Claude Code**, **Codex CLI** and **Gemini CLI**, and sets them up
through their own commands. For any other tool that supports MCP, such as Claude
Desktop, copy the configuration from *Other Tools* in the settings, or print it
with `floret-cli setup mcp config`. The [agent guide](docs/AGENT_GUIDE.md) has
the details, also on how to give a tool read-only access.

## Building from source

### Prerequisites

- **Rust 1.100 or newer**, because `gpui-macros` (part of GPUI) uses a library
  feature, `str::trim_prefix`, that is stable only from that release.
  `rust-toolchain.toml` tracks the `stable` channel, with `rustfmt` and
  `clippy`, and `rustup` picks it up automatically. Floret uses the 2024
  edition.
- **Windows**: the MSVC toolchain (Visual Studio 2022 or its Build Tools, with
  the *Desktop development with C++* workload) and a Windows SDK. GPUI compiles
  its HLSL shaders with the SDK's `fxc.exe`. If the build cannot find it, set
  `GPUI_FXC_PATH` to its full path.
- **macOS**: the Xcode Command Line Tools (`xcode-select --install`).
- **Linux**: a C toolchain, `pkg-config` and the development headers of the
  libraries the dependency graph links. Wayland, Vulkan and EGL are loaded at
  runtime, so they need no `-dev` packages to build.

  ```sh
  # Debian / Ubuntu
  sudo apt-get install -y build-essential pkg-config \
    libfontconfig-dev libfreetype-dev \
    libxcb1-dev libxkbcommon-dev libxkbcommon-x11-dev

  # Fedora
  sudo dnf install -y gcc gcc-c++ pkgconf-pkg-config \
    fontconfig-devel freetype-devel \
    libxcb-devel libxkbcommon-devel libxkbcommon-x11-devel

  # Arch Linux
  sudo pacman -S --needed base-devel pkgconf \
    fontconfig freetype2 libxcb libxkbcommon libxkbcommon-x11
  ```

  To *run* Floret you also need a working Vulkan driver (for example
  `mesa-vulkan-drivers`) or OpenGL ES through EGL. Desktop distributions
  usually ship these already.

### Build and run

```sh
git clone https://github.com/hulyhulyhuly/floret.git
cd floret

cargo run                        # debug build of the `floret` binary
cargo run -- --help              # pass arguments after `--`
cargo build --release            # optimized binary: target/release/floret(.exe)
cargo build --release -p floret-app -p floret-cli    # the same with floret-cli
cargo test --workspace           # all unit and integration tests
```

`floret-app` is the workspace's default member, so `cargo run` and
`cargo build` from the repository root build the `floret` binary. Even debug
builds compile GPUI's rendering and layout crates at `opt-level = 3`, so the
app stays responsive while your own crates still rebuild incrementally.

### Install from source

```sh
cargo xtask install              # build Floret and install it for your account
cargo xtask uninstall            # undo that; notes and settings are kept
```

This puts Floret into the same folders as the packages do (see
[Add-ons](#add-ons)). On macOS, it uses `~/Applications` if you may not write to
`/Applications`. In a terminal, `install` first asks whether to set up the two
add-ons.

| Option of `install` | Description |
| --- | --- |
| `--cli`, `--no-cli` | Set up the command line, or do not, without asking. |
| `--mcp`, `--no-mcp` | Set up the AI tools, or do not, without asking. |
| `--yes` | Ask nothing, and set up only what the other options name. |
| `--dir <DIR>` | Install somewhere else: the program folder on Windows, the folder for `Floret.app` on macOS, the prefix on Linux. `uninstall` takes it too. |

### Build the packages

```sh
cargo xtask package              # writes the packages to target/package
```

`--out <DIR>` chooses another folder. The Windows installer needs
[Inno Setup 6](https://jrsoftware.org/isinfo.php); without it, you get only the
zip.

Both commands work on the computers that Floret is released for: Windows and Linux
on x64, and Macs with Apple silicon. They differ from a plain `cargo build --release`
in three ways:

- They build `floret` and `floret-cli`, and add the icon, the menu entry and the
  licenses. *Settings → Integrations* needs both programs in one folder.
- They compile in that this copy belongs to a package (`FLORET_SELF_UPDATE=1`).
  Such a copy looks for [updates](#updates) and can replace itself with a release;
  any other copy leaves that to you.
- On Windows, they link the C runtime into the programs, so that nobody needs the
  Visual C++ Redistributable. On macOS, they make an app that runs from macOS 12 on
  and is signed ad hoc.

## Usage

```text
floret [OPTIONS] [FILE]
```

| Argument / option | Description |
| --- | --- |
| `[FILE]` | A Markdown (`.md`, `.markdown`) or text (`.txt`) file to import and open. If Floret is already running, the file is forwarded to the running instance. |
| `--hidden` | Start in the tray without opening the main window. Used by *Launch at login*, and ignored when `FILE` is given. If neither a tray nor a restored tile would keep Floret reachable, the main window opens anyway. |
| `--home <DIR>` | Keep config, notes and images under `DIR`, as `FLORET_HOME` does; it wins over the variable. |
| `--quit` | Make the running Floret save everything and quit, and wait until it has. Fails after 15 seconds; succeeds at once if none is running. |
| `-h`, `--help` | Print help and exit. |
| `-V`, `--version` | Print the version and exit. |
| `--` | End option parsing, for example `floret -- --odd-name.md`. |

Unknown options and extra positional arguments are rejected with exit
status `2`.

| Environment variable | Description |
| --- | --- |
| `FLORET_HOME` | Keep everything under one folder: config at `$FLORET_HOME/config/config.json`, notes, metadata and images under `$FLORET_HOME/data/`. Useful for portable installs and for trying Floret without touching your real library. Use an absolute path. |
| `RUST_LOG` | Log filter for the diagnostics written to stderr (default `info`), for example `RUST_LOG=floret=debug`. |

```sh
# A throwaway library inside the repository (ignored by .gitignore)
FLORET_HOME="$PWD/.floret" cargo run
```

```powershell
# PowerShell
$env:FLORET_HOME = "$PWD\.floret"; cargo run
```

### Search and tags

The sidebar search box takes space-separated clauses, and a note must match all
of them. Matching ignores case. The same syntax works in
`floret-cli note search`, `floret-cli note list --search` and the MCP
`search_notes` and `list_notes` tools.

| Clause | Matches notes that |
| --- | --- |
| `milk eggs` | contain each word in the title, body or category, in any order |
| `"buy milk"` | contain the exact phrase |
| `-draft`, `-"old plan"`, `-#tag` | do not match the clause after the `-` |
| `#rust`, `tag:rust`, `tag:"my tag"` | have this tag (whole name) |
| `color:blue` | have this paper color: `yellow`, `green`, `blue`, `pink`, `purple`, `gray`, `orange`, `teal`, `indigo`, `red`, `brown`, `white`, or the code of your own, such as `color:#7c3aed` |
| `is:pinned` | are pinned |
| `is:tile` | are open as a desktop tile |
| `has:todo` | have any task item |
| `has:open` / `has:done` | have an unchecked / a checked task item |
| `has:links` | are linked with another note, in either direction |
| `links:01a2b31f` | are linked with the note of this id (or a unique prefix of at least 4 digits) |
| `cat:work`, `category:"my work"` | are in this category (whole name) |
| `cat:""` | have no category |

A `key:value` clause that is not listed, such as `12:30` or `std::io`, is
searched as plain text.

Tags are part of the note's Markdown, not of the metadata sidecar:

- **Inline**: `#tag` in prose, made of letters, digits, `-`, `_` and `/`,
  starting with a letter or digit. The `#` must start the line or follow a
  space, an opening bracket, CJK punctuation or one of `) ] } ! , ;`. Code, links, raw
  HTML, an escaped `\#` and hex colors such as `#fff` are not tags.
- **Front matter**: a top-level YAML `tags:` entry, as `[a, b]`, as a `- a`
  list or as comma-separated text.

### CLI and MCP server (`floret-cli`)

`floret-cli` comes with Floret. [Add-ons](#add-ons) says how to put it on your
`PATH` (`floret-cli setup path add`) and how to connect AI tools
(`floret-cli setup mcp add`). It works on the same notes as the app, whether the
app runs or not, and a running app shows every change at once.

```sh
floret-cli info --json
floret-cli note list --pinned --json
floret-cli note create --title "Release checklist" --category Work --stdin --json <<'EOF'
- [ ] Run cross-platform CI
- [ ] Tag release
EOF
floret-cli task list <id-or-prefix> --json
floret-cli task toggle <id-or-prefix> 0 --if-unmodified-since <updated_at> --json
floret-cli tile open <id-or-prefix> --layer always-on-top --json
floret-cli link add <id-or-prefix> <target-id-or-prefix> --label next --json

# Run as a stdio MCP server; AI tools do this themselves
floret-cli mcp [--read-only]
```

- **For scripts**: `--json` prints results on stdout and errors on stderr as JSON,
  and the [exit code](docs/AGENT_GUIDE.md#6-shared-error-codes) says what kind of
  error it was.
- **Ids**: a note is named by its UUID or by a unique prefix of at least 4 hex
  digits. Store the full `id`, not the `short_id`.
- **No lost edits**: with `--if-unmodified-since`, a command refuses to change a
  note that was edited since you read it. An editor in the app with unsaved text
  still wins over a change made elsewhere (see
  [Cross-process concurrency](docs/ARCHITECTURE.md#cross-process-concurrency)).
- **Links between notes**: `link list` shows those in both directions, and also those
  in the text of notes. `link add` and `link remove` leave the text alone.

**[docs/AGENT_GUIDE.md](docs/AGENT_GUIDE.md)** describes the setup of each AI tool
and compares the CLI with the MCP server.
**[skills/floret-notes/SKILL.md](skills/floret-notes/SKILL.md)** is a ready-to-use
Agent Skill.

### Keyboard shortcuts

`Ctrl` on Windows and Linux, `Cmd` on macOS. Press `Ctrl/Cmd+/` at any time to
view the full in-app shortcut reference in *Settings → Shortcuts*.

| Shortcut | Action | Where |
| --- | --- | --- |
| `Ctrl/Cmd+N` | New note in the main window | Anywhere |
| `Ctrl/Cmd+Shift+N` | New quick note | Anywhere |
| `Ctrl/Cmd+,` | Settings | Anywhere |
| `Ctrl/Cmd+/` | Keyboard shortcuts reference | Anywhere |
| `F1` | About | Anywhere |
| `Ctrl/Cmd+=` / `-` / `0` | Zoom interface in / out / reset to 100 % | Anywhere |
| `Ctrl/Cmd+Q` | Quit | Anywhere |
| `Ctrl/Cmd+J` | Command palette / quick switcher | Main window |
| `Ctrl/Cmd+1` / `2` / `3` | Edit / Split / Preview | Main window |
| `Ctrl/Cmd+F` | Search notes (find in note while the editor has focus) | Main window |
| `Alt+Up` / `Alt+Down` | Previous / next note in sidebar | Main window |
| `F2` | Focus note title | Main window |
| `Ctrl/Cmd+\` | Toggle sidebar | Main window |
| `Ctrl/Cmd+P` | Pin or unpin note | Main window |
| `Ctrl/Cmd+Shift+T` | Open or close note as a desktop tile | Main window |
| `Ctrl/Cmd+Shift+C` | Copy Markdown | Main window, tile, quick note |
| `Ctrl/Cmd+L` | Link to a note, or take the link back | Main window, tile |
| `Ctrl/Cmd`+click | Follow a link to a note in the other kind of window | Main window, tile |
| `Ctrl/Cmd+Alt+1`–`9`, `0` | Change note paper color (the first ten in the palette) | Main window, tile, quick note |
| `Ctrl/Cmd+O` / `Ctrl/Cmd+E` | Import / export Markdown | Main window |
| `Ctrl/Cmd+Shift+Backspace` | Move note to the trash | Main window, tile |
| `Ctrl/Cmd+W` | Close window | Main window, tile, quick note |
| `Enter` / `E` | Edit tile in place (when viewing) | Desktop tile |
| `Ctrl/Cmd+E` | Toggle inline editing | Desktop tile |
| `Esc` | Finish inline editing | Desktop tile |
| `Ctrl/Cmd+Enter` | Open in main window | Desktop tile |
| `Ctrl/Cmd+Shift+S` | Roll tile up or down | Desktop tile |
| `Ctrl/Cmd+Shift+P` | Toggle always on top | Desktop tile |
| `Ctrl/Cmd+Shift+D` | Toggle pin to desktop | Desktop tile |
| `Ctrl/Cmd+Alt+=` / `-` | Increase / decrease tile opacity | Desktop tile |
| `Ctrl/Cmd+Shift+M` | Toggle Markdown rendering on tiles | Desktop tile |
| `Ctrl/Cmd+Enter` / `Esc` | Save & close (discards if empty) | Quick note |
| `Ctrl/Cmd+Shift+T` | Pin quick note as a desktop tile | Quick note |
| `Ctrl/Cmd+Shift+O` | Open quick note in main window | Quick note |
| `Ctrl/Cmd+S` | Save now | Editor, main window |
| `Ctrl/Cmd+B` / `I` / `Shift+X` | Bold / italic / strikethrough | Editor |
| ``Ctrl+` `` / `Ctrl/Cmd+Shift+K` | Inline code / code block (inline code uses `Ctrl` on every OS) | Editor |
| `Ctrl/Cmd+K` / `Shift+H` | Insert link / toggle heading | Editor |
| `Ctrl/Cmd+Shift+8` / `7` / `L` / `.` | Bullet / ordered / task list / blockquote | Editor |
| `Ctrl/Cmd+Shift+I` / `Shift+V` | Insert image / paste image from clipboard | Editor |

Global shortcuts work even when Floret is in the background. You can rebind
or disable them in *Settings → Shortcuts*:

| Default | Action |
| --- | --- |
| `Ctrl/Cmd+Alt+N` | New quick note |
| `Ctrl/Cmd+Alt+H` | Show or hide all note windows |
| *(unbound)* | Show or hide the main window |

## Where your data lives

| | Windows | macOS | Linux |
| --- | --- | --- | --- |
| Settings | `%APPDATA%\floret\config.json` | `~/Library/Application Support/floret/config.json` | `$XDG_CONFIG_HOME/floret/config.json` (`~/.config/floret`) |
| Notes and images | `%APPDATA%\floret\` | `~/Library/Application Support/floret/` | `$XDG_DATA_HOME/floret/` (`~/.local/share/floret`) |

`FLORET_HOME` overrides both rows. You can also move the notes folder from
*Settings → Storage*. Inside the data folder:

```text
notes/<uuid>.md       note body (plain Markdown)
meta/<uuid>.json      metadata sidecar (color, geometry, category, pin, ...)
images/<uuid>.<ext>   pasted or imported images, referenced as images/<file>
history/<uuid>.jsonl  earlier texts of a note (deleted together with it)
categories.json       category list (so empty categories persist)
.seeded               first-run marker for the welcome note
```

Note ids are UUIDv7, so files sort by creation time. Both the settings file and
the sidecars carry a `schema_version` for future migrations.

## Architecture

Floret is a Cargo workspace of seven crates with strictly one-directional
dependencies:

```text
floret-app  (bin: floret)       GPUI + gpui-kit UI, app state, windows, commands
├── floret-core                 GUI-free domain model, storage, config, i18n, Markdown helpers
├── floret-platform             OS integration: tray, hotkeys, autostart, single instance, PATH, AI tools
└── floret-update               finds, checks and installs new releases

floret-cli  (bin: floret-cli)   GUI-free CLI + `floret-cli mcp` (depends on floret-core, floret-platform & floret-mcp)
floret-mcp                      GUI-free stdio MCP server for AI agents, as a library (depends on floret-core)
xtask                           `cargo xtask`: packages, and installing from source
```

`floret-core`, `floret-platform` and `floret-update` do not depend on each other,
and none of them depends on GPUI. All of their logic is unit-tested on a headless
CI runner.
See **[docs/ARCHITECTURE.md](docs/ARCHITECTURE.md)** for the dependency
diagram, crate boundaries, the on-disk write protocol, per-OS integration
mechanisms and extension points.

## Development

```sh
cargo fmt --all
cargo clippy --workspace --all-targets -- -D warnings
cargo test --workspace
```

[GitHub Actions](.github/workflows/ci.yml) runs `rustfmt`, then Clippy (with
warnings denied), the full test suite and release builds of `floret` and
`floret-cli` on Windows, macOS and Linux for every push and pull request to
`main` that changes more than documentation. No test needs a display, so Linux CI
runs headless without `xvfb`.

- [CHANGELOG.md](CHANGELOG.md): what changed in each version.
- [docs/RELEASING.md](docs/RELEASING.md): how a release is made.
- [SECURITY.md](SECURITY.md): how to report a security problem in private.

## Acknowledgements

Floret's floral sticky-note and desktop-tile experience is inspired by
**[Floral Notepaper](https://github.com/Achilng/floral-notepaper)** (花笺) by
[@Achilng](https://github.com/Achilng), released under the MIT License. Thank
you for the lovely design and workflow that sparked this project.

Floret is an independent, ground-up rewrite in pure Rust on GPUI, with no
WebView. It contains no source code, stylesheets, artwork or translations from
Floral Notepaper. See [NOTICE](NOTICE) for details and for third-party
attributions, such as the bundled [Lucide](https://lucide.dev) icons.

Floret also stands on the shoulders of [GPUI](https://www.gpui.rs/) and
[gpui-component](https://github.com/longbridge/gpui-component) (through
[`gpui-kit`](https://crates.io/crates/gpui-kit)), and of
[markdown-rs](https://github.com/wooorm/markdown-rs),
[tray-icon](https://github.com/tauri-apps/tray-icon),
[global-hotkey](https://github.com/tauri-apps/global-hotkey),
[rfd](https://github.com/PolyMeilex/rfd) and
[arboard](https://github.com/1Password/arboard).

## License

Floret is released under the [MIT License](LICENSE).
Copyright © 2026 Huly. The licenses of the libraries in it are in
[THIRD-PARTY-LICENSES.txt](THIRD-PARTY-LICENSES.txt), which every package contains.
