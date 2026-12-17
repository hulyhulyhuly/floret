//! Pure text transformations behind the editor's formatting toolbar.
//!
//! Every action takes the full text and a byte-range selection and returns
//! the new text plus the selection to restore. Actions toggle: applying one
//! to already formatted text removes the formatting. Selections are snapped
//! to UTF-8 char boundaries, so any byte offsets coming from the editor are
//! safe to pass in.

use std::ops::Range;

/// A toolbar formatting command.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum FormatAction {
    Bold,
    Italic,
    Strikethrough,
    InlineCode,
    /// ATX heading level, clamped to `1..=6`.
    Heading(u8),
    BulletList,
    OrderedList,
    TaskList,
    Blockquote,
    CodeBlock,
    Link,
    Table,
}

/// Applies `action` to `selection` (byte offsets into `text`, in either
/// order) and returns the new text and the selection to show afterwards.
///
/// - Inline actions wrap the selection (ignoring surrounding whitespace) or,
///   with an empty selection, insert an empty pair of markers around the
///   cursor. If markers already surround the selection, inside or just
///   outside it, they are removed instead.
/// - Line actions (headings, lists, quotes) apply to every line the selection
///   touches, keep indentation and blockquote prefixes, and toggle off when
///   all non-blank lines already have the requested format.
/// - [`FormatAction::CodeBlock`] fences the touched lines, or unfences them if
///   they start and end with a matching fence.
/// - [`FormatAction::Table`] inserts an empty two-column table as its own
///   block after the selection, never overwriting text.
///
/// Inserted line breaks follow the text's existing style (`\r\n` if the text
/// contains any, else `\n`).
pub fn apply_format(
    text: &str,
    selection: Range<usize>,
    action: FormatAction,
) -> (String, Range<usize>) {
    let selection = normalize_selection(text, selection);
    match action {
        FormatAction::Bold => toggle_emphasis(text, selection, Emphasis::Bold),
        FormatAction::Italic => toggle_emphasis(text, selection, Emphasis::Italic),
        FormatAction::Strikethrough => toggle_wrap(text, selection, "~~"),
        FormatAction::InlineCode => toggle_inline_code(text, selection),
        FormatAction::Heading(level) => toggle_heading(text, selection, level.clamp(1, 6)),
        FormatAction::BulletList => toggle_list(text, selection, ListMarker::Bullet),
        FormatAction::OrderedList => toggle_list(text, selection, ListMarker::Ordered),
        FormatAction::TaskList => toggle_list(text, selection, ListMarker::Task),
        FormatAction::Blockquote => toggle_blockquote(text, selection),
        FormatAction::CodeBlock => toggle_code_block(text, selection),
        FormatAction::Link => toggle_link(text, selection),
        FormatAction::Table => insert_table(text, selection),
    }
}

// ---------------------------------------------------------------------------
// Selection and edit helpers
// ---------------------------------------------------------------------------

fn normalize_selection(text: &str, selection: Range<usize>) -> Range<usize> {
    let (start, end) = if selection.start <= selection.end {
        (selection.start, selection.end)
    } else {
        (selection.end, selection.start)
    };
    floor_char_boundary(text, start)..ceil_char_boundary(text, end)
}

fn floor_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

fn ceil_char_boundary(text: &str, index: usize) -> usize {
    let mut index = index.min(text.len());
    while !text.is_char_boundary(index) {
        index += 1;
    }
    index
}

/// Shrinks `range` to exclude surrounding whitespace; an all-whitespace range
/// collapses to its start.
fn trim_range(text: &str, range: Range<usize>) -> Range<usize> {
    let slice = &text[range.clone()];
    let trimmed = slice.trim();
    if trimmed.is_empty() {
        return range.start..range.start;
    }
    let start = range.start + (slice.len() - slice.trim_start().len());
    start..start + trimmed.len()
}

fn line_ending(text: &str) -> &'static str {
    if text.contains("\r\n") { "\r\n" } else { "\n" }
}

fn break_len_after(text: &str, pos: usize) -> usize {
    let rest = &text[pos..];
    if rest.starts_with("\r\n") {
        2
    } else {
        usize::from(rest.starts_with('\n'))
    }
}

fn break_len_before(text: &str, pos: usize) -> usize {
    let head = &text[..pos];
    if head.ends_with("\r\n") {
        2
    } else {
        usize::from(head.ends_with('\n'))
    }
}

fn leading_run(s: &str, byte: u8) -> usize {
    s.bytes().take_while(|&b| b == byte).count()
}

fn trailing_run(s: &str, byte: u8) -> usize {
    s.bytes().rev().take_while(|&b| b == byte).count()
}

/// Replaces `range` with `insert`.
fn splice(text: &str, range: Range<usize>, insert: &str) -> String {
    let mut out = String::with_capacity(text.len() - range.len() + insert.len());
    out.push_str(&text[..range.start]);
    out.push_str(insert);
    out.push_str(&text[range.end..]);
    out
}

/// A replacement of `range` by `insert`. Lists of edits are sorted and
/// non-overlapping.
struct Edit {
    range: Range<usize>,
    insert: String,
}

impl Edit {
    fn new(range: Range<usize>, insert: impl Into<String>) -> Self {
        Self {
            range,
            insert: insert.into(),
        }
    }
}

fn apply_edits(text: &str, edits: &[Edit]) -> String {
    let mut out = String::with_capacity(text.len() + edits.len() * 8);
    let mut copied = 0;
    for edit in edits {
        out.push_str(&text[copied..edit.range.start]);
        out.push_str(&edit.insert);
        copied = edit.range.end;
    }
    out.push_str(&text[copied..]);
    out
}

/// Maps an offset in the original text to the edited text. An offset inside
/// a replaced range moves to the end of its replacement, and one at an
/// insertion point moves past the insertion, so a cursor at the start of a
/// line ends up after a newly inserted list marker.
fn map_offset(edits: &[Edit], pos: usize) -> usize {
    let (mut removed, mut added) = (0, 0);
    for edit in edits {
        if pos < edit.range.start {
            break;
        }
        if pos < edit.range.end {
            return edit.range.start - removed + added + edit.insert.len();
        }
        removed += edit.range.len();
        added += edit.insert.len();
    }
    pos - removed + added
}

fn apply_line_edits(text: &str, edits: &[Edit], selection: Range<usize>) -> (String, Range<usize>) {
    let start = map_offset(edits, selection.start);
    let end = map_offset(edits, selection.end).max(start);
    (apply_edits(text, edits), start..end)
}

// ---------------------------------------------------------------------------
// Inline formatting
// ---------------------------------------------------------------------------

#[derive(Clone, Copy)]
enum Emphasis {
    Bold,
    Italic,
}

impl Emphasis {
    const fn marker(self) -> &'static str {
        match self {
            Self::Bold => "**",
            Self::Italic => "*",
        }
    }

    /// Whether a delimiter run of `run` characters (capped at 3) carries this
    /// emphasis: `*x*` is italic, `**x**` bold, `***x***` both.
    const fn present_in(self, run: usize) -> bool {
        match self {
            Self::Bold => run >= 2,
            Self::Italic => run == 1 || run == 3,
        }
    }
}

fn toggle_emphasis(text: &str, selection: Range<usize>, kind: Emphasis) -> (String, Range<usize>) {
    let inner = trim_range(text, selection);
    let content = &text[inner.clone()];
    let before = &text[..inner.start];
    let after = &text[inner.end..];
    let need = kind.marker().len();

    for delimiter in *b"*_" {
        // Underscores only delimit emphasis at word boundaries
        // (`snake_case` is not emphasis), so require that for `_`.
        let boundary_ok = |left: &str, right: &str| {
            delimiter == b'*'
                || (!left.chars().next_back().is_some_and(char::is_alphanumeric)
                    && !right.chars().next().is_some_and(char::is_alphanumeric))
        };

        // Markers selected along with the text: `[**bold**]`.
        let lead = leading_run(content, delimiter);
        if lead < content.len() {
            let run = lead.min(trailing_run(content, delimiter)).min(3);
            if kind.present_in(run) && boundary_ok(before, after) {
                let unwrapped = &content[need..content.len() - need];
                let new_text = splice(text, inner.clone(), unwrapped);
                return (new_text, inner.start..inner.start + unwrapped.len());
            }
        }

        // Markers just outside the selection: `**[bold]**`.
        let run = trailing_run(before, delimiter)
            .min(leading_run(after, delimiter))
            .min(3);
        if kind.present_in(run) && boundary_ok(&before[..before.len() - run], &after[run..]) {
            let outer = inner.start - need..inner.end + need;
            let new_text = splice(text, outer, content);
            return (new_text, inner.start - need..inner.end - need);
        }
    }

    wrap(text, inner, kind.marker(), kind.marker())
}

/// Toggles a fixed, symmetric marker such as `~~`.
fn toggle_wrap(text: &str, selection: Range<usize>, marker: &str) -> (String, Range<usize>) {
    let inner = trim_range(text, selection);
    let content = &text[inner.clone()];

    if content.len() > 2 * marker.len() && content.starts_with(marker) && content.ends_with(marker)
    {
        let unwrapped = &content[marker.len()..content.len() - marker.len()];
        let new_text = splice(text, inner.clone(), unwrapped);
        return (new_text, inner.start..inner.start + unwrapped.len());
    }
    if text[..inner.start].ends_with(marker) && text[inner.end..].starts_with(marker) {
        let outer = inner.start - marker.len()..inner.end + marker.len();
        let new_text = splice(text, outer, content);
        return (
            new_text,
            inner.start - marker.len()..inner.end - marker.len(),
        );
    }
    wrap(text, inner, marker, marker)
}

/// Surrounds `inner` with `open` and `close`, selecting the original text
/// (or placing the cursor between the markers when `inner` is empty).
fn wrap(text: &str, inner: Range<usize>, open: &str, close: &str) -> (String, Range<usize>) {
    let content = &text[inner.clone()];
    let new_text = splice(text, inner.clone(), &format!("{open}{content}{close}"));
    let start = inner.start + open.len();
    (new_text, start..start + content.len())
}

fn toggle_inline_code(text: &str, selection: Range<usize>) -> (String, Range<usize>) {
    let inner = trim_range(text, selection);
    let content = &text[inner.clone()];

    // Selected with its backticks: "`code`" or "`` a`b ``".
    let lead = leading_run(content, b'`');
    if lead > 0 && lead < content.len() && lead == trailing_run(content, b'`') {
        let mut code = &content[lead..content.len() - lead];
        if code.len() >= 2
            && code.starts_with(' ')
            && code.ends_with(' ')
            && !code.trim().is_empty()
        {
            code = &code[1..code.len() - 1];
        }
        let new_text = splice(text, inner.clone(), code);
        return (new_text, inner.start..inner.start + code.len());
    }

    // Cursor or selection between backticks: "`|code|`".
    let run = trailing_run(&text[..inner.start], b'`');
    if run > 0 && run == leading_run(&text[inner.end..], b'`') {
        let new_text = splice(text, inner.start - run..inner.end + run, content);
        return (new_text, inner.start - run..inner.end - run);
    }

    // The fence must be longer than any backtick run in the code, and padded
    // with spaces when the code itself starts or ends with a backtick.
    let longest_run = content.split(|c| c != '`').map(str::len).max().unwrap_or(0);
    let fence = "`".repeat(longest_run + 1);
    let pad = if content.starts_with('`') || content.ends_with('`') {
        " "
    } else {
        ""
    };
    wrap(
        text,
        inner,
        &format!("{fence}{pad}"),
        &format!("{pad}{fence}"),
    )
}

fn toggle_link(text: &str, selection: Range<usize>) -> (String, Range<usize>) {
    const URL_PLACEHOLDER: &str = "url";
    let inner = trim_range(text, selection);
    let content = &text[inner.clone()];

    if content.is_empty() {
        let new_text = splice(text, inner.clone(), &format!("[]({URL_PLACEHOLDER})"));
        return (new_text, inner.start + 1..inner.start + 1);
    }
    if let Some(label) = link_label(content) {
        let new_text = splice(text, inner.clone(), label);
        return (new_text, inner.start..inner.start + label.len());
    }
    if looks_like_url(content) {
        // The selection is the destination; place the cursor in the label.
        let new_text = splice(text, inner.clone(), &format!("[]({content})"));
        return (new_text, inner.start + 1..inner.start + 1);
    }
    let new_text = splice(
        text,
        inner.clone(),
        &format!("[{content}]({URL_PLACEHOLDER})"),
    );
    let url_start = inner.start + 1 + content.len() + 2;
    (new_text, url_start..url_start + URL_PLACEHOLDER.len())
}

/// The label of a single inline link `[label](destination)`; `None` for
/// anything else, including several links in a row.
fn link_label(content: &str) -> Option<&str> {
    let body = content.strip_prefix('[')?.strip_suffix(')')?;
    let (label, destination) = body.split_once("](")?;
    let single = !label.contains(['[', ']']) && !destination.contains("](");
    single.then_some(label)
}

fn looks_like_url(text: &str) -> bool {
    const SCHEMES: [&str; 4] = ["http://", "https://", "mailto:", "www."];
    !text.contains(char::is_whitespace)
        && SCHEMES.iter().any(|scheme| {
            text.get(..scheme.len())
                .is_some_and(|head| head.eq_ignore_ascii_case(scheme))
        })
}

// ---------------------------------------------------------------------------
// Line formatting
// ---------------------------------------------------------------------------

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ListMarker {
    Bullet,
    Ordered,
    Task,
}

/// Structure of one line: `<indent and blockquote markers><list marker><heading marker>text`.
#[derive(Debug)]
struct LineInfo {
    /// Absolute range of the line's content, excluding the line break.
    range: Range<usize>,
    /// Length of leading whitespace and blockquote markers.
    head: usize,
    quoted: bool,
    list: Option<(ListMarker, usize)>,
    /// Heading level and marker length, after any list marker.
    heading: Option<(u8, usize)>,
    blank: bool,
}

impl LineInfo {
    fn parse(text: &str, range: Range<usize>) -> Self {
        let line = &text[range.clone()];
        let bytes = line.as_bytes();
        let mut head = 0;
        let mut quoted = false;
        loop {
            while matches!(bytes.get(head), Some(b' ' | b'\t')) {
                head += 1;
            }
            if bytes.get(head) == Some(&b'>') {
                quoted = true;
                head += 1;
            } else {
                break;
            }
        }
        let list = parse_list_marker(&line[head..]);
        let list_len = list.map_or(0, |(_, len)| len);
        let heading = parse_heading(&line[head + list_len..]);
        Self {
            range,
            head,
            quoted,
            list,
            heading,
            blank: line.trim().is_empty(),
        }
    }

    fn list_kind(&self) -> Option<ListMarker> {
        self.list.map(|(kind, _)| kind)
    }

    /// Absolute range of the list marker (empty, at the content start, if
    /// there is none).
    fn list_range(&self) -> Range<usize> {
        let start = self.range.start + self.head;
        start..start + self.list.map_or(0, |(_, len)| len)
    }
}

fn parse_list_marker(rest: &str) -> Option<(ListMarker, usize)> {
    let bytes = rest.as_bytes();
    let (kind, marker_len) = match bytes.first()? {
        b'-' | b'*' | b'+' => (ListMarker::Bullet, 1),
        b'0'..=b'9' => {
            let digits = leading_digits(bytes);
            if digits > 9 || !matches!(bytes.get(digits), Some(b'.' | b')')) {
                return None;
            }
            (ListMarker::Ordered, digits + 1)
        }
        _ => return None,
    };
    match bytes.get(marker_len) {
        None => return Some((kind, marker_len)),
        Some(b' ' | b'\t') => {}
        Some(_) => return None,
    }
    let len = marker_len + 1;
    let tail = &bytes[len..];
    let is_task = tail.len() >= 3
        && tail[0] == b'['
        && matches!(tail[1], b' ' | b'x' | b'X')
        && tail[2] == b']'
        && matches!(tail.get(3), None | Some(b' ' | b'\t'));
    if is_task {
        Some((ListMarker::Task, len + 3 + usize::from(tail.len() > 3)))
    } else {
        Some((kind, len))
    }
}

fn leading_digits(bytes: &[u8]) -> usize {
    bytes.iter().take_while(|b| b.is_ascii_digit()).count()
}

fn parse_heading(rest: &str) -> Option<(u8, usize)> {
    let hashes = leading_run(rest, b'#');
    if !(1..=6).contains(&hashes) {
        return None;
    }
    let level = u8::try_from(hashes).ok()?;
    match rest.as_bytes().get(hashes) {
        None => Some((level, hashes)),
        Some(b' ' | b'\t') => Some((level, hashes + 1)),
        Some(_) => None,
    }
}

/// Lines touched by `selection`. A non-empty selection ending right at the
/// start of a line does not include that line, matching how editors treat
/// a selection of whole lines.
fn covered_lines(text: &str, selection: &Range<usize>) -> Vec<LineInfo> {
    let mut start = text[..selection.start].rfind('\n').map_or(0, |i| i + 1);
    let last = if selection.end > selection.start && text[..selection.end].ends_with('\n') {
        selection.end - 1
    } else {
        selection.end
    };

    let mut lines = Vec::new();
    loop {
        let newline = text[start..].find('\n').map(|i| start + i);
        let end = match newline {
            Some(i) if i > start && text.as_bytes()[i - 1] == b'\r' => i - 1,
            Some(i) => i,
            None => text.len(),
        };
        lines.push(LineInfo::parse(text, start..end));
        match newline {
            Some(i) if i < last => start = i + 1,
            _ => break,
        }
    }
    lines
}

/// Lines an action applies to: the non-blank ones, or all of them when every
/// line is blank (so a cursor on an empty line still gets a marker).
fn target_lines(lines: &[LineInfo]) -> Vec<&LineInfo> {
    let non_blank: Vec<&LineInfo> = lines.iter().filter(|line| !line.blank).collect();
    if non_blank.is_empty() {
        lines.iter().collect()
    } else {
        non_blank
    }
}

fn toggle_heading(text: &str, selection: Range<usize>, level: u8) -> (String, Range<usize>) {
    let lines = covered_lines(text, &selection);
    let targets = target_lines(&lines);
    let remove = targets
        .iter()
        .all(|line| line.heading.is_some_and(|(current, _)| current == level));
    let marker = format!("{} ", "#".repeat(usize::from(level)));

    let edits: Vec<Edit> = targets
        .iter()
        .map(|line| {
            let start = line.list_range().end;
            let range = start..start + line.heading.map_or(0, |(_, len)| len);
            Edit::new(range, if remove { "" } else { marker.as_str() })
        })
        .collect();
    apply_line_edits(text, &edits, selection)
}

fn toggle_list(text: &str, selection: Range<usize>, kind: ListMarker) -> (String, Range<usize>) {
    let lines = covered_lines(text, &selection);
    let targets = target_lines(&lines);
    let remove = targets.iter().all(|line| line.list_kind() == Some(kind));

    let mut edits = Vec::new();
    for (index, line) in targets.iter().enumerate() {
        let range = line.list_range();
        let marker = if remove {
            String::new()
        } else {
            match kind {
                ListMarker::Bullet => "- ".to_owned(),
                ListMarker::Ordered => format!("{}. ", index + 1),
                // Existing tasks keep their checked state.
                ListMarker::Task if line.list_kind() == Some(ListMarker::Task) => continue,
                ListMarker::Task => "- [ ] ".to_owned(),
            }
        };
        edits.push(Edit::new(range, marker));
    }
    apply_line_edits(text, &edits, selection)
}

fn toggle_blockquote(text: &str, selection: Range<usize>) -> (String, Range<usize>) {
    let lines = covered_lines(text, &selection);
    let targets = target_lines(&lines);
    let remove = targets.iter().all(|line| line.quoted);

    let edits: Vec<Edit> = if remove {
        lines
            .iter()
            .filter(|line| line.quoted)
            .map(|line| {
                let line_text = &text[line.range.clone()];
                let marker = line.range.start + line_text.find('>').unwrap_or(0);
                let len = 1 + usize::from(text[marker + 1..].starts_with(' '));
                Edit::new(marker..marker + len, "")
            })
            .collect()
    } else {
        // Quote every touched line, blank ones included, so the quote is not
        // split into several. Blank lines get no trailing space.
        let single = lines.len() == 1;
        lines
            .iter()
            .map(|line| {
                let marker = if line.blank && !single { ">" } else { "> " };
                Edit::new(line.range.start..line.range.start, marker)
            })
            .collect()
    };
    apply_line_edits(text, &edits, selection)
}

fn toggle_code_block(text: &str, selection: Range<usize>) -> (String, Range<usize>) {
    let lines = covered_lines(text, &selection);
    let (Some(first), Some(last)) = (lines.first(), lines.last()) else {
        return (text.to_owned(), selection);
    };

    if lines.len() >= 2
        && let Some((fence_char, fence_len)) = opening_fence(&text[first.range.clone()])
        && is_closing_fence(&text[last.range.clone()], fence_char, fence_len)
    {
        let content_start = first.range.end + break_len_after(text, first.range.end);
        let (new_text, content_len) = if lines.len() == 2 {
            (splice(text, first.range.start..last.range.end, ""), 0)
        } else {
            let content_end = last.range.start - break_len_before(text, last.range.start);
            let content = &text[content_start..content_end];
            (
                splice(text, first.range.start..last.range.end, content),
                content.len(),
            )
        };
        let start = first.range.start;
        return (new_text, start..start + content_len);
    }

    // Fences inside a blockquote need the same `>` prefix to stay inside it.
    let first_text = &text[first.range.clone()];
    let prefix = if first.quoted {
        let quote_end = first_text[..first.head].rfind('>').map_or(0, |i| i + 1);
        format!("{} ", &first_text[..quote_end])
    } else {
        String::new()
    };
    // A fence must be longer than any backtick fence inside the content.
    let longest = lines
        .iter()
        .map(|line| leading_run(&text[line.range.start + line.head..line.range.end], b'`'))
        .max()
        .unwrap_or(0);
    let fence = "`".repeat(longest.max(2) + 1);
    let eol = line_ending(text);
    let open = format!("{prefix}{fence}{eol}");
    let close = format!("{eol}{prefix}{fence}");

    let edits = [
        Edit::new(first.range.start..first.range.start, open.clone()),
        Edit::new(last.range.end..last.range.end, close),
    ];
    let new_text = apply_edits(text, &edits);
    let new_selection = if selection.is_empty() {
        let cursor = selection.start + open.len();
        cursor..cursor
    } else {
        first.range.start + open.len()..last.range.end + open.len()
    };
    (new_text, new_selection)
}

fn opening_fence(line: &str) -> Option<(u8, usize)> {
    let rest = line.trim_start_matches([' ', '\t', '>']);
    let fence_char = *rest.as_bytes().first()?;
    if fence_char != b'`' && fence_char != b'~' {
        return None;
    }
    let len = leading_run(rest, fence_char);
    // Backtick fences cannot have backticks in their info string.
    let valid = len >= 3 && !(fence_char == b'`' && rest[len..].contains('`'));
    valid.then_some((fence_char, len))
}

fn is_closing_fence(line: &str, fence_char: u8, min_len: usize) -> bool {
    let rest = line.trim_start_matches([' ', '\t', '>']);
    let len = leading_run(rest, fence_char);
    len >= min_len && rest[len..].trim().is_empty()
}

/// Inserts an empty two-column table as its own block after the line holding
/// the end of the selection (or in place of that line if it is blank), and
/// puts the cursor in the first header cell.
fn insert_table(text: &str, selection: Range<usize>) -> (String, Range<usize>) {
    const FIRST_CELL_OFFSET: usize = 2; // "| " — the cursor lands after this.
    let eol = line_ending(text);
    let table = ["|  |  |", "| --- | --- |", "|  |  |"].join(eol);

    let lines = covered_lines(text, &selection);
    let Some(line) = lines.last() else {
        return (text.to_owned(), selection);
    };
    let is_blank = |range: Range<usize>| text[range].trim().is_empty();

    let previous_line_blank = || {
        if line.range.start == 0 {
            return true;
        }
        let prev_end = line.range.start - break_len_before(text, line.range.start);
        let prev_start = text[..prev_end].rfind('\n').map_or(0, |i| i + 1);
        is_blank(prev_start..prev_end)
    };
    let next_line_non_blank = {
        let next_start = line.range.end + break_len_after(text, line.range.end);
        let has_next = next_start > line.range.end;
        let next_end = text[next_start..]
            .find('\n')
            .map_or(text.len(), |i| next_start + i);
        has_next && !is_blank(next_start..next_end)
    };

    let (range, prefix) = if line.blank {
        let prefix = if previous_line_blank() { "" } else { eol };
        (line.range.clone(), prefix.to_owned())
    } else {
        (line.range.end..line.range.end, format!("{eol}{eol}"))
    };
    let suffix = if next_line_non_blank { eol } else { "" };

    let insert = format!("{prefix}{table}{suffix}");
    let cursor = range.start + prefix.len() + FIRST_CELL_OFFSET;
    (splice(text, range, &insert), cursor..cursor)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Applies `action` to a text whose selection is marked with `[` and `]`
    /// (or a single `|` for a cursor) and renders the result the same way.
    fn run(marked: &str, action: FormatAction) -> String {
        let (text, selection) = unmark(marked);
        let (out, sel) = apply_format(&text, selection, action);
        mark(&out, sel)
    }

    fn unmark(marked: &str) -> (String, Range<usize>) {
        if let Some(cursor) = marked.find('|')
            && !marked.contains('[')
        {
            let text = marked.replacen('|', "", 1);
            return (text, cursor..cursor);
        }
        let start = marked.find('[').expect("selection start");
        let text = marked.replacen('[', "", 1);
        let end = text.rfind(']').expect("selection end");
        let text = format!("{}{}", &text[..end], &text[end + 1..]);
        (text, start..end)
    }

    fn mark(text: &str, selection: Range<usize>) -> String {
        assert!(text.is_char_boundary(selection.start) && text.is_char_boundary(selection.end));
        if selection.is_empty() {
            format!("{}|{}", &text[..selection.start], &text[selection.start..])
        } else {
            format!(
                "{}[{}]{}",
                &text[..selection.start],
                &text[selection.clone()],
                &text[selection.end..]
            )
        }
    }

    // Markers in test inputs: `[`/`]` delimit a selection, `|` is a cursor.
    // Inputs therefore avoid literal brackets except where a test builds the
    // text by hand.

    #[test]
    fn bold_wraps_and_unwraps() {
        assert_eq!(
            run("say [hello] now", FormatAction::Bold),
            "say **[hello]** now"
        );
        assert_eq!(
            run("say **[hello]** now", FormatAction::Bold),
            "say [hello] now"
        );
        assert_eq!(
            run("say [**hello**] now", FormatAction::Bold),
            "say [hello] now"
        );
        assert_eq!(
            run("say __[hello]__ now", FormatAction::Bold),
            "say [hello] now"
        );
    }

    #[test]
    fn bold_ignores_selected_whitespace() {
        assert_eq!(run("a[ word ]b", FormatAction::Bold), "a **[word]** b");
        assert_eq!(run("a[   ]b", FormatAction::Bold), "a**|**   b");
    }

    #[test]
    fn empty_selection_inserts_marker_pair_and_toggles_back() {
        assert_eq!(run("x|y", FormatAction::Bold), "x**|**y");
        assert_eq!(run("x**|**y", FormatAction::Bold), "x|y");
        assert_eq!(run("|", FormatAction::Italic), "*|*");
        assert_eq!(run("~~|~~", FormatAction::Strikethrough), "|");
    }

    #[test]
    fn italic_and_bold_compose() {
        assert_eq!(run("[x]", FormatAction::Italic), "*[x]*");
        assert_eq!(run("*[x]*", FormatAction::Italic), "[x]");
        assert_eq!(run("**[x]**", FormatAction::Italic), "***[x]***");
        assert_eq!(run("***[x]***", FormatAction::Italic), "**[x]**");
        assert_eq!(run("***[x]***", FormatAction::Bold), "*[x]*");
        assert_eq!(run("*[x]*", FormatAction::Bold), "***[x]***");
        assert_eq!(run("_[x]_", FormatAction::Italic), "[x]");
    }

    #[test]
    fn underscores_inside_words_are_not_emphasis() {
        assert_eq!(
            run("snake_[case]_name", FormatAction::Italic),
            "snake_*[case]*_name"
        );
    }

    #[test]
    fn strikethrough_and_inline_code() {
        assert_eq!(run("[gone]", FormatAction::Strikethrough), "~~[gone]~~");
        assert_eq!(run("[~~gone~~]", FormatAction::Strikethrough), "[gone]");
        assert_eq!(run("~~[gone]~~", FormatAction::Strikethrough), "[gone]");
        assert_eq!(
            run("run [ls -la] now", FormatAction::InlineCode),
            "run `[ls -la]` now"
        );
        assert_eq!(
            run("run `[ls -la]` now", FormatAction::InlineCode),
            "run [ls -la] now"
        );
        assert_eq!(
            run("run [`ls -la`] now", FormatAction::InlineCode),
            "run [ls -la] now"
        );
        assert_eq!(run("x|y", FormatAction::InlineCode), "x`|`y");
        assert_eq!(run("x`|`y", FormatAction::InlineCode), "x|y");
    }

    #[test]
    fn inline_code_escapes_backticks_in_content() {
        let text = "a`b";
        let (out, sel) = apply_format(text, 0..3, FormatAction::InlineCode);
        assert_eq!(out, "``a`b``");
        assert_eq!(&out[sel], "a`b");
        let (back, back_sel) = apply_format(&out, 0..out.len(), FormatAction::InlineCode);
        assert_eq!(back, "a`b");
        assert_eq!(back_sel, 0..3);

        let (padded, sel) = apply_format("`x", 0..2, FormatAction::InlineCode);
        assert_eq!(padded, "`` `x ``");
        assert_eq!(&padded[sel], "`x");
        let (unpadded, _) = apply_format(&padded, 0..padded.len(), FormatAction::InlineCode);
        assert_eq!(unpadded, "`x");
    }

    #[test]
    fn selections_snap_to_char_boundaries_and_accept_reversed_ranges() {
        let text = "前後文";
        // Byte 1 and 7 are inside "前" and "文"; the selection widens to whole
        // chars. Editors report backward selections with start > end.
        let backward = Range { start: 7, end: 1 };
        let (out, sel) = apply_format(text, backward, FormatAction::Bold);
        assert_eq!(out, "**前後文**");
        assert_eq!(&out[sel], "前後文");

        let (out, sel) = apply_format(text, 100..100, FormatAction::Italic);
        assert_eq!(out, "前後文**");
        assert_eq!(sel, 10..10);
    }

    #[test]
    fn link_variants() {
        assert_eq!(run("see |", FormatAction::Link), "see [|](url)");
        assert_eq!(
            run("see [docs] now", FormatAction::Link),
            "see [docs]([url]) now"
        );
        assert_eq!(
            run("go [https://example.com/a] now", FormatAction::Link),
            "go [|](https://example.com/a) now"
        );
    }

    #[test]
    fn link_does_not_unwrap_two_adjacent_links() {
        let text = "[a](b) and [c](d)";
        let (out, sel) = apply_format(text, 0..text.len(), FormatAction::Link);
        assert_eq!(out, format!("[{text}](url)"));
        assert_eq!(&out[sel], "url");
    }

    #[test]
    fn link_unwraps_existing_link() {
        let text = "see [docs](https://x.y) now";
        let start = text.find('[').expect("link");
        let end = text.find(')').expect("link") + 1;
        let (out, sel) = apply_format(text, start..end, FormatAction::Link);
        assert_eq!(out, "see docs now");
        assert_eq!(&out[sel], "docs");
    }

    #[test]
    fn link_selects_url_placeholder() {
        let (out, sel) = apply_format("docs", 0..4, FormatAction::Link);
        assert_eq!(out, "[docs](url)");
        assert_eq!(&out[sel], "url");

        let (out, sel) = apply_format("WWW.example.com", 0..15, FormatAction::Link);
        assert_eq!(out, "[](WWW.example.com)");
        assert_eq!(sel, 1..1);
    }

    #[test]
    fn heading_sets_replaces_and_toggles() {
        assert_eq!(run("tit|le", FormatAction::Heading(2)), "## tit|le");
        assert_eq!(run("## tit|le", FormatAction::Heading(2)), "tit|le");
        assert_eq!(run("# tit|le", FormatAction::Heading(3)), "### tit|le");
        assert_eq!(run("|", FormatAction::Heading(1)), "# |");
        assert_eq!(
            run("x|", FormatAction::Heading(0)),
            "# x|",
            "level 0 clamps to 1"
        );
        assert_eq!(
            run("x|", FormatAction::Heading(9)),
            "###### x|",
            "level 9 clamps to 6"
        );
        assert_eq!(run("> quote|d", FormatAction::Heading(1)), "> # quote|d");
        assert_eq!(run("- ite|m", FormatAction::Heading(2)), "- ## ite|m");
    }

    #[test]
    fn heading_cursor_inside_marker_moves_to_content() {
        assert_eq!(run("#|# title", FormatAction::Heading(2)), "|title");
        assert_eq!(run("#|# title", FormatAction::Heading(1)), "# |title");
    }

    #[test]
    fn bullet_list_over_multiple_lines() {
        assert_eq!(
            run("[one\ntwo\n\nthree]", FormatAction::BulletList),
            "- [one\n- two\n\n- three]"
        );
        assert_eq!(
            run("[- one\n- two]", FormatAction::BulletList),
            "[one\ntwo]"
        );
        assert_eq!(
            run("[1. one\n* two]", FormatAction::BulletList),
            "- [one\n- two]"
        );
    }

    #[test]
    fn selection_ending_at_line_start_excludes_that_line() {
        assert_eq!(run("[one\n]two", FormatAction::BulletList), "- [one\n]two");
    }

    #[test]
    fn ordered_list_numbers_lines() {
        assert_eq!(
            run("[a\nb\nc]", FormatAction::OrderedList),
            "1. [a\n2. b\n3. c]"
        );
        assert_eq!(run("[1. a\n2) b]", FormatAction::OrderedList), "[a\nb]");
        assert_eq!(
            run("  - nest|ed", FormatAction::OrderedList),
            "  1. nest|ed"
        );
    }

    #[test]
    fn task_list_converts_and_preserves_checked_items() {
        let text = "- [x] done\n- todo\nplain";
        let (out, _) = apply_format(text, 0..text.len(), FormatAction::TaskList);
        assert_eq!(out, "- [x] done\n- [ ] todo\n- [ ] plain");
        let (back, _) = apply_format(&out, 0..out.len(), FormatAction::TaskList);
        assert_eq!(back, "done\ntodo\nplain");
        assert_eq!(run("|", FormatAction::TaskList), "- [ ] |");
    }

    #[test]
    fn list_markers_respect_blockquotes_and_crlf() {
        assert_eq!(run("> ite|m", FormatAction::BulletList), "> - ite|m");
        let text = "a\r\nb\r\n";
        let (out, sel) = apply_format(text, 0..4, FormatAction::BulletList);
        assert_eq!(out, "- a\r\n- b\r\n");
        assert_eq!(&out[sel], "a\r\n- b");
    }

    #[test]
    fn blockquote_toggles() {
        assert_eq!(run("[a\n\nb]", FormatAction::Blockquote), "> [a\n>\n> b]");
        assert_eq!(run("[> a\n>\n> b]", FormatAction::Blockquote), "[a\n\nb]");
        assert_eq!(run("> > dee|p", FormatAction::Blockquote), "> dee|p");
        assert_eq!(run("|", FormatAction::Blockquote), "> |");
        assert_eq!(
            run("  - inden|t", FormatAction::Blockquote),
            ">   - inden|t"
        );
    }

    #[test]
    fn code_block_wraps_and_unwraps() {
        assert_eq!(
            run("[let a = 1;\nlet b = 2;]", FormatAction::CodeBlock),
            "```\n[let a = 1;\nlet b = 2;]\n```"
        );
        assert_eq!(
            run(
                "[```\nlet a = 1;\nlet b = 2;\n```]",
                FormatAction::CodeBlock
            ),
            "[let a = 1;\nlet b = 2;]"
        );
        assert_eq!(run("|", FormatAction::CodeBlock), "```\n|\n```");
        assert_eq!(run("[```\n```]", FormatAction::CodeBlock), "|");
        assert_eq!(
            run("x\n[~~~rust\ny\n~~~~]\nz", FormatAction::CodeBlock),
            "x\n[y]\nz"
        );
    }

    #[test]
    fn code_block_fence_outgrows_content_fences() {
        let text = "x\n```\ny";
        let (out, _) = apply_format(text, 0..text.len(), FormatAction::CodeBlock);
        assert_eq!(out, "````\nx\n```\ny\n````");
    }

    #[test]
    fn code_block_inside_blockquote_and_crlf() {
        let text = "> a\r\n> b";
        let (out, sel) = apply_format(text, 0..text.len(), FormatAction::CodeBlock);
        assert_eq!(out, "> ```\r\n> a\r\n> b\r\n> ```");
        assert_eq!(&out[sel], "> a\r\n> b");
    }

    #[test]
    fn table_is_inserted_as_its_own_block() {
        let table = "|  |  |\n| --- | --- |\n|  |  |";
        assert_eq!(run("|", FormatAction::Table), mark_first_cell(table));
        assert_eq!(
            run("intro|", FormatAction::Table),
            format!("intro\n\n{}", mark_first_cell(table))
        );
        assert_eq!(
            run("intro|\nnext", FormatAction::Table),
            format!("intro\n\n{}\n\nnext", mark_first_cell(table))
        );
        assert_eq!(
            run("intro\n|\nnext", FormatAction::Table),
            format!("intro\n\n{}\n\nnext", mark_first_cell(table))
        );
        assert_eq!(
            run("intro\n\n|\n\nnext", FormatAction::Table),
            format!("intro\n\n{}\n\nnext", mark_first_cell(table))
        );
        assert_eq!(
            run("[keep me]", FormatAction::Table),
            format!("keep me\n\n{}", mark_first_cell(table))
        );
    }

    fn mark_first_cell(table: &str) -> String {
        format!("| |{}", &table[2..])
    }

    #[test]
    fn inserted_table_parses_as_a_table() {
        let (out, sel) = apply_format("intro\r\nnext", 5..5, FormatAction::Table);
        assert!(out.contains("|  |  |\r\n| --- | --- |\r\n|  |  |\r\n"));
        assert_eq!(&out[sel.start - 2..sel.start], "| ");
        let root = crate::markdown::parse(&out).expect("parse");
        let has_table = root
            .children()
            .into_iter()
            .flatten()
            .any(|node| matches!(node, markdown::mdast::Node::Table(_)));
        assert!(has_table, "{out:?}");
    }

    #[test]
    fn every_action_is_safe_on_empty_and_unicode_text() {
        let actions = [
            FormatAction::Bold,
            FormatAction::Italic,
            FormatAction::Strikethrough,
            FormatAction::InlineCode,
            FormatAction::Heading(1),
            FormatAction::Heading(6),
            FormatAction::BulletList,
            FormatAction::OrderedList,
            FormatAction::TaskList,
            FormatAction::Blockquote,
            FormatAction::CodeBlock,
            FormatAction::Link,
            FormatAction::Table,
        ];
        let texts = ["", "\n", "\r\n", "🌸 花\r\n> 引用\n- 項目", "```", "*", "`"];
        for text in texts {
            for start in 0..=text.len() + 1 {
                for end in [start, start + 1, start + 3, text.len()] {
                    for action in actions {
                        let (out, sel) = apply_format(text, start..end, action);
                        assert!(
                            sel.start <= sel.end && sel.end <= out.len(),
                            "{action:?} {text:?}"
                        );
                        assert!(out.is_char_boundary(sel.start) && out.is_char_boundary(sel.end));
                    }
                }
            }
        }
    }
}
