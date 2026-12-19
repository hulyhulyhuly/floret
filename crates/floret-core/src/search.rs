//! Structured search query parser and pure-Markdown `#tag` extraction.
//!
//! Tags live directly inside each note's Markdown source — either in YAML front
//! matter (`tags: [a, b]` or a block `- a` list) or inline as `#tag` tokens in
//! prose — so notes remain self-contained plain `.md` files with no extra
//! sidecar fields.
//!
//! [`SearchQuery`] parses plain terms, quoted phrases (`"exact phrase"`),
//! negated clauses (`-draft`, `-#tag`, `-color:gray`) and structured filters
//! (`#tag`, `tag:`, `color:`, `is:pinned`, `is:tile`, `has:todo`, `has:open`,
//! `has:done`, `cat:`, `category:`) with zero extra dependencies. Unknown
//! `key:value` tokens such as `12:30`, `std::io` or `https://example.com` fall
//! back to plain text search so ordinary queries never break.

use std::collections::{HashMap, HashSet};

use markdown::mdast::Node;

use crate::model::{Note, NoteColor};

/// Extracts unique, lowercase-normalized tags from a Markdown note body in
/// deterministic order (YAML front matter first, then inline `#tag` tokens in
/// document order).
///
/// Recognized sources:
/// - Top-level YAML front matter `tags:` entries (inline `[a, b]` flow lists,
///   multiline `- a` block lists, or scalar / comma-separated values), stripping
///   optional surrounding quotes and a leading `#`.
/// - Inline `#tag` tokens in prose (ASCII and Unicode letters/digits plus `-`,
///   `_`, `/`), preceded by start-of-line/block, whitespace or opening/CJK
///   punctuation.
///
/// Explicitly ignored:
/// - Markdown heading markers (`# Heading`, `## Heading`)
/// - URL fragments (`https://example.com#frag`, `[link](url#frag)`)
/// - Hex color codes (`#fff`, `#1a2b3c`, `#12345678`)
/// - Anything inside fenced/indented code blocks, inline code spans, raw HTML
///   or math spans.
pub fn extract_tags(body: &str) -> Vec<String> {
    match crate::markdown::parse(body) {
        Some(root) => extract_tags_from_ast(&root),
        None => Vec::new(),
    }
}

/// Aggregates tags across `notes` as `(tag, note_count)` pairs, sorted by count
/// descending and then tag name ascending. Each tag is counted at most once per
/// note.
pub fn collect_tags<'a>(notes: impl IntoIterator<Item = &'a Note>) -> Vec<(String, usize)> {
    let mut counts: HashMap<String, usize> = HashMap::new();
    for note in notes {
        for tag in extract_tags(&note.body) {
            *counts.entry(tag).or_insert(0) += 1;
        }
    }
    let mut tags: Vec<(String, usize)> = counts.into_iter().collect();
    tags.sort_by(|(a_name, a_count), (b_name, b_count)| {
        b_count.cmp(a_count).then_with(|| a_name.cmp(b_name))
    });
    tags
}

/// A parsed structured search query.
///
/// Clauses are combined with logical AND; individual clauses may be negated
/// with a leading `-`. An empty query matches every note.
///
/// Supported syntax:
/// - Plain terms: `milk eggs` (case-insensitive substring match over title,
///   body and category; order-independent)
/// - Quoted phrases: `"exact phrase"` (case-insensitive substring match;
///   wrapping a filter like `"color:yellow"` searches for the literal text)
/// - Negation: `-draft`, `-"exact phrase"`, `-#tag`, `-color:gray`,
///   `-is:pinned`, `-has:open`, `-cat:work`
/// - Tags: `#rust`, `tag:rust`, `tag:"my tag"` (case-insensitive exact match
///   against [`extract_tags`])
/// - Colors: `color:yellow|green|blue|pink|purple|gray`
/// - Flags: `is:pinned`, `is:tile` (matches open desktop tiles, i.e.
///   `note.tile_open`)
/// - Tasks: `has:todo` (any GFM task item), `has:open` (unchecked `- [ ]`),
///   `has:done` (checked `- [x]` / `- [X]`)
/// - Categories: `cat:work`, `category:"my work"` (case-insensitive exact
///   match on `note.category`; `cat:""` matches uncategorized notes)
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct SearchQuery {
    clauses: Vec<Clause>,
}

#[derive(Debug, Clone, PartialEq, Eq)]
struct Clause {
    negated: bool,
    predicate: Predicate,
}

#[derive(Debug, Clone, PartialEq, Eq)]
enum Predicate {
    Text(String),
    Tag(String),
    Color(NoteColor),
    IsPinned,
    IsTile,
    HasTodo,
    HasOpen,
    HasDone,
    Category(String),
}

impl SearchQuery {
    /// Parses a raw search string into structured clauses. Never fails; unknown
    /// `key:value` tokens fall back to plain text terms.
    pub fn parse(raw: &str) -> Self {
        let clauses = scan_raw_tokens(raw)
            .into_iter()
            .filter_map(|token| parse_clause(token.slice))
            .collect();
        Self { clauses }
    }

    /// Whether the query contains no clauses (matches every note).
    pub fn is_empty(&self) -> bool {
        self.clauses.is_empty()
    }

    /// Whether the query contains a positive (non-negated) tag filter for
    /// `tag` (case-insensitive).
    pub fn has_tag_filter(&self, tag: &str) -> bool {
        let target = normalize_tag_lookup(tag);
        if target.is_empty() {
            return false;
        }
        self.clauses.iter().any(|clause| {
            !clause.negated
                && matches!(&clause.predicate, Predicate::Tag(parsed) if parsed == &target)
        })
    }

    /// Evaluates every clause against `note`.
    pub fn matches(&self, note: &Note) -> bool {
        if self.clauses.is_empty() {
            return true;
        }

        let mut ast: Option<Option<Node>> = None;
        let mut tags: Option<Vec<String>> = None;
        let mut tasks: Option<TaskSummary> = None;
        let mut text_fields: Option<(String, String, String)> = None;
        let mut category_lower: Option<String> = None;

        self.clauses.iter().all(|clause| {
            let matched = match &clause.predicate {
                Predicate::Color(color) => note.color == *color,
                Predicate::IsPinned => note.pinned,
                Predicate::IsTile => note.tile_open,
                Predicate::Category(target) => {
                    let cat = category_lower.get_or_insert_with(|| note.category.to_lowercase());
                    cat == target
                }
                Predicate::Tag(target) => {
                    let note_tags = tags.get_or_insert_with(|| {
                        let root = ast.get_or_insert_with(|| crate::markdown::parse(&note.body));
                        root.as_ref().map(extract_tags_from_ast).unwrap_or_default()
                    });
                    note_tags.iter().any(|t| t == target)
                }
                Predicate::HasTodo | Predicate::HasOpen | Predicate::HasDone => {
                    let summary = *tasks.get_or_insert_with(|| {
                        let root = ast.get_or_insert_with(|| crate::markdown::parse(&note.body));
                        root.as_ref().map(TaskSummary::from_ast).unwrap_or_default()
                    });
                    match clause.predicate {
                        Predicate::HasTodo => summary.has_todo(),
                        Predicate::HasOpen => summary.has_open,
                        Predicate::HasDone => summary.has_done,
                        _ => unreachable!(),
                    }
                }
                Predicate::Text(needle) => {
                    let (title, body, category) = text_fields.get_or_insert_with(|| {
                        (
                            note.display_title("").to_lowercase(),
                            note.body.to_lowercase(),
                            note.category.to_lowercase(),
                        )
                    });
                    // Check each field separately so terms/phrases never match
                    // across field boundaries.
                    title.contains(needle.as_str())
                        || body.contains(needle.as_str())
                        || category.contains(needle.as_str())
                }
            };
            if clause.negated { !matched } else { matched }
        })
    }
}

/// Toggles a positive tag filter for `tag` inside `query`, preserving all other
/// terms, quoted phrases and structured filters.
///
/// If `query` already contains a positive filter matching `tag` (`#tag` or
/// `tag:tag`, case-insensitively), every matching positive token is removed.
/// Otherwise `#tag` (or `tag:"..."` when `tag` contains whitespace or cannot
/// parse as bare `#tag`) is appended.
pub fn toggle_tag_in_query(query: &str, tag: &str) -> String {
    let target = normalize_tag_lookup(tag);
    if target.is_empty() {
        return query.to_owned();
    }

    let tokens = scan_raw_tokens(query);
    let mut kept: Vec<&str> = Vec::with_capacity(tokens.len() + 1);
    let mut removed = false;
    for token in tokens {
        let is_matching_positive_tag = matches!(
            parse_clause(token.slice),
            Some(Clause {
                negated: false,
                predicate: Predicate::Tag(ref parsed),
            }) if parsed == &target
        );
        if is_matching_positive_tag {
            removed = true;
        } else {
            kept.push(token.slice);
        }
    }

    if removed {
        kept.join(" ")
    } else {
        let formatted = format_tag_token(&target);
        if kept.is_empty() {
            formatted
        } else {
            let mut out = kept.join(" ");
            out.push(' ');
            out.push_str(&formatted);
            out
        }
    }
}

fn normalize_tag_lookup(tag: &str) -> String {
    let trimmed = tag.trim();
    trimmed
        .strip_prefix('#')
        .unwrap_or(trimmed)
        .trim()
        .to_lowercase()
}

fn format_tag_token(tag: &str) -> String {
    let candidate = format!("#{tag}");
    if parse_inline_tag_token(&candidate).as_deref() == Some(tag) {
        candidate
    } else {
        let escaped = tag.replace('"', "\\\"");
        format!("tag:\"{escaped}\"")
    }
}

// ----- Tag extraction from mdast --------------------------------------------

fn extract_tags_from_ast(root: &Node) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    walk_block_for_tags(root, &mut seen, &mut out);
    out
}

fn walk_block_for_tags(node: &Node, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    match node {
        Node::Yaml(yaml) => extract_yaml_tags(&yaml.value, seen, out),
        // Skip non-prose / metadata / code blocks completely.
        Node::Toml(_)
        | Node::Code(_)
        | Node::Math(_)
        | Node::Html(_)
        | Node::Definition(_)
        | Node::ThematicBreak(_) => {}
        // Container blocks: descend into child blocks.
        Node::Root(_)
        | Node::Blockquote(_)
        | Node::List(_)
        | Node::ListItem(_)
        | Node::FootnoteDefinition(_)
        | Node::Table(_)
        | Node::TableRow(_) => {
            for child in node.children().into_iter().flatten() {
                walk_block_for_tags(child, seen, out);
            }
        }
        // Leaf blocks (Paragraph, Heading, TableCell, etc.): scan inline text
        // starting from a fresh block boundary. Heading `# ` markers have
        // already been stripped by the Markdown parser.
        leaf => {
            let mut prev_char = None;
            walk_inline_for_tags(leaf, &mut prev_char, seen, out);
        }
    }
}

fn walk_inline_for_tags(
    node: &Node,
    prev_char: &mut Option<char>,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    match node {
        Node::Text(text) => scan_text_for_tags(&text.value, prev_char, seen, out),
        Node::Break(_) => *prev_char = Some('\n'),
        // Inline code, links (including GFM autolinks), images, HTML and math
        // are not prose tags; leave a non-boundary marker so adjacent `#foo`
        // (such as `` `code`#foo `` or `[link](url)#foo`) does not match.
        Node::InlineCode(_)
        | Node::InlineMath(_)
        | Node::Link(_)
        | Node::LinkReference(_)
        | Node::Image(_)
        | Node::ImageReference(_)
        | Node::Html(_)
        | Node::FootnoteReference(_) => *prev_char = Some('x'),
        // Formatting wrappers (Emphasis, Strong, Delete) and leaf block roots
        // forward the boundary character across their inline children.
        other => {
            for child in other.children().into_iter().flatten() {
                walk_inline_for_tags(child, prev_char, seen, out);
            }
        }
    }
}

fn scan_text_for_tags(
    text: &str,
    prev_char: &mut Option<char>,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    let mut iter = text.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        if ch == '#' && is_tag_boundary(*prev_char) {
            let start = idx + '#'.len_utf8();
            if let Some(&(_, first)) = iter.peek()
                && first.is_alphanumeric()
            {
                let mut end = start;
                let mut last = '#';
                while let Some(&(c_idx, c)) = iter.peek() {
                    if is_tag_char(c) {
                        end = c_idx + c.len_utf8();
                        last = c;
                        iter.next();
                    } else {
                        break;
                    }
                }
                let raw = text[start..end].trim_end_matches('/');
                if !raw.is_empty() && !is_hex_color(raw) {
                    push_unique_tag(raw, seen, out);
                }
                *prev_char = Some(last);
                continue;
            }
        }
        *prev_char = Some(ch);
    }
}

fn is_tag_boundary(prev: Option<char>) -> bool {
    match prev {
        None => true,
        Some(c) if c.is_whitespace() => true,
        Some(c) => matches!(
            c,
            '(' | '['
                | '{'
                | '（'
                | '【'
                | '「'
                | '『'
                | '《'
                | '〈'
                | '〔'
                | '“'
                | '‘'
                | '，'
                | '、'
                | '：'
                | '；'
                | '。'
        ),
    }
}

fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '/')
}

/// Matches CSS hex colors (`#RGB`, `#RRGGBB`, `#RRGGBBAA`) so inline color
/// literals are never mistaken for hashtags.
fn is_hex_color(raw: &str) -> bool {
    matches!(raw.len(), 3 | 6 | 8) && raw.bytes().all(|b| b.is_ascii_hexdigit())
}

fn push_unique_tag(raw: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    let normalized = raw.to_lowercase();
    if seen.insert(normalized.clone()) {
        out.push(normalized);
    }
}

// ----- YAML front matter `tags:` parsing ------------------------------------

fn extract_yaml_tags(yaml: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    let lines: Vec<&str> = yaml.lines().collect();
    let mut i = 0;
    while i < lines.len() {
        let line = lines[i];
        // Only match top-level `tags:` keys.
        if line.starts_with([' ', '\t']) {
            i += 1;
            continue;
        }
        let Some((key, rest)) = line.split_once(':') else {
            i += 1;
            continue;
        };
        if !key.trim().eq_ignore_ascii_case("tags") {
            i += 1;
            continue;
        }

        let value = rest.trim();
        if let Some(after_open) = value.strip_prefix('[') {
            // Inline flow list `[a, b]` (also supports multiline `[...\n...]`).
            let mut flow = after_open.to_owned();
            while !has_unquoted_char(&flow, ']') && i + 1 < lines.len() {
                i += 1;
                flow.push(' ');
                flow.push_str(lines[i].trim());
            }
            let inner = slice_before_unquoted_char(&flow, ']');
            for item in split_unquoted_commas(inner) {
                push_frontmatter_tag(item, seen, out);
            }
            i += 1;
        } else if value.is_empty() || value.starts_with('#') {
            // Multiline block list:
            // tags:
            //   - a
            //   - b
            i += 1;
            while i < lines.len() {
                let trimmed = lines[i].trim();
                if trimmed.is_empty() || trimmed.starts_with('#') {
                    i += 1;
                    continue;
                }
                if let Some(after_dash) = trimmed.strip_prefix('-')
                    && (after_dash.is_empty() || after_dash.starts_with([' ', '\t']))
                {
                    let raw_item = strip_yaml_trailing_comment(after_dash.trim());
                    push_frontmatter_tag(raw_item, seen, out);
                    i += 1;
                    continue;
                }
                break;
            }
        } else {
            // Single scalar or comma-separated scalars: `tags: rust` or
            // `tags: rust, work`.
            let cleaned = strip_yaml_trailing_comment(value);
            if is_single_quoted_scalar(cleaned) {
                push_frontmatter_tag(cleaned, seen, out);
            } else {
                for item in split_unquoted_commas(cleaned) {
                    push_frontmatter_tag(item, seen, out);
                }
            }
            i += 1;
        }
    }
}

fn push_frontmatter_tag(raw: &str, seen: &mut HashSet<String>, out: &mut Vec<String>) {
    let unquoted = strip_matching_quotes(raw.trim());
    let cleaned = unquoted.trim();
    let cleaned = cleaned.strip_prefix('#').unwrap_or(cleaned).trim();
    if !cleaned.is_empty() {
        push_unique_tag(cleaned, seen, out);
    }
}

fn strip_matching_quotes(s: &str) -> String {
    if s.len() >= 2 && s.starts_with('"') && s.ends_with('"') {
        unescape_double_quoted(&s[1..s.len() - 1])
    } else if s.len() >= 2 && s.starts_with('\'') && s.ends_with('\'') {
        s[1..s.len() - 1].replace("''", "'")
    } else {
        s.to_owned()
    }
}

fn unescape_double_quoted(inner: &str) -> String {
    let mut out = String::with_capacity(inner.len());
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && matches!(chars.peek(), Some('"' | '\\')) {
            if let Some(escaped) = chars.next() {
                out.push(escaped);
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn is_single_quoted_scalar(s: &str) -> bool {
    let Some(quote) = s.chars().next().filter(|c| matches!(c, '"' | '\'')) else {
        return false;
    };
    if s.len() < 2 || !s.ends_with(quote) {
        return false;
    }
    // Verify the opening quote is not closed before the final character.
    let inner = &s[1..s.len() - 1];
    let mut chars = inner.chars().peekable();
    while let Some(ch) = chars.next() {
        if quote == '"' && ch == '\\' && chars.peek().is_some() {
            chars.next();
            continue;
        }
        if quote == '\'' && ch == '\'' && chars.peek() == Some(&'\'') {
            chars.next();
            continue;
        }
        if ch == quote {
            return false;
        }
    }
    true
}

fn has_unquoted_char(s: &str, target: char) -> bool {
    find_unquoted_char(s, target).is_some()
}

fn slice_before_unquoted_char(s: &str, target: char) -> &str {
    match find_unquoted_char(s, target) {
        Some(idx) => &s[..idx],
        None => s,
    }
}

fn find_unquoted_char(s: &str, target: char) -> Option<usize> {
    let mut quote: Option<char> = None;
    let mut chars = s.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        match quote {
            Some('"') => {
                if ch == '\\' && chars.peek().is_some() {
                    chars.next();
                } else if ch == '"' {
                    quote = None;
                }
            }
            Some('\'') => {
                if ch == '\'' {
                    if chars.peek().is_some_and(|&(_, next)| next == '\'') {
                        chars.next();
                    } else {
                        quote = None;
                    }
                }
            }
            _ => {
                if ch == target {
                    return Some(idx);
                }
                if matches!(ch, '"' | '\'') {
                    quote = Some(ch);
                }
            }
        }
    }
    None
}

fn split_unquoted_commas(s: &str) -> Vec<&str> {
    let mut parts = Vec::new();
    let mut start = 0;
    let mut quote: Option<char> = None;
    let mut chars = s.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        match quote {
            Some('"') => {
                if ch == '\\' && chars.peek().is_some() {
                    chars.next();
                } else if ch == '"' {
                    quote = None;
                }
            }
            Some('\'') => {
                if ch == '\'' {
                    if chars.peek().is_some_and(|&(_, next)| next == '\'') {
                        chars.next();
                    } else {
                        quote = None;
                    }
                }
            }
            _ => {
                if ch == ',' {
                    parts.push(&s[start..idx]);
                    start = idx + ','.len_utf8();
                } else if matches!(ch, '"' | '\'') {
                    quote = Some(ch);
                }
            }
        }
    }
    parts.push(&s[start..]);
    parts
}

/// Strips a trailing `# comment` preceded by whitespace outside quotes (where
/// `#` is followed by whitespace or end-of-line), while keeping leading or
/// comma-separated `#tag` tokens intact.
fn strip_yaml_trailing_comment(s: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev_space = false;
    let mut chars = s.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        match quote {
            Some('"') => {
                if ch == '\\' && chars.peek().is_some() {
                    chars.next();
                } else if ch == '"' {
                    quote = None;
                }
                prev_space = false;
            }
            Some('\'') => {
                if ch == '\'' {
                    if chars.peek().is_some_and(|&(_, next)| next == '\'') {
                        chars.next();
                    } else {
                        quote = None;
                    }
                }
                prev_space = false;
            }
            _ => {
                if ch == '#'
                    && prev_space
                    && chars.peek().is_none_or(|&(_, next)| next.is_whitespace())
                {
                    return s[..idx].trim_end();
                }
                if matches!(ch, '"' | '\'') {
                    quote = Some(ch);
                    prev_space = false;
                } else {
                    prev_space = ch.is_whitespace();
                }
            }
        }
    }
    s.trim_end()
}

// ----- Task summary from mdast ----------------------------------------------

#[derive(Debug, Default, Clone, Copy)]
struct TaskSummary {
    has_open: bool,
    has_done: bool,
}

impl TaskSummary {
    fn from_ast(root: &Node) -> Self {
        fn walk(node: &Node, summary: &mut TaskSummary) {
            if summary.has_open && summary.has_done {
                return;
            }
            if let Node::ListItem(item) = node {
                match item.checked {
                    Some(false) => summary.has_open = true,
                    Some(true) => summary.has_done = true,
                    None => {}
                }
            }
            for child in node.children().into_iter().flatten() {
                walk(child, summary);
            }
        }

        let mut summary = Self::default();
        walk(root, &mut summary);
        summary
    }

    fn has_todo(self) -> bool {
        self.has_open || self.has_done
    }
}

// ----- Query tokenization and parsing ---------------------------------------

#[derive(Debug, Clone, Copy)]
struct RawToken<'a> {
    slice: &'a str,
}

fn scan_raw_tokens(raw: &str) -> Vec<RawToken<'_>> {
    let mut tokens = Vec::new();
    let bytes = raw.as_bytes();
    let len = bytes.len();
    let mut i = 0;

    while i < len {
        while i < len {
            let Some(ch) = raw[i..].chars().next() else {
                break;
            };
            if ch.is_whitespace() {
                i += ch.len_utf8();
            } else {
                break;
            }
        }
        if i >= len {
            break;
        }

        let start = i;
        let mut in_quotes = false;
        while i < len {
            let Some(ch) = raw[i..].chars().next() else {
                break;
            };
            if in_quotes {
                if ch == '\\' && i + 1 < len && bytes[i + 1] == b'"' {
                    i += 2;
                    continue;
                }
                i += ch.len_utf8();
                if ch == '"' {
                    in_quotes = false;
                }
            } else if ch.is_whitespace() {
                break;
            } else {
                if ch == '"' {
                    in_quotes = true;
                }
                i += ch.len_utf8();
            }
        }
        tokens.push(RawToken {
            slice: &raw[start..i],
        });
    }

    tokens
}

fn parse_clause(raw: &str) -> Option<Clause> {
    if raw.is_empty() {
        return None;
    }

    // A leading `-` negates the clause, except for a standalone `-` or a
    // double-dash flag such as `--release`.
    let (negated, body) = match raw.strip_prefix('-') {
        Some(rest) if !rest.is_empty() && !rest.starts_with('-') => (true, rest),
        _ => (false, raw),
    };

    // Fully quoted tokens (`"exact phrase"`, `"color:yellow"`, `"-draft"`)
    // always search for literal text.
    if let Some(unquoted) = parse_whole_quoted(body) {
        if unquoted.is_empty() {
            return None;
        }
        return Some(Clause {
            negated,
            predicate: Predicate::Text(unquoted.to_lowercase()),
        });
    }

    // `#tag` shorthand.
    if let Some(tag) = parse_inline_tag_token(body) {
        return Some(Clause {
            negated,
            predicate: Predicate::Tag(tag),
        });
    }

    // Structured `key:value` filter (unknown keys or values fall through to
    // plain text below).
    if let Some((key, val_raw)) = body.split_once(':')
        && !key.is_empty()
        && !key.contains('"')
        && let Some(predicate) = parse_key_value_predicate(key, val_raw)
    {
        return Some(Clause { negated, predicate });
    }

    let text = unquote_inline(body);
    if text.is_empty() {
        return None;
    }
    Some(Clause {
        negated,
        predicate: Predicate::Text(text.to_lowercase()),
    })
}

/// If `s` starts with `"` and either ends at its matching closing `"` or is an
/// unclosed quoted token (while the user is still typing), returns the unquoted
/// content.
fn parse_whole_quoted(s: &str) -> Option<String> {
    let rest = s.strip_prefix('"')?;
    let mut out = String::with_capacity(rest.len());
    let mut chars = rest.char_indices().peekable();
    while let Some((idx, ch)) = chars.next() {
        if ch == '\\' && chars.peek().is_some_and(|&(_, next)| next == '"') {
            chars.next();
            out.push('"');
        } else if ch == '"' {
            let end = idx + '"'.len_utf8();
            return (end == rest.len()).then_some(out);
        } else {
            out.push(ch);
        }
    }
    // Unclosed quote: accept up to the end of input so live search works while
    // typing.
    Some(out)
}

fn parse_inline_tag_token(body: &str) -> Option<String> {
    let rest = body.strip_prefix('#')?;
    let first = rest.chars().next()?;
    if !first.is_alphanumeric()
        || rest.ends_with('/')
        || !rest.chars().all(is_tag_char)
        || is_hex_color(rest)
    {
        return None;
    }
    Some(rest.to_lowercase())
}

fn parse_key_value_predicate(key: &str, val_raw: &str) -> Option<Predicate> {
    let (val, was_quoted) = match parse_whole_quoted(val_raw) {
        Some(unquoted) => (unquoted, true),
        None => (val_raw.to_owned(), false),
    };

    match key.to_ascii_lowercase().as_str() {
        "tag" => {
            let trimmed = val.trim();
            let cleaned = trimmed.strip_prefix('#').unwrap_or(trimmed).trim();
            if cleaned.is_empty() {
                None
            } else {
                Some(Predicate::Tag(cleaned.to_lowercase()))
            }
        }
        "color" => parse_note_color(&val).map(Predicate::Color),
        "is" => match val.to_ascii_lowercase().as_str() {
            "pinned" => Some(Predicate::IsPinned),
            "tile" => Some(Predicate::IsTile),
            _ => None,
        },
        "has" => match val.to_ascii_lowercase().as_str() {
            "todo" => Some(Predicate::HasTodo),
            "open" => Some(Predicate::HasOpen),
            "done" => Some(Predicate::HasDone),
            _ => None,
        },
        "cat" | "category" => {
            if val.is_empty() && !was_quoted {
                None
            } else {
                Some(Predicate::Category(val.to_lowercase()))
            }
        }
        _ => None,
    }
}

fn parse_note_color(raw: &str) -> Option<NoteColor> {
    match raw.to_ascii_lowercase().as_str() {
        "yellow" => Some(NoteColor::Yellow),
        "green" => Some(NoteColor::Green),
        "blue" => Some(NoteColor::Blue),
        "pink" => Some(NoteColor::Pink),
        "purple" => Some(NoteColor::Purple),
        "gray" => Some(NoteColor::Gray),
        _ => None,
    }
}

/// Strips unescaped quote delimiters inside a fallback token (e.g.
/// `foo:"bar baz"` -> `foo:bar baz`), leaving ordinary tokens unchanged.
fn unquote_inline(s: &str) -> String {
    if !s.contains('"') {
        return s.to_owned();
    }
    let mut out = String::with_capacity(s.len());
    let mut in_quotes = false;
    let mut chars = s.chars().peekable();
    while let Some(ch) = chars.next() {
        if in_quotes && ch == '\\' && chars.peek() == Some(&'"') {
            chars.next();
            out.push('"');
        } else if ch == '"' {
            in_quotes = !in_quotes;
        } else {
            out.push(ch);
        }
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- Tag extraction -----

    #[test]
    fn extracts_yaml_frontmatter_inline_and_multiline_lists() {
        let inline =
            "---\ntitle: Demo\ntags: [Rust, \"#Work\", 'project/alpha', 筆記]\n---\n\nBody";
        assert_eq!(
            extract_tags(inline),
            vec!["rust", "work", "project/alpha", "筆記"]
        );

        let multiline = concat!(
            "---\n",
            "title: Demo\n",
            "tags:\n",
            "  - Rust\n",
            "  - \"#Work\"\n",
            "  - 'daily/log'\n",
            "  - #unquoted-hash\n",
            "  - 學習 # trailing comment\n",
            "author: Huly\n",
            "---\n",
            "\nBody\n",
        );
        assert_eq!(
            extract_tags(multiline),
            vec!["rust", "work", "daily/log", "unquoted-hash", "學習"]
        );

        let flush_list = "---\ntags:\n- alpha\n- beta\n---\n";
        assert_eq!(extract_tags(flush_list), vec!["alpha", "beta"]);

        let scalar = "---\ntags: rust, #go\n---\n";
        assert_eq!(extract_tags(scalar), vec!["rust", "go"]);

        let crlf = "---\r\ntags: [One, Two]\r\n---\r\n\r\nHello #three\r\n";
        assert_eq!(extract_tags(crlf), vec!["one", "two", "three"]);
    }

    #[test]
    fn extracts_inline_tags_with_ascii_cjk_punctuation_and_deduplication() {
        let body = concat!(
            "---\n",
            "tags: [Rust, work]\n",
            "---\n\n",
            "#rust is great! Also (#Work), [#project/v2], {#foo_bar-1}.\n",
            "中文標籤：#工作、#生活，#計畫/2026。（#學習）【#筆記】\n",
            "**#bold** *#italic* ~~#old~~\n",
            "- [ ] buy milk #errands\n",
            "> quoted #idea\n",
            "#duplicate #DUPLICATE #Duplicate\n",
        );
        assert_eq!(
            extract_tags(body),
            vec![
                "rust",
                "work",
                "project/v2",
                "foo_bar-1",
                "工作",
                "生活",
                "計畫/2026",
                "學習",
                "筆記",
                "bold",
                "italic",
                "old",
                "errands",
                "idea",
                "duplicate",
            ]
        );
    }

    #[test]
    fn ignores_headings_urls_hex_colors_and_code() {
        let body = concat!(
            "# Heading One\n",
            "## Heading Two\n",
            "### Heading Three\n",
            "##NotAHeading\n\n",
            "Visit https://example.com#frag and <https://example.com/a#section>.\n",
            "See [docs](https://example.com#anchor) and [ref][r].\n",
            "Also [#link-text](https://example.com#frag) and ![img](images/a.png#frag).\n",
            "Colors: #fff #000 #1a2b3c #FF00AA #12345678.\n",
            "Not boundaries: C# F# issue#123 word#tag `code`#attached.\n",
            "Inline code: `#inline-tag` and ``#double-tick``.\n\n",
            "```rust\n",
            "// #fenced-tag\n",
            "let color = \"#rust\";\n",
            "```\n\n",
            "~~~md\n",
            "#tilde-tag\n",
            "~~~\n\n",
            "    #indented-code-tag\n\n",
            "<div data-tag=\"#html-tag\" style=\"color:#abcdef\"></div>\n\n",
            "[r]: https://example.com#def-frag\n\n",
            "Actual tag: #kept and #db.\n",
        );
        assert_eq!(extract_tags(body), vec!["kept", "db"]);
    }

    #[test]
    fn heading_can_still_contain_explicit_inline_tag() {
        assert_eq!(extract_tags("# Release Notes #v2"), vec!["v2"]);
        assert!(extract_tags("# Just a Heading\n## Another Heading").is_empty());
    }

    #[test]
    fn frontmatter_edge_cases_do_not_panic_or_leak() {
        assert!(extract_tags("---\ntags: []\n---\n").is_empty());
        assert!(extract_tags("---\ntags: [\"\", \"#\"]\n---\n").is_empty());
        assert!(extract_tags("---\ntags:\ntitle: Next\n---\n").is_empty());
        assert!(extract_tags("text\n\n---\n\ntags: [not-frontmatter]\n").is_empty());
        assert_eq!(
            extract_tags("---\ntags: [\n  alpha,\n  beta\n]\n---\n"),
            vec!["alpha", "beta"]
        );
        assert_eq!(
            extract_tags("---\ntags: [a, b] # comment\n---\n"),
            vec!["a", "b"]
        );
    }

    #[test]
    fn collect_tags_sorts_by_count_desc_then_name_asc() {
        let a = Note::new("#rust #rust #zebra");
        let b = Note::new("#rust #alpha");
        let c = Note::new("---\ntags: [alpha, beta]\n---\n");
        assert_eq!(
            collect_tags([&a, &b, &c]),
            vec![
                ("alpha".to_owned(), 2),
                ("rust".to_owned(), 2),
                ("beta".to_owned(), 1),
                ("zebra".to_owned(), 1),
            ]
        );
    }

    // ----- Structured SearchQuery -----

    fn sample_note(body: &str) -> Note {
        Note::new(body)
    }

    #[test]
    fn empty_and_plain_queries_remain_backward_compatible() {
        let mut note = sample_note("# Gro**ceries**\n\nBuy MILK and eggs");
        note.category = "Home".into();
        note.title_override = Some("Weekend Shopping".into());

        let empty = SearchQuery::parse("   ");
        assert!(empty.is_empty());
        assert!(empty.matches(&note));

        assert!(SearchQuery::parse("milk").matches(&note));
        assert!(SearchQuery::parse("EGGS milk").matches(&note));
        assert!(SearchQuery::parse("shopping").matches(&note));
        assert!(SearchQuery::parse("home").matches(&note));
        assert!(!SearchQuery::parse("milk bread").matches(&note));

        // Terms must not span field boundaries.
        let mut boundary = sample_note("tail");
        boundary.title_override = Some("head".into());
        assert!(!SearchQuery::parse("headtail").matches(&boundary));
    }

    #[test]
    fn quoted_phrases_and_negation() {
        let note = sample_note("# Plan\n\nShip the exact phrase soon, not a rough draft.");
        let other = sample_note("# Plan\n\nExact words in a different phrase.");

        assert!(SearchQuery::parse("\"exact phrase\"").matches(&note));
        assert!(!SearchQuery::parse("\"exact phrase\"").matches(&other));

        assert!(SearchQuery::parse("plan -rough").matches(&other));
        assert!(!SearchQuery::parse("plan -draft").matches(&note));
        assert!(!SearchQuery::parse("-\"exact phrase\"").matches(&note));
        assert!(SearchQuery::parse("-\"exact phrase\"").matches(&other));

        // Unclosed quote still matches while typing.
        assert!(SearchQuery::parse("\"exact phr").matches(&note));

        // Escaped quote inside phrase.
        let quoted = sample_note("He said \"hello\" loudly");
        assert!(SearchQuery::parse("\"said \\\"hello\\\"\"").matches(&quoted));

        // Quoted filter syntax searches literally.
        let literal = sample_note("Use color:yellow in search");
        assert!(SearchQuery::parse("\"color:yellow\"").matches(&literal));
        let mut blue_literal = sample_note("Use color:yellow in search");
        blue_literal.color = NoteColor::Blue;
        assert!(SearchQuery::parse("\"color:yellow\"").matches(&blue_literal));
        assert!(!SearchQuery::parse("color:yellow").matches(&blue_literal));

        // Standalone `-` and CLI flags `--release` stay plain text.
        let cli = sample_note("cargo build --release - fast");
        assert!(SearchQuery::parse("--release").matches(&cli));
        assert!(SearchQuery::parse("build - fast").matches(&cli));
    }

    #[test]
    fn tag_filters_match_frontmatter_and_inline_tags() {
        let fm = sample_note("---\ntags: [Rust, Work]\n---\n\nNotes");
        let inline = sample_note("Working on #Rust and #設計 today");
        let code_only = sample_note("`#rust` and color #fff");

        for q in ["#rust", "#RUST", "tag:rust", "tag:#Rust", "tag:\"rust\""] {
            let query = SearchQuery::parse(q);
            assert!(query.matches(&fm), "{q} should match front matter");
            assert!(query.matches(&inline), "{q} should match inline");
            assert!(!query.matches(&code_only), "{q} must not match code span");
        }

        assert!(SearchQuery::parse("#設計").matches(&inline));
        assert!(SearchQuery::parse("-#work").matches(&inline));
        assert!(!SearchQuery::parse("-#work").matches(&fm));
        assert!(!SearchQuery::parse("-tag:rust").matches(&fm));
        assert!(SearchQuery::parse("-tag:rust").matches(&code_only));

        // Hex color in search falls back to plain text so users can still find it.
        assert!(SearchQuery::parse("#fff").matches(&code_only));
    }

    #[test]
    fn color_filter_matches_all_variants_and_negation() {
        for (name, color) in [
            ("yellow", NoteColor::Yellow),
            ("green", NoteColor::Green),
            ("blue", NoteColor::Blue),
            ("pink", NoteColor::Pink),
            ("purple", NoteColor::Purple),
            ("gray", NoteColor::Gray),
        ] {
            let mut note = sample_note("body");
            note.color = color;
            assert!(SearchQuery::parse(&format!("color:{name}")).matches(&note));
            assert!(SearchQuery::parse(&format!("COLOR:{}", name.to_uppercase())).matches(&note));
            assert!(!SearchQuery::parse(&format!("-color:{name}")).matches(&note));
        }

        let mut yellow = sample_note("body");
        yellow.color = NoteColor::Yellow;
        assert!(SearchQuery::parse("-color:gray").matches(&yellow));
        assert!(!SearchQuery::parse("color:gray").matches(&yellow));
    }

    #[test]
    fn flag_filters_pinned_and_tile() {
        let plain = sample_note("plain");
        let mut pinned = sample_note("pinned");
        pinned.pinned = true;
        let mut tile = sample_note("tile");
        tile.tile_open = true;

        assert!(SearchQuery::parse("is:pinned").matches(&pinned));
        assert!(!SearchQuery::parse("is:pinned").matches(&plain));
        assert!(SearchQuery::parse("-is:pinned").matches(&plain));

        assert!(SearchQuery::parse("is:tile").matches(&tile));
        assert!(!SearchQuery::parse("is:tile").matches(&plain));
        assert!(SearchQuery::parse("-is:tile").matches(&plain));
    }

    #[test]
    fn task_filters_todo_open_and_done() {
        let no_tasks = sample_note("- plain bullet\n```\n- [ ] code\n```\n");
        let open_only = sample_note("- [ ] buy milk\n");
        let done_only = sample_note("- [x] shipped\n- [X] verified\n");
        let mixed = sample_note("- [ ] open item\n- [x] done item\n");

        assert!(!SearchQuery::parse("has:todo").matches(&no_tasks));
        assert!(SearchQuery::parse("has:todo").matches(&open_only));
        assert!(SearchQuery::parse("has:todo").matches(&done_only));
        assert!(SearchQuery::parse("has:todo").matches(&mixed));

        assert!(!SearchQuery::parse("has:open").matches(&no_tasks));
        assert!(SearchQuery::parse("has:open").matches(&open_only));
        assert!(!SearchQuery::parse("has:open").matches(&done_only));
        assert!(SearchQuery::parse("has:open").matches(&mixed));

        assert!(!SearchQuery::parse("has:done").matches(&no_tasks));
        assert!(!SearchQuery::parse("has:done").matches(&open_only));
        assert!(SearchQuery::parse("has:done").matches(&done_only));
        assert!(SearchQuery::parse("has:done").matches(&mixed));

        assert!(SearchQuery::parse("has:todo -has:open").matches(&done_only));
        assert!(!SearchQuery::parse("has:todo -has:open").matches(&mixed));
    }

    #[test]
    fn category_filters_support_aliases_quotes_and_negation() {
        let mut work = sample_note("report");
        work.category = "Work".into();
        let mut my_work = sample_note("sprint");
        my_work.category = "My Work".into();
        let uncategorized = sample_note("inbox");

        assert!(SearchQuery::parse("cat:work").matches(&work));
        assert!(!SearchQuery::parse("cat:work").matches(&my_work));
        assert!(SearchQuery::parse("category:\"my work\"").matches(&my_work));
        assert!(SearchQuery::parse("cat:\"MY WORK\"").matches(&my_work));
        assert!(!SearchQuery::parse("-cat:work").matches(&work));
        assert!(SearchQuery::parse("-cat:work").matches(&my_work));
        assert!(SearchQuery::parse("cat:\"\"").matches(&uncategorized));
        assert!(!SearchQuery::parse("cat:\"\"").matches(&work));
    }

    #[test]
    fn graceful_fallback_for_unknown_colon_tokens() {
        let note = sample_note(
            "Meeting at 12:30, see std::io and http://example.com/a:b plus foo:bar and color:orange",
        );
        assert!(SearchQuery::parse("12:30").matches(&note));
        assert!(SearchQuery::parse("std::io").matches(&note));
        assert!(SearchQuery::parse("http://example.com/a:b").matches(&note));
        assert!(SearchQuery::parse("foo:bar").matches(&note));
        assert!(SearchQuery::parse("color:orange").matches(&note));
        assert!(!SearchQuery::parse("-12:30").matches(&note));
        assert!(!SearchQuery::parse("99:99").matches(&note));
    }

    #[test]
    fn combined_structured_query() {
        let mut matching = sample_note("# Sprint #rust\n\n- [ ] write parser\n\"ready\"");
        matching.color = NoteColor::Blue;
        matching.pinned = true;
        matching.category = "My Work".into();

        let mut wrong_color = matching.clone();
        wrong_color.color = NoteColor::Gray;

        let query =
            SearchQuery::parse("#rust color:blue is:pinned has:open category:\"my work\" -draft");
        assert!(query.matches(&matching));
        assert!(!query.matches(&wrong_color));
    }

    #[test]
    fn toggle_tag_in_query_and_has_tag_filter() {
        assert_eq!(toggle_tag_in_query("", "rust"), "#rust");
        assert_eq!(toggle_tag_in_query("   ", "Rust"), "#rust");
        assert_eq!(toggle_tag_in_query("#rust", "rust"), "");
        assert_eq!(toggle_tag_in_query("#Rust", "rust"), "");
        assert_eq!(toggle_tag_in_query("tag:rust", "rust"), "");
        assert_eq!(
            toggle_tag_in_query("category:\"my work\" #rust has:open", "rust"),
            "category:\"my work\" has:open"
        );
        assert_eq!(
            toggle_tag_in_query("category:\"my work\" has:open", "rust"),
            "category:\"my work\" has:open #rust"
        );
        // Negated tag is not treated as active and is preserved.
        assert!(!SearchQuery::parse("-#rust").has_tag_filter("rust"));
        assert!(SearchQuery::parse("#Rust").has_tag_filter("rust"));
        assert!(SearchQuery::parse("tag:rust").has_tag_filter("rust"));
        assert!(!SearchQuery::parse("\"#rust\"").has_tag_filter("rust"));

        // Exotic front matter tags containing spaces round-trip cleanly via `tag:"..."`.
        let added = toggle_tag_in_query("hello", "my tag");
        assert_eq!(added, "hello tag:\"my tag\"");
        assert!(SearchQuery::parse(&added).has_tag_filter("my tag"));
        assert_eq!(toggle_tag_in_query(&added, "my tag"), "hello");
    }
}
