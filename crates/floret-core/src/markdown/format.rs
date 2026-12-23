//! Pure text transformations behind the editor's formatting toolbar.
//!
//! Every action takes the full text and a byte-range selection and returns
//! the new text plus the selection to restore. Actions toggle: applying one
//! to already formatted text removes the formatting. Selections are snapped
//! to UTF-8 char boundaries, so any byte offsets coming from the editor are
//! safe to pass in.

use std::ops::Range;

use markdown::mdast::Node;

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
///   cursor. If one matching pair surrounds the selection, inside or just
///   outside it, that pair is removed instead. A selection holding several
///   runs of the same format (`**a** and **b**`) is merged into one. Each
///   selected line is formatted separately, after its block prefix, and the
///   format toggles off when every such line already has it.
/// - Line actions (headings, lists, quotes) apply to every line the selection
///   touches, keep indentation and blockquote prefixes, and toggle off when
///   all non-blank lines already have the requested format.
/// - [`FormatAction::CodeBlock`] fences the touched lines. It removes the
///   fences instead if the lines are exactly the content of a fenced block, or
///   start and end with a matching fence.
/// - [`FormatAction::Link`] unwraps a selection that is exactly one inline
///   link, or the link whose `url` placeholder (or empty label) is selected.
///   Any other text is wrapped whole, even if it contains links: that nests
///   them, but loses nothing and the next press undoes it. Text with
///   unbalanced brackets cannot be a label and is left unchanged.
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
        FormatAction::Bold => toggle_inline(text, selection, Inline::Bold),
        FormatAction::Italic => toggle_inline(text, selection, Inline::Italic),
        FormatAction::Strikethrough => toggle_inline(text, selection, Inline::Strikethrough),
        FormatAction::InlineCode => toggle_inline(text, selection, Inline::Code),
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
enum Inline {
    Bold,
    Italic,
    Strikethrough,
    Code,
}

/// The opening and closing delimiter of one formatted run.
type Pair = [Range<usize>; 2];

impl Inline {
    /// Whether a `*`/`_` run of `run` characters (capped at 3) carries this
    /// emphasis: `*x*` is italic, `**x**` bold, `***x***` both.
    const fn present_in(self, run: usize) -> bool {
        match self {
            Self::Bold => run >= 2,
            Self::Italic => run == 1 || run == 3,
            Self::Strikethrough | Self::Code => false,
        }
    }

    fn is_node(self, node: &Node) -> bool {
        matches!(
            (self, node),
            (Self::Bold, Node::Strong(_))
                | (Self::Italic, Node::Emphasis(_))
                | (Self::Strikethrough, Node::Delete(_))
                | (Self::Code, Node::InlineCode(_))
        )
    }

    /// The single pair delimiting `inner`, either selected with it or just
    /// outside it. Delimiters belonging to different runs, as in
    /// `*a* and *b*`, are not a pair.
    fn find_pair(self, text: &str, inner: &Range<usize>) -> Option<Pair> {
        match self {
            Self::Bold | Self::Italic => self.emphasis_pair(text, inner),
            Self::Strikethrough => strikethrough_pair(text, inner),
            Self::Code => code_pair(text, inner),
        }
    }

    fn emphasis_pair(self, text: &str, inner: &Range<usize>) -> Option<Pair> {
        let content = &text[inner.clone()];
        let before = &text[..inner.start];
        let after = &text[inner.end..];
        let need = if matches!(self, Self::Bold) { 2 } else { 1 };
        let Range { start, end } = *inner;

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
                if self.present_in(run)
                    && boundary_ok(before, after)
                    && self.is_one_run(content, delimiter, run)
                {
                    return Some([start..start + need, end - need..end]);
                }
            }

            // Markers just outside the selection: `**[bold]**`.
            let run = trailing_run(before, delimiter)
                .min(leading_run(after, delimiter))
                .min(3);
            if self.present_in(run)
                && boundary_ok(&before[..before.len() - run], &after[run..])
                && (content.is_empty()
                    || self.is_one_run(&text[start - run..end + run], delimiter, run))
            {
                return Some([start - need..start, end..end + need]);
            }
        }
        None
    }

    /// Whether the delimiter runs at both ends of `source` belong together.
    fn is_one_run(self, source: &str, delimiter: u8, run: usize) -> bool {
        // Without further delimiters inside there is nothing else to pair with.
        // Deciding this here also covers text CommonMark would not treat as
        // emphasis, so that whatever was wrapped can be unwrapped.
        if !source[run..source.len() - run].contains(char::from(delimiter)) {
            return true;
        }
        let Some(root) = crate::markdown::parse(source) else {
            return false;
        };
        let Some([Node::Paragraph(paragraph)]) = root.children().map(Vec::as_slice) else {
            return false;
        };
        let [first] = paragraph.children.as_slice() else {
            return false;
        };
        let mut node = first;
        if node_range(node) != Some(0..source.len()) {
            return false;
        }
        // Follow directly nested emphasis, as in `***x***`.
        loop {
            if self.is_node(node) {
                return true;
            }
            let width = match node {
                Node::Emphasis(_) => 1,
                Node::Strong(_) => 2,
                _ => return false,
            };
            let (Some(outer), Some([child])) =
                (node_range(node), node.children().map(Vec::as_slice))
            else {
                return false;
            };
            if node_range(child) != Some(outer.start + width..outer.end - width) {
                return false;
            }
            node = child;
        }
    }

    /// Delimiter pairs of every run of this format in `source`, in the order
    /// the runs open.
    fn pairs_in(self, source: &str) -> Vec<Pair> {
        fn walk(format: Inline, source: &str, node: &Node, out: &mut Vec<Pair>) {
            if format.is_node(node)
                && let Some(range) = node_range(node)
            {
                let slice = &source[range.clone()];
                let width = match format {
                    Inline::Bold => 2,
                    Inline::Italic => 1,
                    Inline::Strikethrough => leading_run(slice, b'~'),
                    Inline::Code => {
                        let fence = leading_run(slice, b'`');
                        fence + code_padding(&slice[fence..slice.len() - fence])
                    }
                };
                out.push([
                    range.start..range.start + width,
                    range.end - width..range.end,
                ]);
            }
            for child in node.children().into_iter().flatten() {
                walk(format, source, child, out);
            }
        }

        let mut pairs = Vec::new();
        if let Some(root) = crate::markdown::parse(source) {
            walk(self, source, &root, &mut pairs);
        }
        pairs
    }

    /// The parts of each selected line to format: after its block prefix, and
    /// widened so that no run of this format is cut through its delimiters.
    fn segments(self, text: &str, inner: &Range<usize>) -> Vec<Range<usize>> {
        covered_lines(text, inner)
            .iter()
            .filter_map(|line| {
                let body = line.body_start()..line.range.end;
                let start = inner.start.max(body.start);
                let end = inner.end.min(body.end);
                if start >= end {
                    return None;
                }
                let mut span = start - body.start..end - body.start;
                for [open, close] in self.pairs_in(&text[body.clone()]) {
                    let cuts = |d: &Range<usize>| span.start < d.end && d.start < span.end;
                    let contains = span.start <= open.start && close.end <= span.end;
                    if !contains && (cuts(&open) || cuts(&close)) {
                        span = span.start.min(open.start)..span.end.max(close.end);
                    }
                }
                let segment = trim_range(text, body.start + span.start..body.start + span.end);
                (!segment.is_empty()).then_some(segment)
            })
            .collect()
    }

    /// The opening marker, content and closing marker that format `content`.
    /// Runs of the same format inside it are dissolved into the new one.
    fn wrapped(self, content: &str) -> [String; 3] {
        let mut removals: Vec<Edit> = self
            .pairs_in(content)
            .into_iter()
            .flatten()
            .map(|range| Edit::new(range, ""))
            .collect();
        removals.sort_by_key(|edit| edit.range.start);
        let body = apply_edits(content, &removals);

        let marker = match self {
            Self::Bold => "**",
            Self::Italic => "*",
            Self::Strikethrough => "~~",
            Self::Code => {
                // The fence must be longer than any backtick run in the code,
                // and padded with spaces when the code itself starts or ends
                // with a backtick.
                let longest = body.split(|c| c != '`').map(str::len).max().unwrap_or(0);
                let fence = "`".repeat(longest + 1);
                let pad = if body.starts_with('`') || body.ends_with('`') {
                    " "
                } else {
                    ""
                };
                return [format!("{fence}{pad}"), body, format!("{pad}{fence}")];
            }
        };
        [marker.to_owned(), body, marker.to_owned()]
    }
}

fn node_range(node: &Node) -> Option<Range<usize>> {
    node.position()
        .map(|position| position.start.offset..position.end.offset)
}

fn strikethrough_pair(text: &str, inner: &Range<usize>) -> Option<Pair> {
    let content = &text[inner.clone()];
    let Range { start, end } = *inner;
    if content.len() > 4
        && content.starts_with("~~")
        && content.ends_with("~~")
        && !content[2..content.len() - 2].contains("~~")
    {
        return Some([start..start + 2, end - 2..end]);
    }
    let outside =
        text[..start].ends_with("~~") && text[end..].starts_with("~~") && !content.contains("~~");
    outside.then(|| [start - 2..start, end..end + 2])
}

/// A code span ends at the first backtick run as long as the one opening it,
/// so a pair must not have such a run in between.
fn code_pair(text: &str, inner: &Range<usize>) -> Option<Pair> {
    let content = &text[inner.clone()];
    let Range { start, end } = *inner;
    let has_run = |s: &str, len: usize| s.split(|c| c != '`').any(|run| run.len() == len);

    // Selected with its backticks: "`code`" or "`` a`b ``".
    let lead = leading_run(content, b'`');
    if lead > 0 && lead < content.len() && lead == trailing_run(content, b'`') {
        let code = &content[lead..content.len() - lead];
        if !has_run(code, lead) {
            let width = lead + code_padding(code);
            return Some([start..start + width, end - width..end]);
        }
    }

    // A cursor takes back the pair it inserted even when it landed next to
    // other backticks, making the two runs uneven.
    if content.is_empty() {
        let run = trailing_run(&text[..start], b'`').min(leading_run(&text[end..], b'`'));
        return (run > 0).then(|| [start - run..start, end..end + run]);
    }

    // Selection between backticks: "`|code|`", possibly padded.
    let padded = (content.starts_with('`') || content.ends_with('`'))
        && text[..start].ends_with(' ')
        && text[end..].starts_with(' ');
    let pad = usize::from(padded);
    let run = trailing_run(&text[..start - pad], b'`');
    let outside = run > 0 && run == leading_run(&text[end + pad..], b'`') && !has_run(content, run);
    outside.then(|| [start - pad - run..start, end..end + pad + run])
}

/// Width of the space padding on each side of the text between code fences.
fn code_padding(code: &str) -> usize {
    usize::from(
        code.len() >= 2 && code.starts_with(' ') && code.ends_with(' ') && !code.trim().is_empty(),
    )
}

fn toggle_inline(text: &str, selection: Range<usize>, format: Inline) -> (String, Range<usize>) {
    let inner = trim_range(text, selection);
    if let Some(pair) = format.find_pair(text, &inner) {
        return remove_pairs(text, &[pair]);
    }
    let segments = if inner.is_empty() {
        vec![inner.clone()]
    } else {
        format.segments(text, &inner)
    };
    if segments.is_empty() {
        return (text.to_owned(), inner);
    }
    let pairs: Vec<Option<Pair>> = segments
        .iter()
        .map(|segment| format.find_pair(text, segment))
        .collect();
    if let Some(all) = pairs.iter().cloned().collect::<Option<Vec<Pair>>>() {
        return remove_pairs(text, &all);
    }

    let single = segments.len() == 1;
    let mut edits = Vec::new();
    let mut selected = 0..0;
    let (mut removed, mut added) = (0, 0);
    for (index, (segment, pair)) in segments.into_iter().zip(pairs).enumerate() {
        // Extent of the formatted run in the old text, and of its replacement.
        let (outer, new_len) = match pair {
            Some([open, close]) => {
                let outer = open.start..close.end;
                let len = outer.len();
                (outer, len)
            }
            None => {
                let [open, body, close] = format.wrapped(&text[segment.clone()]);
                let insert = format!("{open}{body}{close}");
                let len = insert.len();
                if single {
                    let start = segment.start + open.len();
                    selected = start..start + body.len();
                }
                edits.push(Edit::new(segment.clone(), insert));
                (segment, len)
            }
        };
        // With several lines the markers stay selected, so that the next press
        // sees every one of them as wrapped.
        if !single {
            let start = outer.start + added - removed;
            if index == 0 {
                selected.start = start;
            }
            selected.end = start + new_len;
        }
        removed += outer.len();
        added += new_len;
    }
    (apply_edits(text, &edits), selected)
}

/// Deletes the delimiters of `pairs`, selecting everything from the first
/// formatted content to the last.
fn remove_pairs(text: &str, pairs: &[Pair]) -> (String, Range<usize>) {
    let edits: Vec<Edit> = pairs
        .iter()
        .flatten()
        .map(|range| Edit::new(range.clone(), ""))
        .collect();
    let start = pairs.first().map_or(0, |[open, _]| open.start);
    let end = pairs
        .last()
        .map_or(start, |[_, close]| map_offset(&edits, close.start));
    (apply_edits(text, &edits), start..end)
}

const URL_PLACEHOLDER: &str = "url";

fn toggle_link(text: &str, selection: Range<usize>) -> (String, Range<usize>) {
    let inner = trim_range(text, selection);
    let content = &text[inner.clone()];

    if content.is_empty() {
        return toggle_link_at_cursor(text, inner.start);
    }
    if let Some(link) = InlineLink::parse(content)
        && link.len == content.len()
    {
        let label = &content[link.label];
        let new_text = splice(text, inner.clone(), label);
        return (new_text, inner.start..inner.start + label.len());
    }
    if text[..inner.start].ends_with("](") && text[inner.end..].starts_with(')') {
        // The destination of an existing link: never wrap it in another one.
        if content == URL_PLACEHOLDER
            && let Some((start, link)) = link_with_destination(text, &inner)
        {
            let label = &text[start + link.label.start..start + link.label.end];
            let new_text = splice(text, start..start + link.len, label);
            return (new_text, start..start + label.len());
        }
        if looks_like_url(content) {
            return (text.to_owned(), inner);
        }
    }
    if looks_like_url(content) {
        // The selection is the destination; place the cursor in the label.
        let new_text = splice(text, inner.clone(), &format!("[]({content})"));
        return (new_text, inner.start + 1..inner.start + 1);
    }
    if !has_balanced_brackets(content) {
        return (text.to_owned(), inner);
    }
    let new_text = splice(
        text,
        inner.clone(),
        &format!("[{content}]({URL_PLACEHOLDER})"),
    );
    let url_start = inner.start + 1 + content.len() + 2;
    (new_text, url_start..url_start + URL_PLACEHOLDER.len())
}

/// Inserts an empty link, or takes back the one whose empty label holds the
/// cursor.
fn toggle_link_at_cursor(text: &str, cursor: usize) -> (String, Range<usize>) {
    if text[..cursor].ends_with('[')
        && let start = cursor - 1
        && let Some(link) = InlineLink::parse(&text[start..])
        && link.label.is_empty()
    {
        let destination = &text[start + link.destination.start..start + link.destination.end];
        let keep = if destination == URL_PLACEHOLDER {
            Some("")
        } else {
            // A title would be lost, so only the exact `[](url)` shape.
            (looks_like_url(destination) && link.len == destination.len() + 4)
                .then_some(destination)
        };
        if let Some(keep) = keep {
            let new_text = splice(text, start..start + link.len, keep);
            return (new_text, start..start + keep.len());
        }
    }
    let new_text = splice(text, cursor..cursor, &format!("[]({URL_PLACEHOLDER})"));
    (new_text, cursor + 1..cursor + 1)
}

/// The link whose destination is exactly `destination`, with its start.
fn link_with_destination(text: &str, destination: &Range<usize>) -> Option<(usize, InlineLink)> {
    text[..destination.start]
        .rmatch_indices('[')
        .find_map(|(start, _)| {
            let link = InlineLink::parse(&text[start..])?;
            let found = start + link.destination.start..start + link.destination.end;
            (found == *destination && start + link.len == destination.end + 1)
                .then_some((start, link))
        })
}

/// An inline link `[label](destination "title")`; offsets are relative to its
/// opening bracket.
struct InlineLink {
    label: Range<usize>,
    destination: Range<usize>,
    len: usize,
}

impl InlineLink {
    /// Parses the link at the start of `source`. Only ASCII bytes are matched,
    /// so every resulting offset is a char boundary.
    fn parse(source: &str) -> Option<Self> {
        let bytes = source.as_bytes();
        let skip_space = |mut i: usize| {
            while bytes.get(i).is_some_and(u8::is_ascii_whitespace) {
                i += 1;
            }
            i
        };
        // The first unescaped `close` at or after `i` that is not matched by
        // an `open` or, with `stop_at_space`, the first whitespace.
        let find = |mut i: usize, open: Option<u8>, close: u8, stop_at_space: bool| {
            let mut depth = 0_usize;
            while let Some(&byte) = bytes.get(i) {
                if byte == b'\\' {
                    i += 2;
                    continue;
                }
                if (stop_at_space && byte.is_ascii_whitespace()) || (byte == close && depth == 0) {
                    return Some(i);
                }
                if Some(byte) == open {
                    depth += 1;
                } else if byte == close {
                    depth -= 1;
                }
                i += 1;
            }
            None
        };

        if bytes.first() != Some(&b'[') {
            return None;
        }
        let label_end = find(1, Some(b'['), b']', false)?;
        if bytes.get(label_end + 1) != Some(&b'(') {
            return None;
        }
        let start = skip_space(label_end + 2);
        let end = if bytes.get(start) == Some(&b'<') {
            find(start + 1, None, b'>', false)? + 1
        } else {
            find(start, Some(b'('), b')', true)?
        };
        let mut i = skip_space(end);
        if i > end
            && let Some(&quote @ (b'"' | b'\'' | b'(')) = bytes.get(i)
        {
            let close = if quote == b'(' { b')' } else { quote };
            i = skip_space(find(i + 1, None, close, false)? + 1);
        }
        (bytes.get(i) == Some(&b')')).then_some(Self {
            label: 1..label_end,
            destination: start..end,
            len: i + 1,
        })
    }
}

/// Whether `text` can be a link label without its brackets ending it early.
fn has_balanced_brackets(text: &str) -> bool {
    let mut depth = 0_usize;
    let mut chars = text.chars();
    while let Some(c) = chars.next() {
        match c {
            // A trailing backslash would escape the closing bracket.
            '\\' if chars.next().is_none() => return false,
            '[' => depth += 1,
            ']' => match depth.checked_sub(1) {
                Some(outer) => depth = outer,
                None => return false,
            },
            _ => {}
        }
    }
    depth == 0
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
    /// Number of blockquote markers.
    depth: usize,
    /// Where the indentation starts: after the blockquote markers and the one
    /// space that belongs to the last of them.
    indent: usize,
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
        let mut depth = 0;
        let mut indent = 0;
        loop {
            while matches!(bytes.get(head), Some(b' ' | b'\t')) {
                head += 1;
            }
            if bytes.get(head) == Some(&b'>') {
                depth += 1;
                head += 1;
                indent = head + usize::from(bytes.get(head) == Some(&b' '));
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
            depth,
            indent,
            list,
            heading,
            blank: line.trim().is_empty(),
        }
    }

    fn quoted(&self) -> bool {
        self.depth > 0
    }

    /// Where the text starts, after every block prefix.
    fn body_start(&self) -> usize {
        self.list_range().end + self.heading.map_or(0, |(_, len)| len)
    }

    /// Absolute range of the indentation before the list marker or text.
    fn indent_range(&self) -> Range<usize> {
        self.range.start + self.indent.min(self.head)..self.range.start + self.head
    }

    /// Columns from the marker to the content that nested lines align with.
    /// A plain line counts like a bullet, so that toggling a list off and on
    /// again keeps its nesting.
    fn content_width(&self, text: &str) -> usize {
        if self.list.is_none() {
            return 2;
        }
        match leading_digits(&text.as_bytes()[self.list_range()]) {
            0 => 2,
            digits => digits + 2,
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

    let mut nesting = Nesting::default();
    let mut edits = Vec::new();
    for line in &targets {
        let number = nesting.enter(text, line, &mut edits);
        let marker = if remove {
            Some(String::new())
        } else {
            match kind {
                ListMarker::Bullet => Some("- ".to_owned()),
                ListMarker::Ordered => Some(format!("{number}. ")),
                // Existing tasks keep their checked state.
                ListMarker::Task if line.list_kind() == Some(ListMarker::Task) => None,
                ListMarker::Task => Some("- [ ] ".to_owned()),
            }
        };
        // A task box is content, so tasks nest like bullets.
        let width = match &marker {
            Some(marker) if kind == ListMarker::Ordered && !remove => marker.len(),
            None => line.content_width(text),
            Some(_) => 2,
        };
        nesting.push(text, line, width);
        if let Some(marker) = marker {
            edits.push(Edit::new(line.list_range(), marker));
        }
    }

    // Lines nested under the last items but not selected move with them.
    if let Some(last) = lines.last() {
        for line in covered_lines(text, &(last.range.end..text.len()))
            .iter()
            .skip(1)
            .filter(|line| !line.blank)
        {
            // Indented text under a plain line may be code; leave it.
            let nested = nesting
                .parent(text, line)
                .is_some_and(|parent| parent.is_list || line.list.is_some());
            if !nested {
                break;
            }
            nesting.enter(text, line, &mut edits);
            nesting.push(text, line, line.content_width(text));
        }
    }
    apply_line_edits(text, &edits, selection)
}

/// An enclosing item while rewriting a list.
struct Level {
    depth: usize,
    is_list: bool,
    /// Column of the item's content before and after the rewrite.
    old_column: usize,
    new_column: usize,
    children: usize,
}

/// The items enclosing the current line.
#[derive(Default)]
struct Nesting {
    levels: Vec<Level>,
    top_items: usize,
}

impl Nesting {
    /// Closes the items `line` is not nested in and returns its parent.
    fn parent(&mut self, text: &str, line: &LineInfo) -> Option<&mut Level> {
        let indent = columns(&text[line.indent_range()]);
        while self
            .levels
            .last()
            .is_some_and(|level| level.depth != line.depth || indent < level.old_column)
        {
            self.levels.pop();
        }
        self.levels.last_mut()
    }

    /// Re-indents `line` to follow its parent's content column and returns its
    /// number among its siblings.
    fn enter(&mut self, text: &str, line: &LineInfo, edits: &mut Vec<Edit>) -> usize {
        let indent = columns(&text[line.indent_range()]);
        let Some(parent) = self.parent(text, line) else {
            self.top_items += 1;
            return self.top_items;
        };
        parent.children += 1;
        let new_indent = parent.new_column + indent - parent.old_column;
        if new_indent != indent {
            edits.push(Edit::new(line.indent_range(), " ".repeat(new_indent)));
        }
        parent.children
    }

    /// Opens the level of `line`, whose content will be `width` columns after
    /// its new indentation.
    fn push(&mut self, text: &str, line: &LineInfo, width: usize) {
        let indent = columns(&text[line.indent_range()]);
        let new_indent = self.levels.last().map_or(indent, |parent| {
            parent.new_column + indent - parent.old_column
        });
        self.levels.push(Level {
            depth: line.depth,
            is_list: line.list.is_some(),
            old_column: indent + line.content_width(text),
            new_column: new_indent + width,
            children: 0,
        });
    }
}

/// Width of indentation, with tab stops every four columns as in CommonMark.
fn columns(indentation: &str) -> usize {
    indentation.chars().fold(0, |column, c| {
        if c == '\t' {
            column + 4 - column % 4
        } else {
            column + 1
        }
    })
}

fn toggle_blockquote(text: &str, selection: Range<usize>) -> (String, Range<usize>) {
    let lines = covered_lines(text, &selection);
    let targets = target_lines(&lines);
    let remove = targets.iter().all(|line| line.quoted());

    let edits: Vec<Edit> = if remove {
        lines
            .iter()
            .filter(|line| line.quoted())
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

    if let Some(block) = enclosing_fences(text, first, last) {
        let content = first.range.start..last.range.end;
        let new_text = splice(text, block.clone(), &text[content.clone()]);
        let moved =
            |pos: usize| pos.clamp(content.start, content.end) - content.start + block.start;
        return (new_text, moved(selection.start)..moved(selection.end));
    }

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
    let prefix = if first.quoted() {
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

/// The extent of the fenced block whose content is exactly the lines `first`
/// to `last`: from the start of its opening fence line to the end of its
/// closing one.
fn enclosing_fences(text: &str, first: &LineInfo, last: &LineInfo) -> Option<Range<usize>> {
    fn code_ranges(node: &Node, out: &mut Vec<Range<usize>>) {
        if matches!(node, Node::Code(_)) {
            out.extend(node_range(node));
        }
        for child in node.children().into_iter().flatten() {
            code_ranges(child, out);
        }
    }

    let above_end = first.range.start.checked_sub(1)?;
    let above_start = text[..above_end].rfind('\n').map_or(0, |i| i + 1);
    let above = text[above_start..above_end].trim_end_matches('\r');
    let (fence_char, fence_len) = opening_fence(above)?;

    let below_start = last.range.end + break_len_after(text, last.range.end);
    if below_start == last.range.end {
        return None;
    }
    let below_end = text[below_start..]
        .find('\n')
        .map_or(text.len(), |i| below_start + i);
    let below = text[below_start..below_end].trim_end_matches('\r');
    if !is_closing_fence(below, fence_char, fence_len) {
        return None;
    }

    // The parser tells an opening fence from the closing fence of the block
    // before, which the two neighbouring lines alone cannot.
    let mut blocks = Vec::new();
    code_ranges(&crate::markdown::parse(text)?, &mut blocks);
    blocks
        .iter()
        .any(|block| {
            (above_start..above_end).contains(&block.start)
                && block.end > below_start
                && block.end <= below_end
        })
        .then_some(above_start..below_start + below.len())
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

    /// Applies `action` twice, feeding the returned selection back in.
    fn twice(marked: &str, action: FormatAction) -> (String, String) {
        let (text, selection) = unmark(marked);
        let (once, sel) = apply_format(&text, selection, action);
        let (again, again_sel) = apply_format(&once, sel.clone(), action);
        (mark(&once, sel), mark(&again, again_sel))
    }

    #[test]
    fn link_keeps_text_after_the_destination() {
        for text in [
            "[see](https://x) (archived)",
            "[a](b) (c \"d\")",
            "[a](b\\) (c)",
            "[a](<b)> ) c)",
        ] {
            let (out, sel) = apply_format(text, 0..text.len(), FormatAction::Link);
            assert_eq!(out, format!("[{text}](url)"));
            let (back, _) = apply_format(&out, sel, FormatAction::Link);
            assert_eq!(back, text);
        }
    }

    #[test]
    fn link_unwraps_destinations_with_parens_brackets_and_titles() {
        for link in [
            "[a](https://x/y_(z))",
            "[a](x\\)y)",
            "[a](<x ) y>)",
            "[a](x \"t)\")",
            "[a](x (title))",
        ] {
            let (out, sel) = apply_format(link, 0..link.len(), FormatAction::Link);
            assert_eq!((out.as_str(), sel), ("a", 0..1), "{link}");
        }
        let text = "a]b";
        assert_eq!(apply_format(text, 0..3, FormatAction::Link).0, text);
    }

    #[test]
    fn link_twice_restores_the_text() {
        let (once, again) = twice("see [docs] now", FormatAction::Link);
        assert_eq!(once, "see [docs]([url]) now");
        assert_eq!(again, "see [docs] now");
        assert_eq!(twice("see |", FormatAction::Link).1, "see |");
        assert_eq!(
            twice("go [https://x.y] now", FormatAction::Link).1,
            "go [https://x.y] now"
        );
        // A real destination is neither wrapped again nor thrown away.
        let text = "[docs](https://x.y)";
        assert_eq!(apply_format(text, 7..18, FormatAction::Link).0, text);
    }

    #[test]
    fn adjacent_runs_are_merged_not_torn_apart() {
        let cases = [
            ("[**a** and **b**]", FormatAction::Bold, "**[a and b]**"),
            // A selection cutting through delimiters widens to whole runs.
            ("**[a** and **b]**", FormatAction::Bold, "**[a and b]**"),
            ("[*a* and *b*]", FormatAction::Italic, "*[a and b]*"),
            (
                "[~~a~~ and ~~b~~]",
                FormatAction::Strikethrough,
                "~~[a and b]~~",
            ),
            ("[`a` and `b`]", FormatAction::InlineCode, "`[a and b]`"),
            ("`[a` and `b]`", FormatAction::InlineCode, "`[a and b]`"),
            (
                "[* item with *emph*]",
                FormatAction::Italic,
                "* *[item with emph]*",
            ),
        ];
        for (input, action, expected) in cases {
            assert_eq!(run(input, action), expected, "{input}");
        }
        assert_eq!(
            twice("[*a* and *b*]", FormatAction::Bold),
            ("**[*a* and *b*]**".to_owned(), "[*a* and *b*]".to_owned())
        );
        assert_eq!(run("[**a *b* c**]", FormatAction::Bold), "[a *b* c]");
        assert_eq!(run("[*a **b** c*]", FormatAction::Italic), "[a **b** c]");
    }

    #[test]
    fn multi_line_inline_formats_keep_block_prefixes() {
        let (once, again) = twice(
            "[- one\n  - [ ] two\n\n> ## three\n1. four]",
            FormatAction::Bold,
        );
        assert_eq!(
            once,
            "- [**one**\n  - [ ] **two**\n\n> ## **three**\n1. **four**]"
        );
        assert_eq!(again, "- [one\n  - [ ] two\n\n> ## three\n1. four]");

        for action in [
            FormatAction::Bold,
            FormatAction::Italic,
            FormatAction::Strikethrough,
            FormatAction::InlineCode,
        ] {
            let (once, again) = twice("- o[ne\r\n- tw]o", action);
            assert!(once.contains("\r\n- "), "{once:?}");
            assert_eq!(again, "- o[ne\r\n- tw]o", "{action:?}");
        }
        // Partly formatted lines are completed, not doubled.
        assert_eq!(run("[**a**\nb]", FormatAction::Bold), "[**a**\n**b**]");
    }

    #[test]
    fn code_block_twice_restores_the_text() {
        for input in [
            "[let a]",
            "let| a",
            "|",
            "a\n|\nb",
            "x\n[```\ny\n```\nz]\nw",
            "[```\na\n```\nb\n```\nc\n```\nd]",
            "a\r\n[b\r\nc]\r\nd",
            "> [a\n> b]",
        ] {
            // Only the text: a quoted block comes back with its prefixes
            // selected.
            let (once, again) = twice(input, FormatAction::CodeBlock);
            assert_eq!(unmark(&again).0, unmark(input).0, "{once:?}");
        }
    }

    #[test]
    fn code_block_between_two_blocks_is_not_enclosed() {
        assert_eq!(
            run("```\na\n```\nmid|dle\n```\nb\n```", FormatAction::CodeBlock),
            "```\na\n```\n```\nmid|dle\n```\n```\nb\n```"
        );
    }

    #[test]
    fn list_conversion_keeps_nesting() {
        let text = "- a\n  - b\n    - c\n  - d\n- e";
        let (ordered, _) = apply_format(text, 0..text.len(), FormatAction::OrderedList);
        assert_eq!(ordered, "1. a\n   1. b\n      1. c\n   2. d\n2. e");
        let (bullets, _) = apply_format(&ordered, 0..ordered.len(), FormatAction::BulletList);
        assert_eq!(bullets, text);
        let (plain, _) = apply_format(&ordered, 0..ordered.len(), FormatAction::OrderedList);
        assert_eq!(plain, "a\n  b\n    c\n  d\ne");

        assert_eq!(
            run("> [- a\n>   - b]", FormatAction::OrderedList),
            "> 1. [a\n>    1. b]"
        );
        // Children that are not selected move with their parent.
        assert_eq!(
            run("- a|\n  - b\n  more\n\nafter", FormatAction::OrderedList),
            "1. a|\n   - b\n   more\n\nafter"
        );
    }

    #[test]
    fn toggles_restore_tricky_inputs() {
        const ACTIONS: [FormatAction; 12] = [
            FormatAction::Bold,
            FormatAction::Italic,
            FormatAction::Strikethrough,
            FormatAction::InlineCode,
            FormatAction::Heading(2),
            FormatAction::BulletList,
            FormatAction::OrderedList,
            FormatAction::TaskList,
            FormatAction::Blockquote,
            FormatAction::CodeBlock,
            FormatAction::Link,
            FormatAction::Table,
        ];
        let texts = [
            "",
            "plain",
            "中文 かな 한국어",
            "🌸 花 🌸",
            "a\r\nb",
            "one\n\ntwo",
            "   ",
            "\n",
            "\r\n",
            "  padded  ",
            "- one\n  - two",
            "> quote",
            "## title",
            "`tick",
            "```",
        ];
        // Not promised: `Table` only inserts, and a list action converts a
        // line that already has another kind of marker instead of restoring
        // it.
        let converts = |text: &str, action: FormatAction| {
            action == FormatAction::Table
                || (text.starts_with("- ")
                    && matches!(action, FormatAction::OrderedList | FormatAction::TaskList))
        };

        for text in texts {
            for selection in [0..text.len(), 0..0, text.len()..text.len()] {
                for action in ACTIONS {
                    let context = format!("{action:?} {text:?} {selection:?}");
                    let (once, sel) = apply_format(text, selection.clone(), action);
                    assert!(once.get(sel.clone()).is_some(), "{context}");
                    let (back, back_sel) = apply_format(&once, sel, action);
                    assert!(back.get(back_sel).is_some(), "{context}");
                    if !converts(text, action) {
                        assert_eq!(back, text, "{context}: {once:?}");
                    }
                }
            }
        }
    }
}
