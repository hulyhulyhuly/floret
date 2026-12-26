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
//! `has:done`, `has:links`, `links:`, `cat:`, `category:`) with zero extra
//! dependencies. Unknown
//! `key:value` tokens such as `12:30`, `std::io` or `https://example.com` fall
//! back to plain text search so ordinary queries never break.

use std::collections::{HashMap, HashSet};

use markdown::mdast::Node;

use crate::links::LinkGraph;
use crate::markdown::text_source;
use crate::model::{NOTE_ID_PREFIX_MIN_LEN, Note, NoteColor};

/// Extracts unique, lowercase-normalized tags from a Markdown note body in
/// deterministic order (YAML front matter first, then inline `#tag` tokens in
/// document order).
///
/// Recognized sources:
/// - Top-level YAML front matter `tags:` entries (inline `[a, b]` flow lists,
///   multiline `- a` block lists, or scalar / comma-separated values), stripping
///   optional surrounding quotes and a leading `#`.
/// - Inline `#tag` tokens in prose: a Unicode letter or digit followed by any of
///   letters, digits, combining marks, `-`, `_`, `/`. The `#` must be preceded
///   by start-of-line/block, whitespace, an opening bracket or quote, CJK
///   punctuation, or one of `) ] } ! , ;`.
///
/// Explicitly ignored:
/// - Markdown heading markers (`# Heading`, `## Heading`)
/// - URL fragments (`https://example.com#frag`, `[link](url#frag)`)
/// - Hex color codes of 3, 6 or 8 digits (`#fff`, `#1a2b3c`, `#12345678`). The
///   4-digit `#RGBA` form is deliberately kept as a tag, because `#cafe`,
///   `#face` or `#2026` are far more likely to be meant as tags than colors.
/// - A `#` written as a backslash escape (`\#`) or character reference
///   (`&#35;`, `&num;`)
/// - Anything inside fenced/indented code blocks, inline code spans or raw HTML.
///   Math syntax is not enabled in the parser, so `$...$` is ordinary prose.
pub fn extract_tags(body: &str) -> Vec<String> {
    match crate::markdown::parse(body) {
        Some(root) => extract_tags_from_ast(&root, body),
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
/// - Colors: `color:` and a [`NoteColor`], such as `color:teal` or `color:#7c3aed`
/// - Flags: `is:pinned`, `is:tile` (matches open desktop tiles, i.e.
///   `note.tile_open`)
/// - Tasks: `has:todo` (any GFM task item), `has:open` (unchecked `- [ ]`),
///   `has:done` (checked `- [x]` / `- [X]`)
/// - Links: `has:links` (linked with any other note, in either direction),
///   `links:0193a4b2` (linked with a note whose id begins like this)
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
    HasLinks,
    /// Lowercase hex digits, without hyphens.
    LinkedWith(String),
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

    /// The links between `notes`, for [`Self::matches`], if the query asks for any.
    pub fn links_among(&self, notes: &[Note]) -> LinkGraph {
        let asks = self.clauses.iter().any(|clause| {
            matches!(
                clause.predicate,
                Predicate::HasLinks | Predicate::LinkedWith(_)
            )
        });
        if asks {
            LinkGraph::of(notes)
        } else {
            LinkGraph::default()
        }
    }

    /// Evaluates every clause against `note`. `links` are those of the whole library.
    pub fn matches(&self, note: &Note, links: &LinkGraph) -> bool {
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
                Predicate::HasLinks => !links.linked_with(note.id).is_empty(),
                Predicate::LinkedWith(prefix) => links
                    .linked_with(note.id)
                    .iter()
                    .any(|linked| linked.id.short(prefix.len()) == *prefix),
                Predicate::Category(target) => {
                    let cat = category_lower.get_or_insert_with(|| note.category.to_lowercase());
                    cat == target
                }
                Predicate::Tag(target) => {
                    let note_tags = tags.get_or_insert_with(|| {
                        let root = ast.get_or_insert_with(|| crate::markdown::parse(&note.body));
                        root.as_ref()
                            .map(|root| extract_tags_from_ast(root, &note.body))
                            .unwrap_or_default()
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
/// parse as bare `#tag`) is appended. If the query ends inside an unterminated
/// quote, the new filter is inserted before that token instead, since anything
/// appended after it would become part of the quoted text.
pub fn toggle_tag_in_query(query: &str, tag: &str) -> String {
    let target = normalize_tag_lookup(tag);
    if target.is_empty() {
        return query.to_owned();
    }

    let tokens = scan_raw_tokens(query);
    let mut kept: Vec<&str> = Vec::with_capacity(tokens.len() + 1);
    let mut removed = false;
    // Only the last token can be unterminated: an open quote swallows the rest
    // of the input.
    let ends_in_quote = tokens.last().is_some_and(|token| token.unterminated);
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
        return kept.join(" ");
    }
    let formatted = format_tag_token(&target);
    // Inserting in front leaves the user's text untouched. Closing the quote
    // instead would fail after a trailing `\`, which would escape it.
    let at = kept.len() - usize::from(ends_in_quote);
    kept.insert(at, &formatted);
    kept.join(" ")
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

/// `source` must be the text `root` was parsed from.
fn extract_tags_from_ast(root: &Node, source: &str) -> Vec<String> {
    let mut seen = HashSet::new();
    let mut out = Vec::new();
    walk_block_for_tags(root, source, &mut seen, &mut out);
    out
}

fn walk_block_for_tags(
    node: &Node,
    source: &str,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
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
                walk_block_for_tags(child, source, seen, out);
            }
        }
        // Leaf blocks (Paragraph, Heading, TableCell, etc.): scan inline text
        // starting from a fresh block boundary. Heading `# ` markers have
        // already been stripped by the Markdown parser.
        leaf => {
            let mut prev_char = None;
            walk_inline_for_tags(leaf, source, &mut prev_char, seen, out);
        }
    }
}

fn walk_inline_for_tags(
    node: &Node,
    source: &str,
    prev_char: &mut Option<char>,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    match node {
        Node::Text(text) => {
            let raw = text
                .position
                .as_ref()
                .map(|p| text_source(source, p.start.offset, p.end.offset))
                .unwrap_or_default();
            scan_text_for_tags(&text.value, &escaped_hashes(raw), prev_char, seen, out);
        }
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
                walk_inline_for_tags(child, source, prev_char, seen, out);
            }
        }
    }
}

/// For every `#` that the Markdown `source` of a text node contributes to its
/// value, in order, records whether it was written as an escape or character
/// reference.
///
/// The parsed value no longer shows this, and its byte offsets drift from the
/// source after any escape, reference or stripped line prefix. None of those
/// reorder the `#` characters, so they are matched by ordinal.
fn escaped_hashes(source: &str) -> Vec<bool> {
    let mut hashes = Vec::new();
    let mut rest = source;
    while let Some(ch) = rest.chars().next() {
        let mut len = ch.len_utf8();
        match ch {
            '#' => hashes.push(false),
            // Consume the escaped punctuation too, so that in `\\&#35;` the
            // second backslash does not escape the `&`.
            '\\' => {
                if let Some(next) = rest[len..].chars().next()
                    && next.is_ascii_punctuation()
                {
                    if next == '#' {
                        hashes.push(true);
                    }
                    len += next.len_utf8();
                }
            }
            '&' => {
                if rest.starts_with("&num;") {
                    hashes.push(true);
                    len = "&num;".len();
                } else if let Some((code, reference_len)) = numeric_reference(rest) {
                    // The `#` of the reference syntax never reaches the value.
                    if code == u32::from('#') {
                        hashes.push(true);
                    }
                    len = reference_len;
                }
            }
            _ => {}
        }
        rest = &rest[len..];
    }
    hashes
}

/// Code point and byte length of a `&#35;` / `&#x23;` reference at the start of
/// `s`, using the CommonMark digit limits.
fn numeric_reference(s: &str) -> Option<(u32, usize)> {
    let body = s.strip_prefix("&#")?;
    let (digits, radix, max) = match body.strip_prefix(['x', 'X']) {
        Some(hex) => (hex, 16, 6),
        None => (body, 10, 7),
    };
    let count = digits.find(|c: char| !c.is_digit(radix))?;
    if !(1..=max).contains(&count) || !digits[count..].starts_with(';') {
        return None;
    }
    let code = u32::from_str_radix(&digits[..count], radix).ok()?;
    Some((code, s.len() - digits.len() + count + 1))
}

fn scan_text_for_tags(
    text: &str,
    escaped: &[bool],
    prev_char: &mut Option<char>,
    seen: &mut HashSet<String>,
    out: &mut Vec<String>,
) {
    let mut escaped = escaped.iter();
    let mut iter = text.char_indices().peekable();
    while let Some((idx, ch)) = iter.next() {
        // Advance once per `#`, whether or not it can start a tag.
        let is_escaped = ch == '#' && escaped.next() == Some(&true);
        if ch == '#' && !is_escaped && is_tag_boundary(*prev_char) {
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
                // ASCII closers and list separators. `. ? :` are left out
                // because of `this.#field`, `page?#anchor` and `Type::#name`;
                // quotes because of `"#selector"`.
                | ')'
                | ']'
                | '}'
                | '!'
                | ','
                | ';'
                | '（'
                | '）'
                | '【'
                | '】'
                | '「'
                | '」'
                | '『'
                | '』'
                | '《'
                | '》'
                | '〈'
                | '〉'
                | '〔'
                | '〕'
                | '“'
                | '”'
                | '‘'
                | '’'
                | '，'
                | '、'
                | '：'
                | '；'
                | '。'
                | '！'
                | '？'
                | '…'
                | '・'
        ),
    }
}

/// Whether `c` may continue a tag (the first character must be alphanumeric).
fn is_tag_char(c: char) -> bool {
    c.is_alphanumeric() || matches!(c, '-' | '_' | '/') || is_combining_mark(c)
}

/// Combining marks, without which decomposed accents and Indic or Thai words
/// would be cut short. `char::is_alphanumeric` covers only the alphabetic vowel
/// signs, not diacritics, viramas, nuktas or tone marks, and std exposes no
/// general category.
///
/// Covers the common combining blocks. A range may run across letters, digits
/// and unassigned code points, but never across punctuation or symbols.
fn is_combining_mark(c: char) -> bool {
    matches!(
        c,
        '\u{0300}'..='\u{036F}'
            | '\u{0483}'..='\u{0489}'
            | '\u{0591}'..='\u{05BD}'
            | '\u{05BF}'
            | '\u{05C1}'..='\u{05C2}'
            | '\u{05C4}'..='\u{05C5}'
            | '\u{05C7}'
            | '\u{0610}'..='\u{061A}'
            | '\u{064B}'..='\u{065F}'
            | '\u{0670}'
            | '\u{06D6}'..='\u{06DC}'
            | '\u{06DF}'..='\u{06E8}'
            | '\u{06EA}'..='\u{06ED}'
            | '\u{0900}'..='\u{0963}'
            | '\u{0981}'..='\u{09E3}'
            | '\u{09FE}'..='\u{0A75}'
            | '\u{0A81}'..='\u{0AE3}'
            | '\u{0AFA}'..='\u{0B63}'
            | '\u{0B82}'..='\u{0BD7}'
            | '\u{0C00}'..='\u{0C63}'
            | '\u{0C81}'..='\u{0C83}'
            | '\u{0CBC}'..='\u{0D4D}'
            | '\u{0D57}'..='\u{0D63}'
            | '\u{0D81}'..='\u{0DF3}'
            | '\u{0E31}'..='\u{0E3A}'
            | '\u{0E47}'..='\u{0E4E}'
            | '\u{0EB1}'..='\u{0ECE}'
            | '\u{0F18}'..='\u{0F19}'
            | '\u{0F35}'
            | '\u{0F37}'
            | '\u{0F39}'
            | '\u{0F3E}'..='\u{0F84}'
            | '\u{0F86}'..='\u{0FBC}'
            | '\u{0FC6}'
            | '\u{102B}'..='\u{103E}'
            | '\u{1056}'..='\u{109D}'
            | '\u{17B4}'..='\u{17D3}'
            | '\u{17DD}'
            | '\u{1AB0}'..='\u{1ACE}'
            | '\u{1DC0}'..='\u{1DFF}'
            | '\u{20D0}'..='\u{20F0}'
            | '\u{302A}'..='\u{302F}'
            | '\u{3099}'..='\u{309A}'
            | '\u{FE00}'..='\u{FE0F}'
            | '\u{FE20}'..='\u{FE2F}'
    )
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
            // Comments are stripped line by line: once joined, a comment would
            // swallow the items on the following lines.
            let mut flow = strip_yaml_trailing_comment(after_open).to_owned();
            while !has_unquoted_char(&flow, ']') && i + 1 < lines.len() {
                i += 1;
                flow.push(' ');
                flow.push_str(strip_yaml_trailing_comment(lines[i].trim()));
            }
            let inner = slice_before_unquoted_char(&flow, ']');
            for item in split_unquoted_commas(inner) {
                push_frontmatter_tag(item, seen, out);
            }
            i += 1;
        } else if value.is_empty()
            || (value.starts_with('#')
                && (!starts_with_hash_tag(value) || block_list_follows(&lines[i + 1..])))
        {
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

fn starts_with_hash_tag(value: &str) -> bool {
    value
        .strip_prefix('#')
        .is_some_and(|rest| rest.starts_with(char::is_alphanumeric))
}

/// Whether the next significant line is a `- item`, which makes a `#...` value
/// after `tags:` a comment on a block list rather than a scalar tag.
fn block_list_follows(lines: &[&str]) -> bool {
    lines
        .iter()
        .map(|line| line.trim())
        .find(|line| !line.is_empty() && !line.starts_with('#'))
        .is_some_and(|line| line == "-" || line.starts_with("- ") || line.starts_with("-\t"))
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

/// Strips a `# comment` that starts the text or follows whitespace, outside
/// quotes (where `#` is followed by whitespace or end-of-line), while keeping
/// leading or comma-separated `#tag` tokens intact.
fn strip_yaml_trailing_comment(s: &str) -> &str {
    let mut quote: Option<char> = None;
    let mut prev_space = true;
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
    /// The input ended inside this token's quotes.
    unterminated: bool,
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
            unterminated: in_quotes,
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
            "links" => Some(Predicate::HasLinks),
            _ => None,
        },
        "links" => parse_id_prefix(&val).map(Predicate::LinkedWith),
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

/// The beginning of a note's id, as [`crate::model::resolve_note_id`] takes it.
fn parse_id_prefix(raw: &str) -> Option<String> {
    let digits = raw.trim().replace('-', "").to_ascii_lowercase();
    let is_id = (NOTE_ID_PREFIX_MIN_LEN..=32).contains(&digits.len())
        && digits.bytes().all(|byte| byte.is_ascii_hexdigit());
    is_id.then_some(digits)
}

/// The name of a color or its code. Here the code needs its `#`: `color:bed`
/// is far more likely to be meant as text.
fn parse_note_color(raw: &str) -> Option<NoteColor> {
    raw.parse()
        .ok()
        .filter(|color: &NoteColor| color.name().is_some() || raw.starts_with('#'))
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

    /// Whether `query` finds a `note` that is linked with no other one.
    fn matches(query: &str, note: &Note) -> bool {
        SearchQuery::parse(query).matches(note, &LinkGraph::default())
    }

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
    fn query_filters_by_links() {
        let mut notes: Vec<Note> = ["see [[Plan]]", "Plan", "alone", "links to the plan"]
            .map(sample_note)
            .into();
        let plan = notes[1].id;
        notes[3].link_to(plan, None).expect("linked");
        let found = |query: &str| -> Vec<bool> {
            let query = SearchQuery::parse(query);
            let links = query.links_among(&notes);
            let found = notes.iter().map(|note| query.matches(note, &links));
            found.collect()
        };
        assert_eq!(found("has:links"), [true, true, false, true]);
        assert_eq!(found("-HAS:LINKS"), [false, false, true, false]);
        for id in [plan.to_string(), plan.short(32), plan.short(31)] {
            assert_eq!(found(&format!("links:{id}")), [true, false, false, true]);
        }
        // Neither an id nor the beginning of one.
        for text in ["links:", "links:abc", "links:plan"] {
            assert_eq!(found(text), [false; 4], "{text}");
        }
    }

    #[test]
    fn empty_and_plain_queries_remain_backward_compatible() {
        let mut note = sample_note("# Gro**ceries**\n\nBuy MILK and eggs");
        note.category = "Home".into();
        note.title_override = Some("Weekend Shopping".into());

        assert!(SearchQuery::parse("   ").is_empty());
        assert!(matches("   ", &note));

        assert!(matches("milk", &note));
        assert!(matches("EGGS milk", &note));
        assert!(matches("shopping", &note));
        assert!(matches("home", &note));
        assert!(!matches("milk bread", &note));

        // Terms must not span field boundaries.
        let mut boundary = sample_note("tail");
        boundary.title_override = Some("head".into());
        assert!(!matches("headtail", &boundary));
    }

    #[test]
    fn quoted_phrases_and_negation() {
        let note = sample_note("# Plan\n\nShip the exact phrase soon, not a rough draft.");
        let other = sample_note("# Plan\n\nExact words in a different phrase.");

        assert!(matches("\"exact phrase\"", &note));
        assert!(!matches("\"exact phrase\"", &other));

        assert!(matches("plan -rough", &other));
        assert!(!matches("plan -draft", &note));
        assert!(!matches("-\"exact phrase\"", &note));
        assert!(matches("-\"exact phrase\"", &other));

        // Unclosed quote still matches while typing.
        assert!(matches("\"exact phr", &note));

        // Escaped quote inside phrase.
        let quoted = sample_note("He said \"hello\" loudly");
        assert!(matches("\"said \\\"hello\\\"\"", &quoted));

        // Quoted filter syntax searches literally.
        let literal = sample_note("Use color:yellow in search");
        assert!(matches("\"color:yellow\"", &literal));
        let mut blue_literal = sample_note("Use color:yellow in search");
        blue_literal.color = NoteColor::Blue;
        assert!(matches("\"color:yellow\"", &blue_literal));
        assert!(!matches("color:yellow", &blue_literal));

        // Standalone `-` and CLI flags `--release` stay plain text.
        let cli = sample_note("cargo build --release - fast");
        assert!(matches("--release", &cli));
        assert!(matches("build - fast", &cli));
    }

    #[test]
    fn tag_filters_match_frontmatter_and_inline_tags() {
        let fm = sample_note("---\ntags: [Rust, Work]\n---\n\nNotes");
        let inline = sample_note("Working on #Rust and #設計 today");
        let code_only = sample_note("`#rust` and color #fff");

        for q in ["#rust", "#RUST", "tag:rust", "tag:#Rust", "tag:\"rust\""] {
            assert!(matches(q, &fm), "{q} should match front matter");
            assert!(matches(q, &inline), "{q} should match inline");
            assert!(!matches(q, &code_only), "{q} must not match code span");
        }

        assert!(matches("#設計", &inline));
        assert!(matches("-#work", &inline));
        assert!(!matches("-#work", &fm));
        assert!(!matches("-tag:rust", &fm));
        assert!(matches("-tag:rust", &code_only));

        // Hex color in search falls back to plain text so users can still find it.
        assert!(matches("#fff", &code_only));
    }

    #[test]
    fn color_filter_matches_every_color_and_negation() {
        let own = "#7c3aed".parse().expect("a color");
        for color in NoteColor::PRESETS.into_iter().chain([own]) {
            let name = color.to_string();
            let mut note = sample_note("body");
            note.color = color;
            assert!(matches(&format!("color:{name}"), &note));
            assert!(matches(&format!("COLOR:{}", name.to_uppercase()), &note));
            assert!(!matches(&format!("-color:{name}"), &note));
        }

        let mut yellow = sample_note("body");
        yellow.color = NoteColor::Yellow;
        assert!(matches("-color:gray", &yellow));
        assert!(!matches("color:gray", &yellow));

        // A word that happens to be made of hex digits is still text.
        let garden = sample_note("choose a color:bed or border");
        assert!(matches("color:bed", &garden));
    }

    #[test]
    fn flag_filters_pinned_and_tile() {
        let plain = sample_note("plain");
        let mut pinned = sample_note("pinned");
        pinned.pinned = true;
        let mut tile = sample_note("tile");
        tile.tile_open = true;

        assert!(matches("is:pinned", &pinned));
        assert!(!matches("is:pinned", &plain));
        assert!(matches("-is:pinned", &plain));

        assert!(matches("is:tile", &tile));
        assert!(!matches("is:tile", &plain));
        assert!(matches("-is:tile", &plain));
    }

    #[test]
    fn task_filters_todo_open_and_done() {
        let no_tasks = sample_note("- plain bullet\n```\n- [ ] code\n```\n");
        let open_only = sample_note("- [ ] buy milk\n");
        let done_only = sample_note("- [x] shipped\n- [X] verified\n");
        let mixed = sample_note("- [ ] open item\n- [x] done item\n");

        assert!(!matches("has:todo", &no_tasks));
        assert!(matches("has:todo", &open_only));
        assert!(matches("has:todo", &done_only));
        assert!(matches("has:todo", &mixed));

        assert!(!matches("has:open", &no_tasks));
        assert!(matches("has:open", &open_only));
        assert!(!matches("has:open", &done_only));
        assert!(matches("has:open", &mixed));

        assert!(!matches("has:done", &no_tasks));
        assert!(!matches("has:done", &open_only));
        assert!(matches("has:done", &done_only));
        assert!(matches("has:done", &mixed));

        assert!(matches("has:todo -has:open", &done_only));
        assert!(!matches("has:todo -has:open", &mixed));
    }

    #[test]
    fn category_filters_support_aliases_quotes_and_negation() {
        let mut work = sample_note("report");
        work.category = "Work".into();
        let mut my_work = sample_note("sprint");
        my_work.category = "My Work".into();
        let uncategorized = sample_note("inbox");

        assert!(matches("cat:work", &work));
        assert!(!matches("cat:work", &my_work));
        assert!(matches("category:\"my work\"", &my_work));
        assert!(matches("cat:\"MY WORK\"", &my_work));
        assert!(!matches("-cat:work", &work));
        assert!(matches("-cat:work", &my_work));
        assert!(matches("cat:\"\"", &uncategorized));
        assert!(!matches("cat:\"\"", &work));
    }

    #[test]
    fn graceful_fallback_for_unknown_colon_tokens() {
        let note = sample_note(
            "Meeting at 12:30, see std::io and http://example.com/a:b plus foo:bar and color:plaid",
        );
        assert!(matches("12:30", &note));
        assert!(matches("std::io", &note));
        assert!(matches("http://example.com/a:b", &note));
        assert!(matches("foo:bar", &note));
        assert!(matches("color:plaid", &note));
        assert!(!matches("-12:30", &note));
        assert!(!matches("99:99", &note));
    }

    #[test]
    fn combined_structured_query() {
        let mut matching = sample_note("# Sprint #rust\n\n- [ ] write parser\n\"ready\"");
        matching.color = NoteColor::Blue;
        matching.pinned = true;
        matching.category = "My Work".into();

        let mut wrong_color = matching.clone();
        wrong_color.color = NoteColor::Gray;

        let query = "#rust color:blue is:pinned has:open category:\"my work\" -draft";
        assert!(matches(query, &matching));
        assert!(!matches(query, &wrong_color));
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

    #[test]
    fn tags_follow_cjk_closing_and_sentence_punctuation() {
        for prev in "！？）】」』》〉〕”’…・".chars() {
            let body = format!("前文{prev}#待辦");
            assert_eq!(extract_tags(&body), vec!["待辦"], "after {prev}");
        }
        assert_eq!(extract_tags("太好了！#工作"), vec!["工作"]);
        assert_eq!(extract_tags("（備註）#待辦"), vec!["待辦"]);
    }

    #[test]
    fn tags_follow_selected_ascii_punctuation() {
        // Closers and list separators end a phrase, so a `#` glued to them is
        // a new word.
        for body in [
            "(note)#todo",
            "[draft]#todo",
            "{draft}#todo",
            "Done!#todo",
            "first,#todo",
            "first;#todo",
        ] {
            assert_eq!(extract_tags(body), vec!["todo"], "{body}");
        }
    }

    #[test]
    fn ambiguous_prefixes_are_not_tag_boundaries() {
        for body in [
            "C#sharp",
            "issue12#note",
            "a##b",
            "example.com/#frag",
            "?a=1&#frag",
            "color=#red",
            "this.#count",
            "index.html?#top",
            "Type::#name",
            "select \"#main\"",
            "select '#main'",
            "a>#id",
            "cafe\u{301}#tag",
        ] {
            assert!(extract_tags(body).is_empty(), "{body}");
        }
    }

    #[test]
    fn combining_marks_continue_tags() {
        // NFD accent, Hindi virama and nukta, Thai, Lao, Khmer, Arabic harakat,
        // Hebrew points and kana voicing marks.
        for tag in [
            "cafe\u{301}",
            "हिन्दी",
            "क\u{93c}िताब",
            "ที่นี่",
            "ເມືອງ",
            "ខ្មែរ",
            "مُحَمَّد",
            "שָׁלוֹם",
            "か\u{3099}っこう",
        ] {
            let body = format!("see #{tag} now");
            assert_eq!(extract_tags(&body), vec![tag], "{tag}");
            let query = format!("#{tag}");
            assert!(SearchQuery::parse(&query).has_tag_filter(tag), "{tag}");
            assert!(matches(&query, &sample_note(&body)));
            assert_eq!(toggle_tag_in_query("", tag), query);
        }
    }

    #[test]
    fn combining_marks_cannot_start_a_tag_and_punctuation_still_ends_it() {
        assert!(extract_tags("#\u{301}abc").is_empty());
        assert!(extract_tags("#\u{94d}").is_empty());
        // Danda, Thai fongman and Hebrew maqaf sit inside the mark blocks but
        // are punctuation.
        assert_eq!(extract_tags("#काम\u{964}"), vec!["काम"]);
        assert_eq!(extract_tags("#งาน\u{e4f}"), vec!["งาน"]);
        assert_eq!(extract_tags("#אב\u{5be}גד"), vec!["אב"]);
    }

    #[test]
    fn escaped_hashes_are_not_tags() {
        assert!(extract_tags("請輸入 \\#channel").is_empty());
        assert!(extract_tags("&#35;dec &#x23;hex &#X0023;upper &num;named").is_empty());
        assert!(extract_tags("# Title \\#heading").is_empty());
        // Escapes that open a text node, where the node's position starts one
        // byte late.
        assert!(extract_tags("**\\#bold**").is_empty());
        assert!(extract_tags("\\#start").is_empty());
        assert!(extract_tags("*a* \\#after ~~\\#old~~").is_empty());
        assert!(extract_tags("\\\\\\#odd").is_empty());
        assert_eq!(extract_tags("**\\\\ #kept**"), vec!["kept"]);
        // An escaped backslash leaves a literal `#` glued to a `\`.
        assert!(extract_tags("\\\\#tag").is_empty());
        assert_eq!(extract_tags("\\\\ #tag"), vec!["tag"]);
        assert!(!matches("#channel", &sample_note("\\#channel")));
    }

    #[test]
    fn escape_detection_survives_offset_drift() {
        let body =
            "中文 \\* &amp; \\#一 #二 &#x4E2D; &copy; \\_ \\#three #four &# #five \\&#35;x #six";
        assert_eq!(extract_tags(body), vec!["二", "four", "five", "six"]);

        // Line prefixes and CRLF are part of the source but not the value.
        let quoted = "> 引言 \\#a #b\r\n> \\#c #d\r\n\r\n- 項目 \\#e\r\n  #f\r\n";
        assert_eq!(extract_tags(quoted), vec!["b", "d", "f"]);

        let table = "| a \\| \\#x | #y |\n| - | - |\n| \\#z | \\| #w |\n";
        assert_eq!(extract_tags(table), vec!["y", "w"]);

        let with_bom = "\u{feff}---\ntags: [fm]\n---\n\n中 \\#no #yes";
        assert_eq!(extract_tags(with_bom), vec!["fm", "yes"]);
        assert_eq!(extract_tags("\u{feff}中 \\#no #yes"), vec!["yes"]);
        assert_eq!(
            extract_tags("- 中\t\\#no\t#yes\n\n-\t\\#no\t#tab"),
            vec!["yes", "tab"]
        );
    }

    #[test]
    fn toggling_a_tag_around_an_unterminated_quote() {
        for typed in [
            "\"abc",
            "milk \"abc def ",
            "-\"abc",
            "tag:\"my",
            "\"abc\\",
            "\"a \\\"b",
            "\"abc #rust",
        ] {
            let on = toggle_tag_in_query(typed, "rust");
            assert!(SearchQuery::parse(&on).has_tag_filter("rust"), "{on}");
            assert_eq!(toggle_tag_in_query(&on, "rust"), typed);
        }
        assert_eq!(toggle_tag_in_query("a \"b c", "rust"), "a #rust \"b c");
        // A closed quote still gets the filter appended.
        assert_eq!(toggle_tag_in_query("\"abc\"", "rust"), "\"abc\" #rust");
    }

    #[test]
    fn frontmatter_flow_list_comments_are_stripped_per_line() {
        assert_eq!(
            extract_tags("---\ntags: [\na, # first\nb\n]\n---\n"),
            vec!["a", "b"]
        );
        assert_eq!(
            extract_tags(
                "---\ntags: [ # open ]\n  # own line, ]\n  a, # ] x\n  b # last\n]\n---\n"
            ),
            vec!["a", "b"]
        );
        // `#` inside quotes and `#tag` items are not comments.
        assert_eq!(
            extract_tags("---\ntags: [\n  \"x # y\",\n  #z, '# w'\n]\n---\n"),
            vec!["x # y", "z", "w"]
        );
    }

    #[test]
    fn frontmatter_scalar_may_start_with_a_hash_tag() {
        assert_eq!(
            extract_tags("---\ntags: #rust, #go\n---\n"),
            vec!["rust", "go"]
        );
        assert_eq!(extract_tags("---\ntags: #rust # note\n---\n"), vec!["rust"]);
        // Comments on a block list stay comments, with or without a space.
        for head in ["# comment", "#comment", "#"] {
            let body = format!("---\ntags: {head}\n\n  # more\n  - a\n---\n");
            assert_eq!(extract_tags(&body), vec!["a"], "{head}");
        }
        assert!(extract_tags("---\ntags: # none yet\ntitle: x\n---\n").is_empty());
        assert!(extract_tags("---\ntags: #---\n---\n").is_empty());
    }

    #[test]
    fn four_digit_hex_looking_words_are_tags() {
        assert_eq!(
            extract_tags("#cafe #face #dead #2026 #fffa"),
            vec!["cafe", "face", "dead", "2026", "fffa"]
        );
        assert!(extract_tags("#fff #a1b2c3 #a1b2c3d4").is_empty());
    }

    #[test]
    fn dollar_spans_are_ordinary_prose() {
        assert_eq!(extract_tags("$ #cost $"), vec!["cost"]);
    }
}
