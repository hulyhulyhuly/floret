# Changelog

What changed in Floret, for the people who use it. The format is based on
[Keep a Changelog](https://keepachangelog.com/en/1.1.0/), and versions follow
[Semantic Versioning](https://semver.org/spec/v2.0.0.html).

The section of a version is also the text of its release on GitHub.

## [Unreleased]

### Added

- A second theme: *Kohaku Gems*, warm stone with seven gems for accents, in light and
  dark, with papers, code colors and fonts (Inter and JetBrains Mono) of its own.
  Choose it in *Settings → Appearance → Theme* or in the command palette. What used to
  be called *Theme* there, light or dark, is now *Color Mode*.
- Inter and JetBrains Mono come with Floret and can be chosen in every theme.
- Six more paper colors: orange, teal, indigo, red, brown and white. The first ten
  colors of the palette have number keys.
- Colors of your own. The + in every palette opens a window with sliders for hue,
  saturation and lightness, a field for the color code, and a view of the paper in
  light and dark windows. The note takes the color at once, and the color stays in the
  palette for other notes. Whatever you pick, Floret keeps the text readable.
- *Settings → Appearance → Paper Tint* makes the paper of all notes paler or stronger.
- `floret-cli`, the AI tools and the search take the new colors, too, and any other
  one by its code: `--color "#7c3aed"`, `color:#7c3aed`.
- Links between notes. Write `[[Title of a note]]` in the text of another one, or
  choose *Copy Link* in the menu of a note and paste it. A click in the preview, or in
  a tile, leads there.
- `Ctrl/Cmd+L`, *Link to a Note…* in the menu of a note and in the command palette:
  links the note to any other one without a change to its text.
- A button in the status bar shows how many notes the open one is linked with, in
  either direction, and leads to them.
- The search finds linked notes: `has:links`, and `links:<id>` for those linked with
  one note.

**Experiments**, which are off until you switch them on under *Settings → Desktop
Tiles*:

- Links between tiles: drag the link icon at the bottom of a tile onto another one.
  Linked tiles light up together and open each other. A click on the icon links
  tiles without dragging, and gathers the linked ones side by side (Windows and
  macOS). A tile that is rolled up shows how many links it has.
- Snapping tiles: a tile that you let go near another one, or near the edge of the
  screen, lines up with it (Windows and macOS).

**For scripts and AI tools**

- `floret-cli link` and the MCP tools `list_links`, `link_notes` and `unlink_notes`
  work with links between notes. They list the links in the text of notes as well.

### Changed

- The menu of a note shows each color next to its name.

### Fixed

- Tables no longer break the longest text of a column into two lines when the UI scale
  is not 100 %.
- A tile on a second monitor comes back to its place after a restart. It opened in the
  middle of the main screen before, and far too big.
- Windows that open on a second monitor with another scale have the right size.

## [1.0.0] - 2026-12-25

The first release. Floret keeps your notes as Markdown files on your own disk, and
shows them where you need them: in a main window, in small windows for quick
notes, or as paper tiles on the desktop. It runs on Windows, macOS and Linux.

### Added

**Writing**

- Edit, split and preview modes. The preview follows while you type.
- GitHub's Markdown: tables, task lists, alerts such as `> [!NOTE]`, and code
  blocks with colors.
- Task boxes that you can tick in the preview, and a count of finished tasks for
  each note.
- A toolbar and keyboard shortcuts for formatting, and images pasted from the
  clipboard.
- Notes are saved while you type.

**On the desktop**

- Any note can be a tile on the desktop, in one of six paper colors and as
  see-through as you like.
- Tiles roll up to their title, can be edited in place, and come back where they
  were after a restart. On Windows and macOS they can stay on top of other
  windows or lie beneath them.
- Quick notes from the tray, or with a shortcut that works in every program (on
  Linux only under X11).

**Finding things**

- Search with phrases, exclusions and filters, for example for open tasks.
- Categories, `#tags` in the text, and pinned notes at the top.
- A command palette (`Ctrl+J`, or `Cmd+J` on macOS) that jumps to any note or
  command.

**Your files**

- Every note is a plain Markdown file that other programs can read and change.
  Floret shows such changes at once.
- Earlier versions of each note, to bring back a text that was overwritten.
- Deleted notes go to the trash of your system.
- Import and export of Markdown, and a notes folder that you can move.
- No account and no telemetry.

**Around it**

- English, Traditional Chinese and Simplified Chinese; light and dark; a text and
  interface size from 75 % to 200 %; your own fonts.
- Start at login, an icon in the tray, and shortcuts that you can change.

**Installing and updating**

- An installer for Windows that needs no administrator rights, a portable version,
  a disk image for Macs with Apple silicon, and an archive with an install script for
  Linux.
- Floret looks for new versions once a day, unless you switch that off, and
  installs one when you say so. Every update is signed.
- Two add-ons that you can choose in the Windows installer or, on every system, in
  the settings: `floret-cli`, a command line for scripts, and an MCP server that
  lets AI tools such as Claude Code, Codex and Gemini work with your notes.

[Unreleased]: https://github.com/hulyhulyhuly/floret/compare/v1.0.0...HEAD
[1.0.0]: https://github.com/hulyhulyhuly/floret/releases/tag/v1.0.0
