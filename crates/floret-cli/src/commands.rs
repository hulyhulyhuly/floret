//! Command handlers for `floret-cli`.

use std::io::Read;

use chrono::{DateTime, Utc};
use floret_core::CoreError;
use floret_core::links::LinkGraph;
use floret_core::markdown::{list_tasks, toggle_task_checkbox};
use floret_core::model::{CategoryName, Note, NoteId, display_order};
use floret_core::search::SearchQuery;
use floret_core::storage::{DeleteMode, MAX_IMPORT_BYTES, NoteStore as _};
use floret_platform::single_instance::InstanceMessage;
use serde::Serialize;
use serde_json::json;

use crate::args::{
    AppendArgs, CategoryCommand, Command, CreateArgs, LinkCommand, ListArgs, NoteCommand,
    TaskCommand, TileCommand, UpdateArgs,
};
use crate::context::{Context, LinkEnds, NotifyMode, read_body_source, read_stdin_bounded};
use crate::error::{CliError, CliResult, ErrorKind};
use crate::output::{
    LinkView, NoteDetail, NoteSummary, Report, ShortIds, TaskView, VersionSummary, layer_name,
    link_line, link_table, note_line, note_table, note_text, notified_suffix, task_table,
    time_text, version_table,
};

/// Result of running one command: either a dual JSON/text report or verbatim
/// stdout text (for `note get --body-only`).
pub enum CommandOutput {
    Report(Report),
    Raw(String),
}

pub fn run(command: Command, ctx: &Context, stdin: &mut impl Read) -> CliResult<CommandOutput> {
    match command {
        Command::Info => cmd_info(ctx).map(CommandOutput::Report),
        Command::Note(cmd) => cmd_note(cmd, ctx, stdin),
        Command::Task(cmd) => cmd_task(cmd, ctx).map(CommandOutput::Report),
        Command::Category(cmd) => cmd_category(cmd, ctx).map(CommandOutput::Report),
        Command::Tile(cmd) => cmd_tile(cmd, ctx).map(CommandOutput::Report),
        Command::Link(cmd) => cmd_link(cmd, ctx).map(CommandOutput::Report),
        Command::Mcp { .. } | Command::Setup(_) => {
            unreachable!("handled directly in main, without this context")
        }
    }
}

// ----- info ------------------------------------------------------------

fn cmd_info(ctx: &Context) -> CliResult<Report> {
    let notes = ctx.store.list()?;
    let categories = ctx.store.list_categories()?;
    let open_tile_count = notes.iter().filter(|note| note.tile_open).count();
    let config_path = ctx.config_path.display().to_string();
    let data_dir = ctx.data_dir.display().to_string();
    let note_count = notes.len();
    let category_count = categories.len();

    let json = json!({
        "version": floret_core::VERSION,
        "config_path": config_path,
        "data_dir": data_dir,
        "note_count": note_count,
        "category_count": category_count,
        "open_tile_count": open_tile_count,
        // Same shape as MCP `get_info`; only `mcp` has a read-only mode.
        "read_only": false,
    });
    let text = format!(
        "version:    {}\n\
         config:     {}\n\
         data_dir:   {}\n\
         notes:      {}\n\
         categories: {}\n\
         open_tiles: {}\n",
        floret_core::VERSION,
        config_path,
        data_dir,
        note_count,
        category_count,
        open_tile_count,
    );
    Ok(Report::new(json, text))
}

// ----- note ------------------------------------------------------------

fn cmd_note(cmd: NoteCommand, ctx: &Context, stdin: &mut impl Read) -> CliResult<CommandOutput> {
    match cmd {
        NoteCommand::List(args) => cmd_note_list(&args, ctx).map(CommandOutput::Report),
        NoteCommand::Get { id, body_only } => cmd_note_get(&id, body_only, ctx),
        NoteCommand::Create(args) => cmd_note_create(&args, ctx, stdin).map(CommandOutput::Report),
        NoteCommand::Update(args) => cmd_note_update(&args, ctx, stdin).map(CommandOutput::Report),
        NoteCommand::Append(args) => cmd_note_append(args, ctx, stdin).map(CommandOutput::Report),
        NoteCommand::Delete {
            id,
            permanent,
            if_unmodified_since,
        } => cmd_note_delete(&id, permanent, if_unmodified_since, ctx).map(CommandOutput::Report),
        NoteCommand::History { id, saved_at } => match saved_at {
            None => cmd_note_history(&id, ctx),
            Some(saved_at) => cmd_note_version(&id, saved_at, ctx),
        }
        .map(CommandOutput::Report),
        NoteCommand::Restore {
            id,
            saved_at,
            if_unmodified_since,
        } => cmd_note_restore(&id, saved_at, if_unmodified_since, ctx).map(CommandOutput::Report),
        NoteCommand::Search {
            query,
            category,
            limit,
        } => {
            let args = ListArgs {
                category,
                uncategorized: false,
                pinned: false,
                color: None,
                tile_open: false,
                search: Some(query),
                limit,
            };
            cmd_note_list(&args, ctx).map(CommandOutput::Report)
        }
        NoteCommand::Open { id } => cmd_note_open(&id, ctx).map(CommandOutput::Report),
    }
}

fn cmd_note_list(args: &ListArgs, ctx: &Context) -> CliResult<Report> {
    let mut notes = ctx.store.list()?;
    let short_ids = ShortIds::for_notes(&notes);
    let category_filter = if args.uncategorized {
        Some("")
    } else {
        args.category.as_deref().map(str::trim)
    };
    let search = SearchQuery::parse(args.search.as_deref().unwrap_or(""));
    let links = search.links_among(&notes);

    notes.retain(|note| {
        note.in_category(category_filter)
            && (!args.pinned || note.pinned)
            && args.color.is_none_or(|color| note.color == color)
            && (!args.tile_open || note.tile_open)
            && search.matches(note, &links)
    });
    notes.sort_by(display_order);

    let total = notes.len();
    if let Some(limit) = args.limit {
        notes.truncate(limit);
    }
    let summaries: Vec<NoteSummary> = notes
        .iter()
        .map(|note| NoteSummary::new(note, &short_ids))
        .collect();
    let text = note_table(&summaries);
    let json = json!({
        "notes": summaries,
        "total": total,
    });
    Ok(Report::new(json, text))
}

fn cmd_note_get(query: &str, body_only: bool, ctx: &Context) -> CliResult<CommandOutput> {
    let (id, notes) = ctx.resolve_note(query)?;
    let short_ids = ShortIds::for_notes(&notes);
    let note = ctx.store.load(id)?;
    if body_only {
        return Ok(CommandOutput::Raw(note.body));
    }
    let detail = NoteDetail::new(&note, &short_ids);
    let text = note_text(&detail);
    let json = serde_json::to_value(&detail)
        .map_err(|error| CliError::new(ErrorKind::Io, error.to_string()))?;
    Ok(CommandOutput::Report(Report::new(json, text)))
}

fn cmd_note_create(args: &CreateArgs, ctx: &Context, stdin: &mut impl Read) -> CliResult<Report> {
    let body = read_body_source(&args.body, stdin)?.unwrap_or_default();
    let category = match args.category.as_deref() {
        Some(raw) => normalize_optional_category(raw)?,
        None => String::new(),
    };
    let color = args.color.unwrap_or(ctx.default_note_color);

    let mut note = Note::new(body);
    note.title_override = normalize_title(args.title.as_deref());
    note.category = category;
    note.color = color;
    note.pinned = args.pinned;
    note.tile_open = args.open_tile;

    ctx.store.save(&note)?;
    let stored = ctx.store.load(note.id)?;
    let notes = ctx.store.list()?;
    let short_ids = ShortIds::for_notes(&notes);

    let message = if args.open_tile {
        InstanceMessage::OpenTile(stored.id.to_string())
    } else {
        InstanceMessage::Reload
    };
    let gui_notified = ctx.notify_best_effort(&message);
    let detail = NoteDetail::new(&stored, &short_ids);
    let text = note_line("created", &detail.summary, gui_notified);
    let json = json!({
        "note": detail,
        "gui_notified": gui_notified,
    });
    Ok(Report::new(json, text))
}

fn cmd_note_update(args: &UpdateArgs, ctx: &Context, stdin: &mut impl Read) -> CliResult<Report> {
    let new_body = read_body_source(&args.body, stdin)?;
    let has_title_change = args.title.is_some() || args.clear_title;
    let has_pin_change = args.pin || args.unpin;
    let has_any_change = has_title_change
        || new_body.is_some()
        || args.category.is_some()
        || args.color.is_some()
        || has_pin_change;
    if !has_any_change {
        return Err(CliError::usage(
            "nothing to update: pass at least one of --title, --clear-title, --body, --body-file, --stdin, --category, --color, --pin or --unpin",
        ));
    }

    let new_category = match args.category.as_deref() {
        Some(raw) => Some(normalize_optional_category(raw)?),
        None => None,
    };
    let new_title = if args.clear_title {
        Some(None)
    } else {
        args.title.as_deref().map(|raw| normalize_title(Some(raw)))
    };
    let new_pinned = if args.pin {
        Some(true)
    } else if args.unpin {
        Some(false)
    } else {
        None
    };

    let (id, notes) = ctx.resolve_note(&args.id)?;
    let short_ids = ShortIds::for_notes(&notes);
    let expected = args.if_unmodified_since;

    let (stored, changed) = ctx.store.update_note::<CliError>(id, |note| {
        check_unmodified(note, expected)?;
        let mut changed = false;
        let mut content_edited = false;

        if let Some(title) = new_title
            && note.title_override != title
        {
            note.title_override = title;
            changed = true;
            content_edited = true;
        }
        if let Some(body) = new_body
            && note.body != body
        {
            note.body = body;
            changed = true;
            content_edited = true;
        }
        if let Some(category) = new_category
            && note.category != category
        {
            note.category = category;
            changed = true;
        }
        if let Some(color) = args.color
            && note.color != color
        {
            note.color = color;
            changed = true;
        }
        if let Some(pinned) = new_pinned
            && note.pinned != pinned
        {
            note.pinned = pinned;
            changed = true;
        }
        if content_edited {
            note.touch();
        }
        Ok(changed)
    })?;

    Ok(edit_report("updated", &stored, changed, &short_ids, ctx))
}

/// Tells the app about an edit, unless it changed nothing, and describes the
/// note as stored. `verb` says what a change did.
fn edit_report(
    verb: &str,
    stored: &Note,
    changed: bool,
    short_ids: &ShortIds,
    ctx: &Context,
) -> Report {
    let gui_notified = changed && ctx.notify_best_effort(&InstanceMessage::Reload);
    let detail = NoteDetail::new(stored, short_ids);
    let verb = if changed { verb } else { "unchanged" };
    let text = note_line(verb, &detail.summary, gui_notified);
    let json = json!({
        "note": detail,
        "changed": changed,
        "gui_notified": gui_notified,
    });
    Report::new(json, text)
}

fn cmd_note_append(args: AppendArgs, ctx: &Context, stdin: &mut impl Read) -> CliResult<Report> {
    let addition = if args.stdin {
        read_stdin_bounded(stdin)?
    } else {
        args.text.unwrap_or_default()
    };
    let separator = unescape_separator(&args.separator);
    let (id, notes) = ctx.resolve_note(&args.id)?;
    let short_ids = ShortIds::for_notes(&notes);
    let expected = args.if_unmodified_since;

    let (stored, changed) = ctx.store.update_note::<CliError>(id, |note| {
        check_unmodified(note, expected)?;
        if addition.is_empty() {
            return Ok(false);
        }
        let next_body = append_body(&note.body, &addition, &separator);
        if next_body == note.body {
            return Ok(false);
        }
        if next_body.len() as u64 > MAX_IMPORT_BYTES {
            return Err(CliError::invalid(format!(
                "body after appending is too large ({} bytes; the limit is {MAX_IMPORT_BYTES} bytes)",
                next_body.len()
            )));
        }
        note.body = next_body;
        note.touch();
        Ok(true)
    })?;

    Ok(edit_report("updated", &stored, changed, &short_ids, ctx))
}

fn cmd_note_delete(
    query: &str,
    permanent: bool,
    if_unmodified_since: Option<DateTime<Utc>>,
    ctx: &Context,
) -> CliResult<Report> {
    if permanent && query.trim().parse::<NoteId>().is_err() {
        return Err(CliError::usage(
            "`note delete --permanent` requires a full note UUID rather than a short prefix",
        ));
    }
    let (id, notes) = ctx.resolve_note(query)?;
    let short_ids = ShortIds::for_notes(&notes);
    let short_id = short_ids.of(id);
    let mode = if permanent {
        DeleteMode::Permanent
    } else {
        DeleteMode::Trash
    };
    ctx.store
        .delete_if::<CliError>(id, mode, |note| check_unmodified(note, if_unmodified_since))?;
    let gui_notified = ctx.notify_best_effort(&InstanceMessage::Reload);
    let verb = if permanent {
        "deleted permanently"
    } else {
        "moved to trash"
    };
    let text = format!("{verb} {short_id}{}\n", notified_suffix(gui_notified));
    let json = json!({
        "id": id.to_string(),
        "short_id": short_id,
        "permanent": permanent,
        "gui_notified": gui_notified,
    });
    Ok(Report::new(json, text))
}

fn cmd_note_history(query: &str, ctx: &Context) -> CliResult<Report> {
    let (id, notes) = ctx.resolve_note(query)?;
    let short_id = ShortIds::for_notes(&notes).of(id);
    let versions: Vec<VersionSummary> = ctx
        .store
        .versions(id)?
        .iter()
        .map(VersionSummary::from)
        .collect();
    let text = version_table(&versions);
    let json = json!({
        "id": id.to_string(),
        "short_id": short_id,
        "versions": versions,
    });
    Ok(Report::new(json, text))
}

/// The text of one version: verbatim, or inside a JSON document with `--json`.
fn cmd_note_version(query: &str, saved_at: DateTime<Utc>, ctx: &Context) -> CliResult<Report> {
    let (id, notes) = ctx.resolve_note(query)?;
    let version = ctx
        .store
        .versions(id)?
        .into_iter()
        .find(|version| version.saved_at == saved_at)
        .ok_or(CoreError::VersionNotFound { id, saved_at })?;
    let json = json!({
        "id": id.to_string(),
        "short_id": ShortIds::for_notes(&notes).of(id),
        "saved_at": time_text(version.saved_at),
        "body": version.body,
    });
    Ok(Report::new(json, version.body))
}

fn cmd_note_restore(
    query: &str,
    saved_at: DateTime<Utc>,
    if_unmodified_since: Option<DateTime<Utc>>,
    ctx: &Context,
) -> CliResult<Report> {
    let (id, notes) = ctx.resolve_note(query)?;
    let (stored, changed) = ctx
        .store
        .restore_version::<CliError>(id, saved_at, |note| {
            check_unmodified(note, if_unmodified_since)
        })?;
    let short_ids = ShortIds::for_notes(&notes);
    Ok(edit_report("restored", &stored, changed, &short_ids, ctx))
}

fn cmd_note_open(query: &str, ctx: &Context) -> CliResult<Report> {
    if ctx.notify_mode == NotifyMode::Disabled {
        return Err(CliError::usage(
            "`note open` needs to talk to the running app and cannot be used with --no-notify or a non-default library",
        ));
    }
    let (id, notes) = ctx.resolve_note(query)?;
    let short_ids = ShortIds::for_notes(&notes);
    let short_id = short_ids.of(id);
    let delivered = ctx
        .notify_mode
        .notify(&InstanceMessage::FocusNote(id.to_string()))?;
    if !delivered {
        return Err(CliError::new(
            ErrorKind::AppNotRunning,
            "Floret is not running; start the app to open a note",
        ));
    }
    let text = format!("opened {short_id} in Floret\n");
    let json = json!({
        "id": id.to_string(),
        "short_id": short_id,
        "gui_notified": true,
    });
    Ok(Report::new(json, text))
}

// ----- task ------------------------------------------------------------

fn cmd_task(cmd: TaskCommand, ctx: &Context) -> CliResult<Report> {
    match cmd {
        TaskCommand::List { id } => {
            let (note_id, notes) = ctx.resolve_note(&id)?;
            let short_ids = ShortIds::for_notes(&notes);
            let short_id = short_ids.of(note_id);
            let note = ctx.store.load(note_id)?;
            let tasks: Vec<TaskView> = list_tasks(&note.body)
                .into_iter()
                .map(TaskView::from)
                .collect();
            let text = task_table(&tasks);
            let json = json!({
                "note_id": note_id.to_string(),
                "short_id": short_id,
                "tasks": tasks,
            });
            Ok(Report::new(json, text))
        }
        TaskCommand::Toggle {
            id,
            index,
            if_unmodified_since,
        } => {
            let (note_id, notes) = ctx.resolve_note(&id)?;
            let short_ids = ShortIds::for_notes(&notes);
            let short_id = short_ids.of(note_id);

            let (stored, _) = ctx.store.update_note::<CliError>(note_id, |note| {
                check_unmodified(note, if_unmodified_since)?;
                let Some(next_body) = toggle_task_checkbox(&note.body, index) else {
                    return Err(CliError::not_found(format!(
                        "note {short_id} has no task at index {index}"
                    )));
                };
                note.body = next_body;
                note.touch();
                Ok(true)
            })?;

            let task = list_tasks(&stored.body)
                .into_iter()
                .nth(index)
                .map(TaskView::from)
                .ok_or_else(|| {
                    CliError::new(
                        ErrorKind::Io,
                        format!("task {index} disappeared after toggling"),
                    )
                })?;
            let gui_notified = ctx.notify_best_effort(&InstanceMessage::Reload);
            let mark = if task.checked { "x" } else { " " };
            let text = format!(
                "[{mark}] {} ({short_id} #{index}){}\n",
                task.text,
                notified_suffix(gui_notified),
            );
            let json = json!({
                "note_id": note_id.to_string(),
                "short_id": short_id,
                "task": task,
                "updated_at": time_text(stored.updated_at),
                "gui_notified": gui_notified,
            });
            Ok(Report::new(json, text))
        }
    }
}

// ----- category --------------------------------------------------------

#[derive(Debug, Serialize)]
struct CategoryRow {
    name: String,
    note_count: usize,
}

fn cmd_category(cmd: CategoryCommand, ctx: &Context) -> CliResult<Report> {
    match cmd {
        CategoryCommand::List => {
            let categories = ctx.store.list_categories()?;
            let notes = ctx.store.list()?;
            let rows: Vec<CategoryRow> = categories
                .into_iter()
                .map(|name| {
                    let count = notes
                        .iter()
                        .filter(|note| note.in_category(Some(name.as_str())))
                        .count();
                    CategoryRow {
                        name: name.into_string(),
                        note_count: count,
                    }
                })
                .collect();
            let uncategorized_count = notes.iter().filter(|note| note.is_uncategorized()).count();

            let text = if rows.is_empty() {
                format!("No categories ({uncategorized_count} uncategorized notes).\n")
            } else {
                let width = rows
                    .iter()
                    .map(|row| row.name.chars().count())
                    .chain(["CATEGORY".len()])
                    .max()
                    .unwrap_or(8);
                let mut out = format!("{:width$}  NOTES\n", "CATEGORY");
                for row in &rows {
                    out.push_str(&format!("{:width$}  {}\n", row.name, row.note_count));
                }
                if uncategorized_count > 0 {
                    out.push_str(&format!("\n({uncategorized_count} uncategorized)\n"));
                }
                out
            };
            let json = json!({
                "categories": rows,
                "uncategorized_count": uncategorized_count,
            });
            Ok(Report::new(json, text))
        }
        CategoryCommand::Create { name } => {
            let created = ctx.store.create_category(&name)?;
            let gui_notified = ctx.notify_best_effort(&InstanceMessage::Reload);
            let text = format!(
                "created category {created}{}\n",
                notified_suffix(gui_notified)
            );
            let json = json!({
                "name": created.as_str(),
                "gui_notified": gui_notified,
            });
            Ok(Report::new(json, text))
        }
        CategoryCommand::Rename { old, new } => {
            let updated_notes = ctx.store.rename_category(&old, &new)?;
            let new_name = CategoryName::new(&new)?;
            let gui_notified = ctx.notify_best_effort(&InstanceMessage::Reload);
            let text = format!(
                "renamed category {} -> {} ({updated_notes} notes updated){}\n",
                old.trim(),
                new_name,
                notified_suffix(gui_notified),
            );
            let json = json!({
                "old": old.trim(),
                "new": new_name.as_str(),
                "updated_notes": updated_notes,
                "gui_notified": gui_notified,
            });
            Ok(Report::new(json, text))
        }
        CategoryCommand::Delete { name } => {
            let updated_notes = ctx.store.delete_category(&name)?;
            let gui_notified = ctx.notify_best_effort(&InstanceMessage::Reload);
            let text = format!(
                "deleted category {} ({updated_notes} notes uncategorized){}\n",
                name.trim(),
                notified_suffix(gui_notified),
            );
            let json = json!({
                "name": name.trim(),
                "updated_notes": updated_notes,
                "gui_notified": gui_notified,
            });
            Ok(Report::new(json, text))
        }
    }
}

// ----- tile ------------------------------------------------------------

fn cmd_tile(cmd: TileCommand, ctx: &Context) -> CliResult<Report> {
    match cmd {
        TileCommand::List => {
            let mut notes = ctx.store.list()?;
            let short_ids = ShortIds::for_notes(&notes);
            notes.retain(|note| note.tile_open);
            notes.sort_by(display_order);
            let total = notes.len();
            let summaries: Vec<NoteSummary> = notes
                .iter()
                .map(|note| NoteSummary::new(note, &short_ids))
                .collect();
            let text = if summaries.is_empty() {
                "No open tiles.\n".to_owned()
            } else {
                note_table(&summaries)
            };
            let json = json!({
                "tiles": summaries,
                "total": total,
            });
            Ok(Report::new(json, text))
        }
        TileCommand::Open { id, layer } => {
            let (note_id, notes) = ctx.resolve_note(&id)?;
            let short_ids = ShortIds::for_notes(&notes);
            let (stored, changed) = ctx.store.update_note::<CliError>(note_id, |note| {
                let mut changed = false;
                if !note.tile_open {
                    note.tile_open = true;
                    changed = true;
                }
                if let Some(layer) = layer {
                    let (kind, on_top) = layer.note_fields();
                    if note.kind != kind || note.always_on_top != on_top {
                        note.kind = kind;
                        note.always_on_top = on_top;
                        changed = true;
                    }
                }
                Ok(changed)
            })?;

            // Always notify with OpenTile so an already-marked tile still
            // focuses/reopens in the running app.
            let gui_notified =
                ctx.notify_best_effort(&InstanceMessage::OpenTile(note_id.to_string()));
            let summary = NoteSummary::new(&stored, &short_ids);
            let text = format!(
                "tile open {} ({}) {}{}\n",
                summary.short_id,
                layer_name(summary.layer),
                summary.title.as_deref().unwrap_or("(untitled)"),
                notified_suffix(gui_notified),
            );
            let json = json!({
                "note": summary,
                "changed": changed,
                "gui_notified": gui_notified,
            });
            Ok(Report::new(json, text))
        }
        TileCommand::Close { id } => {
            let (note_id, notes) = ctx.resolve_note(&id)?;
            let short_ids = ShortIds::for_notes(&notes);
            let (stored, changed) = ctx.store.update_note::<CliError>(note_id, |note| {
                if note.tile_open {
                    note.tile_open = false;
                    Ok(true)
                } else {
                    Ok(false)
                }
            })?;

            let gui_notified =
                ctx.notify_best_effort(&InstanceMessage::CloseTile(note_id.to_string()));
            let summary = NoteSummary::new(&stored, &short_ids);
            let text = note_line("tile closed", &summary, gui_notified);
            let json = json!({
                "note": summary,
                "changed": changed,
                "gui_notified": gui_notified,
            });
            Ok(Report::new(json, text))
        }
    }
}

// ----- link ------------------------------------------------------------

fn cmd_link(cmd: LinkCommand, ctx: &Context) -> CliResult<Report> {
    match cmd {
        LinkCommand::List { id } => cmd_link_list(&id, ctx),
        LinkCommand::Add { id, target, label } => cmd_link_add(&id, &target, label.as_deref(), ctx),
        LinkCommand::Remove { id, target } => cmd_link_remove(&id, &target, ctx),
    }
}

fn cmd_link_list(query: &str, ctx: &Context) -> CliResult<Report> {
    let (id, notes) = ctx.resolve_note(query)?;
    let short_ids = ShortIds::for_notes(&notes);
    let links = LinkGraph::of(&notes)
        .linked_with(id)
        .iter()
        .map(|linked| {
            Ok(LinkView::new(
                linked,
                resolved(&notes, linked.id)?,
                &short_ids,
            ))
        })
        .collect::<CliResult<Vec<_>>>()?;
    let text = link_table(&links);
    let json = json!({
        "note": NoteSummary::new(resolved(&notes, id)?, &short_ids),
        "total": links.len(),
        "links": links,
    });
    Ok(Report::new(json, text))
}

fn cmd_link_add(
    query: &str,
    target_query: &str,
    label: Option<&str>,
    ctx: &Context,
) -> CliResult<Report> {
    let ends = ctx.resolve_link(query, target_query)?;
    let (stored, changed) = ctx.store.update_note::<CliError>(ends.id, |note| {
        note.forget_links(|id| !ends.existing.contains(&id));
        Ok(note.link_to(ends.target, label)?)
    })?;
    let verb = if changed { "linked" } else { "already linked" };
    link_report(verb, &stored, &ends, changed, ctx)
}

fn cmd_link_remove(query: &str, target_query: &str, ctx: &Context) -> CliResult<Report> {
    let ends = ctx.resolve_link(query, target_query)?;
    let (stored, changed) = ctx.store.update_note::<CliError>(ends.id, |note| {
        note.forget_links(|id| !ends.existing.contains(&id));
        Ok(note.unlink_from(ends.target))
    })?;
    let verb = if changed { "unlinked" } else { "not linked" };
    let mut report = link_report(verb, &stored, &ends, changed, ctx)?;
    let short_ids = ShortIds::for_notes(&ends.notes);
    let (id, target) = (short_ids.of(ends.id), short_ids.of(ends.target));
    if report.json["linked_in_text"] == true {
        report.text.push_str(&format!(
            "the text of {id} links to {target}; only an edit takes that link back\n"
        ));
    }
    if resolved(&ends.notes, ends.target)?.is_linked_to(ends.id) {
        report.text.push_str(&format!(
            "{target} links to {id}; `link remove {target} {id}` takes that link back\n"
        ));
    }
    Ok(report)
}

/// Tells the app about a link, unless nothing changed, and describes the notes at
/// both ends, the first one as it is `stored` now. `verb` says what happened.
fn link_report(
    verb: &str,
    stored: &Note,
    ends: &LinkEnds,
    changed: bool,
    ctx: &Context,
) -> CliResult<Report> {
    let gui_notified = changed && ctx.notify_best_effort(&InstanceMessage::Reload);
    let short_ids = ShortIds::for_notes(&ends.notes);
    let note = NoteSummary::new(stored, &short_ids);
    let target = NoteSummary::new(resolved(&ends.notes, ends.target)?, &short_ids);
    let linked_in_text = LinkGraph::of(&ends.notes).is_in_text(ends.id, ends.target, &ends.notes);
    let text = link_line(verb, &note, &target, gui_notified);
    let json = json!({
        "note": note,
        "target": target,
        "changed": changed,
        "linked_in_text": linked_in_text,
        "gui_notified": gui_notified,
    });
    Ok(Report::new(json, text))
}

// ----- helpers ---------------------------------------------------------

/// The note among `notes` that a query was resolved to.
fn resolved(notes: &[Note], id: NoteId) -> CliResult<&Note> {
    notes
        .iter()
        .find(|note| note.id == id)
        .ok_or_else(|| CoreError::NoteNotFound(id).into())
}

fn check_unmodified(note: &Note, expected: Option<DateTime<Utc>>) -> CliResult<()> {
    if let Some(expected) = expected
        && note.updated_at > expected
    {
        return Err(CliError::conflict(note.id, note.updated_at, expected));
    }
    Ok(())
}

fn normalize_title(raw: Option<&str>) -> Option<String> {
    raw.map(str::trim)
        .filter(|title| !title.is_empty())
        .map(str::to_owned)
}

fn normalize_optional_category(raw: &str) -> CliResult<String> {
    if raw.trim().is_empty() {
        Ok(String::new())
    } else {
        CategoryName::new(raw)
            .map(CategoryName::into_string)
            .map_err(CliError::from)
    }
}

/// Unescapes `\n`, `\t`, `\r` and `\\` in `--separator`. Unknown escapes stay
/// literal so Windows paths or custom markers are never mangled.
pub fn unescape_separator(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c == '\\' {
            match chars.next() {
                Some('n') => out.push('\n'),
                Some('r') => out.push('\r'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(other) => {
                    out.push('\\');
                    out.push(other);
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

/// Joins `addition` onto `body` with `separator`, skipping the separator when
/// `body` is empty or already ends with it.
pub fn append_body(body: &str, addition: &str, separator: &str) -> String {
    if body.is_empty() {
        return addition.to_owned();
    }
    if separator.is_empty() || body.ends_with(separator) {
        return format!("{body}{addition}");
    }
    format!("{body}{separator}{addition}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn separator_unescapes_standard_sequences_and_keeps_others() {
        assert_eq!(unescape_separator(r"\n"), "\n");
        assert_eq!(unescape_separator(r"\n---\n"), "\n---\n");
        assert_eq!(unescape_separator(r"\r\n\t\\"), "\r\n\t\\");
        assert_eq!(unescape_separator(r"\x\"), r"\x\");
    }

    #[test]
    fn append_body_avoids_leading_or_duplicate_separators() {
        assert_eq!(append_body("", "first", "\n"), "first");
        assert_eq!(append_body("one", "two", "\n"), "one\ntwo");
        assert_eq!(append_body("one\n", "two", "\n"), "one\ntwo");
        assert_eq!(append_body("one", "two", ""), "onetwo");
        assert_eq!(append_body("one\n\n", "two", "\n\n"), "one\n\ntwo");
    }
}
