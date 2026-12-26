//! Markdown helpers built on the `markdown` (markdown-rs) mdast parser.
//!
//! The same parser backs `gpui-component`'s `TextView::markdown`, so titles,
//! excerpts and task indices derived here agree with what the note renderer
//! shows.

mod format;

use markdown::ParseOptions;
use markdown::mdast::{ListItem, Node};

pub use format::{FormatAction, apply_format};

use crate::links;

/// Maximum characters of a derived note title, excluding the ellipsis.
pub const TITLE_MAX_CHARS: usize = 80;

/// Parse options used everywhere in Floret: GitHub-flavored Markdown plus
/// YAML/TOML front matter (so metadata blocks never leak into titles).
pub fn parse_options() -> ParseOptions {
    let mut options = ParseOptions::gfm();
    options.constructs.frontmatter = true;
    options
}

/// Parses Markdown into an mdast tree.
///
/// markdown-rs only reports errors for MDX syntax, which Floret does not
/// enable, so `None` indicates a parser bug rather than invalid user input.
pub fn parse(source: &str) -> Option<Node> {
    markdown::to_mdast(source, &parse_options()).ok()
}

/// Derives a display title: the first line of the first block with visible
/// text, stripped of Markdown syntax and truncated to [`TITLE_MAX_CHARS`].
pub fn derive_title(source: &str) -> Option<String> {
    let root = parse(source)?;
    leaf_block_texts(&root).into_iter().find_map(|text| {
        let line = text.lines().map(str::trim).find(|line| !line.is_empty())?;
        Some(truncate_chars(line, TITLE_MAX_CHARS))
    })
}

/// Plain-text excerpt with collapsed whitespace, for tiles and search results.
/// Text longer than `max_chars` characters is cut and ends with `…`.
pub fn excerpt(source: &str, max_chars: usize) -> String {
    let Some(root) = parse(source) else {
        return String::new();
    };
    let joined = leaf_block_texts(&root).join(" ");
    let collapsed = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&collapsed, max_chars)
}

/// Counts words in the visible text of a note.
///
/// CJK ideographs and kana count one each (those scripts do not separate
/// words with spaces); everything else counts whitespace- or
/// punctuation-separated runs that contain at least one letter or digit, so
/// `—`, `|` or a lone `-` add nothing. Markdown syntax (heading markers, list
/// bullets, fences, link URLs, images) is not counted; code block contents
/// are.
pub fn word_count(source: &str) -> usize {
    match parse(source) {
        Some(root) => leaf_block_texts(&root)
            .iter()
            .map(|text| count_words(text))
            .sum(),
        None => count_words(source),
    }
}

/// Toggles the `task_index`-th GFM task list item (`[ ]` ⇄ `[x]`), counting
/// items in document order exactly as the renderer does: items inside code
/// blocks, HTML or front matter are never counted, while items nested in
/// blockquotes or other lists are.
///
/// Only the single byte inside the brackets changes, so indentation, list
/// markers and `\r\n` line endings are preserved byte for byte. Returns
/// `None` if there are not that many task items.
pub fn toggle_task_checkbox(source: &str, task_index: usize) -> Option<String> {
    let root = parse(source)?;
    let item_start = task_items(&root)
        .get(task_index)?
        .position
        .as_ref()?
        .start
        .offset;
    let check = find_task_check(source.as_bytes(), item_start)?;

    let replacement = match source.as_bytes()[check] {
        b' ' | b'\t' => "x",
        _ => " ",
    };
    let mut out = String::with_capacity(source.len());
    out.push_str(&source[..check]);
    out.push_str(replacement);
    out.push_str(&source[check + 1..]);
    Some(out)
}

/// A GFM task list item, as [`list_tasks`] reports it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct TaskItem {
    /// Position in document order: the `task_index` that
    /// [`toggle_task_checkbox`] (and the preview's checkboxes) use.
    pub index: usize,
    pub checked: bool,
    /// The item's own visible text with whitespace collapsed; nested lists
    /// are left out (their tasks are items of their own).
    pub text: String,
}

/// Every GFM task list item in document order, numbered exactly as
/// [`toggle_task_checkbox`] and the renderer number them (the same parser
/// and traversal), so `index` can be passed straight back to it.
pub fn list_tasks(source: &str) -> Vec<TaskItem> {
    let Some(root) = parse(source) else {
        return Vec::new();
    };
    task_items(&root)
        .into_iter()
        .enumerate()
        .map(|(index, item)| {
            let own_text: Vec<String> = item
                .children
                .iter()
                .filter(|child| !matches!(child, Node::List(_)))
                .flat_map(leaf_block_texts)
                .collect();
            TaskItem {
                index,
                checked: item.checked == Some(true),
                text: own_text
                    .join(" ")
                    .split_whitespace()
                    .collect::<Vec<_>>()
                    .join(" "),
            }
        })
        .collect()
}

/// How many GFM task list items a note has, and how many of them are
/// checked.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct TaskProgress {
    pub done: usize,
    pub total: usize,
}

impl TaskProgress {
    /// Whether the note has tasks at all; notes without any show no
    /// progress.
    pub const fn has_tasks(self) -> bool {
        self.total > 0
    }

    /// Whether the note has tasks and every one of them is checked.
    pub const fn is_complete(self) -> bool {
        self.has_tasks() && self.done == self.total
    }
}

/// Counts the GFM task list items (`- [ ]`, `- [x]`, `- [X]`) of a note,
/// with the rules of [`toggle_task_checkbox`] and the renderer: items inside
/// code blocks, HTML or front matter are not tasks, while items nested in
/// blockquotes or other lists are.
pub fn task_progress(source: &str) -> TaskProgress {
    fn walk(node: &Node, progress: &mut TaskProgress) {
        if let Node::ListItem(item) = node
            && let Some(checked) = item.checked
        {
            progress.total += 1;
            progress.done += usize::from(checked);
        }
        for child in node.children().into_iter().flatten() {
            walk(child, progress);
        }
    }

    let mut progress = TaskProgress::default();
    if let Some(root) = parse(source) {
        walk(&root, &mut progress);
    }
    progress
}

/// Local image paths (`images/<file>`) referenced by a note, in document
/// order without duplicates.
///
/// Sources are Markdown images (`![alt](images/a.png "title")`, including
/// `<…>` destinations), HTML `<img src="images/…">` tags, and — so that
/// image clean-up stays conservative — link targets and reference
/// definitions pointing into `images/`. A leading `./` and any `?query` or
/// `#fragment` are dropped; percent-encoding is left untouched. Paths
/// inside code blocks are not references and are ignored.
pub fn extract_local_images(source: &str) -> Vec<String> {
    fn walk(node: &Node, out: &mut Vec<String>) {
        match node {
            Node::Image(image) => push_local_image(&image.url, out),
            Node::Link(link) => push_local_image(&link.url, out),
            Node::Definition(definition) => push_local_image(&definition.url, out),
            Node::Html(html) => {
                for src in html_img_sources(&html.value) {
                    push_local_image(src, out);
                }
            }
            _ => {}
        }
        for child in node.children().into_iter().flatten() {
            walk(child, out);
        }
    }

    let mut out = Vec::new();
    if let Some(root) = parse(source) {
        walk(&root, &mut out);
    }
    out
}

/// The source of the text node spanning `start..end`.
///
/// markdown-rs starts a node that opens with a backslash escape *after* the
/// backslash. An odd run of backslashes before `start` means one was left out.
pub(crate) fn text_source(source: &str, start: usize, end: usize) -> &str {
    let before = source.get(..start).unwrap_or_default();
    let backslashes = before.len() - before.trim_end_matches('\\').len();
    source.get(start - backslashes % 2..end).unwrap_or_default()
}

/// Collects the text of leaf blocks in document order, descending through
/// containers (lists, quotes, tables) so their items stay separate.
fn leaf_block_texts(root: &Node) -> Vec<String> {
    fn walk(node: &Node, out: &mut Vec<String>) {
        match node {
            Node::Root(_)
            | Node::Blockquote(_)
            | Node::List(_)
            | Node::ListItem(_)
            | Node::FootnoteDefinition(_)
            | Node::Table(_)
            | Node::TableRow(_) => {
                for child in node.children().into_iter().flatten() {
                    walk(child, out);
                }
            }
            // Metadata and non-textual blocks never contribute visible text.
            Node::Yaml(_)
            | Node::Toml(_)
            | Node::Definition(_)
            | Node::ThematicBreak(_)
            | Node::Html(_) => {}
            Node::Code(code) => push_non_blank(code.value.clone(), out),
            leaf => {
                let mut text = String::new();
                push_inline_text(leaf, &mut text);
                push_non_blank(text, out);
            }
        }
    }

    fn push_non_blank(text: String, out: &mut Vec<String>) {
        if !text.trim().is_empty() {
            out.push(text);
        }
    }

    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

/// Visible text of phrasing content. Unlike `Node::to_string`, inline HTML
/// tags are dropped (their inner text is kept as sibling text nodes) and
/// hard breaks become newlines instead of gluing words together.
fn push_inline_text(node: &Node, out: &mut String) {
    match node {
        Node::Text(text) => out.push_str(&links::without_brackets(&text.value)),
        Node::InlineCode(code) => out.push_str(&code.value),
        Node::InlineMath(math) => out.push_str(&math.value),
        Node::Break(_) => out.push('\n'),
        Node::Html(_)
        | Node::Image(_)
        | Node::ImageReference(_)
        | Node::FootnoteReference(_)
        | Node::Definition(_) => {}
        other => {
            for child in other.children().into_iter().flatten() {
                push_inline_text(child, out);
            }
        }
    }
}

pub(crate) fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}…", text[..cut].trim_end()),
        None => text.to_owned(),
    }
}

fn count_words(text: &str) -> usize {
    let mut count = 0;
    let mut run_has_alphanumeric = false;
    for c in text.chars() {
        let standalone = is_standalone_word_char(c);
        if standalone || c.is_whitespace() || is_word_separator(c) {
            count += usize::from(run_has_alphanumeric);
            run_has_alphanumeric = false;
            count += usize::from(standalone);
        } else if c.is_alphanumeric() {
            run_has_alphanumeric = true;
        }
    }
    count + usize::from(run_has_alphanumeric)
}

/// Characters that form a word on their own: Han ideographs (all extension
/// blocks), kana and bopomofo.
fn is_standalone_word_char(c: char) -> bool {
    // Voiced sound marks belong to the kana before them (NFD `が` is one
    // word), and the double hyphen and middle dot are punctuation.
    if matches!(c, '\u{3099}'..='\u{309C}' | '\u{30A0}' | '\u{30FB}') {
        return false;
    }
    matches!(c,
        '\u{3005}' | '\u{3007}'          // 々 iteration mark, 〇 ideographic zero
        | '\u{3040}'..='\u{30FF}'        // Hiragana, Katakana
        | '\u{3100}'..='\u{312F}'        // Bopomofo
        | '\u{31A0}'..='\u{31BF}'        // Bopomofo Extended
        | '\u{31F0}'..='\u{31FF}'        // Katakana Phonetic Extensions
        | '\u{3400}'..='\u{4DBF}'        // CJK Extension A
        | '\u{4E00}'..='\u{9FFF}'        // CJK Unified Ideographs
        | '\u{F900}'..='\u{FAFF}'        // CJK Compatibility Ideographs
        | '\u{20000}'..='\u{2FA1F}'      // Extensions B–F, Compatibility Supplement
        | '\u{30000}'..='\u{323AF}'      // Extensions G–H
    )
}

/// Punctuation that separates words even without surrounding spaces, as is
/// usual in CJK text (`你好，world`) and with dashes (`well—maybe`). Curly
/// apostrophes stay inside words (`don’t`).
fn is_word_separator(c: char) -> bool {
    match c {
        '\u{2018}' | '\u{2019}' => false,
        // ゠ and ・ sit inside the Katakana block.
        '\u{30A0}' | '\u{30FB}' => true,
        '\u{2000}'..='\u{206F}' | '\u{3000}'..='\u{303F}' => true,
        '\u{FF00}'..='\u{FFEF}' => !c.is_alphanumeric(),
        _ => false,
    }
}

/// GFM task list items in document order: the one numbering shared by
/// [`toggle_task_checkbox`] and [`list_tasks`]. Like the renderer, it
/// descends into blockquotes and nested lists but never into code, HTML or
/// front matter (the parser yields no list items there).
fn task_items(root: &Node) -> Vec<&ListItem> {
    fn walk<'a>(node: &'a Node, out: &mut Vec<&'a ListItem>) {
        if let Node::ListItem(item) = node
            && item.checked.is_some()
        {
            out.push(item);
        }
        for child in node.children().into_iter().flatten() {
            walk(child, out);
        }
    }

    let mut items = Vec::new();
    walk(root, &mut items);
    items
}

/// Finds the byte inside `[ ]` / `[x]` of the task item starting at `start`:
/// past any indentation, the list marker and the whitespace (or line breaks
/// and blockquote markers of continuation lines) that follow it.
fn find_task_check(bytes: &[u8], start: usize) -> Option<usize> {
    let skip = |mut i: usize, set: &[u8]| {
        while bytes.get(i).is_some_and(|b| set.contains(b)) {
            i += 1;
        }
        i
    };

    let mut i = skip(start, b" \t>");
    match bytes.get(i)? {
        b'-' | b'*' | b'+' => i += 1,
        b'0'..=b'9' => {
            i = skip(i, b"0123456789");
            if !matches!(bytes.get(i)?, b'.' | b')') {
                return None;
            }
            i += 1;
        }
        _ => return None,
    }
    i = skip(i, b" \t\r\n>");

    let is_check = bytes.get(i) == Some(&b'[')
        && matches!(bytes.get(i + 1), Some(b' ' | b'\t' | b'x' | b'X'))
        && bytes.get(i + 2) == Some(&b']');
    is_check.then_some(i + 1)
}

fn push_local_image(url: &str, out: &mut Vec<String>) {
    if let Some(path) = normalize_local_image(url)
        && !out.contains(&path)
    {
        out.push(path);
    }
}

/// `images/<file>` for URLs that point at a file directly inside the images
/// directory; `None` for remote URLs, other directories or traversal.
fn normalize_local_image(url: &str) -> Option<String> {
    let mut path = url.trim();
    while let Some(rest) = path.strip_prefix("./") {
        path = rest;
    }
    let path = path.split(['?', '#']).next().unwrap_or_default();
    let prefix = format!("{}/", crate::storage::IMAGES_DIR_NAME);
    let head = path.get(..prefix.len())?;
    if !head.eq_ignore_ascii_case(&prefix) {
        return None;
    }
    let file = &path[prefix.len()..];
    let valid = !file.is_empty() && file != "." && file != ".." && !file.contains(['/', '\\']);
    valid.then(|| format!("{prefix}{file}"))
}

/// `src` attribute values of `<img>` tags in an HTML fragment.
fn html_img_sources(html: &str) -> Vec<&str> {
    const TAG: &str = "<img";
    let bytes = html.as_bytes();
    let is_space = |b: u8| matches!(b, b' ' | b'\t' | b'\n' | b'\r' | b'\x0c');
    let skip_while = |mut i: usize, pred: &dyn Fn(u8) -> bool| {
        while i < bytes.len() && pred(bytes[i]) {
            i += 1;
        }
        i
    };

    let mut sources = Vec::new();
    let mut from = 0;
    while let Some(found) = find_ascii_case_insensitive(&html[from..], TAG) {
        let mut i = from + found + TAG.len();
        from = i;
        if i < bytes.len() && !(is_space(bytes[i]) || bytes[i] == b'/' || bytes[i] == b'>') {
            continue; // e.g. `<imgx>`
        }
        // Attributes until the closing `>`. Every stop byte is ASCII, so all
        // slice boundaries below fall on char boundaries.
        loop {
            i = skip_while(i, &|b| is_space(b) || b == b'/');
            if i >= bytes.len() || bytes[i] == b'>' {
                break;
            }
            let name_start = i;
            i = skip_while(i, &|b| !(is_space(b) || matches!(b, b'=' | b'>' | b'/')));
            let name = &html[name_start..i];
            i = skip_while(i, &is_space);
            if i >= bytes.len() || bytes[i] != b'=' {
                continue;
            }
            i = skip_while(i + 1, &is_space);
            let value = match bytes.get(i) {
                Some(&quote @ (b'"' | b'\'')) => {
                    let value_start = i + 1;
                    let value_end = html[value_start..]
                        .find(char::from(quote))
                        .map_or(bytes.len(), |end| value_start + end);
                    i = (value_end + 1).min(bytes.len());
                    &html[value_start..value_end]
                }
                _ => {
                    let value_start = i;
                    i = skip_while(i, &|b| !(is_space(b) || b == b'>'));
                    &html[value_start..i]
                }
            };
            if name.eq_ignore_ascii_case("src") {
                sources.push(value);
            }
        }
        from = i;
    }
    sources
}

/// Byte offset of the first ASCII-case-insensitive match of `needle`.
fn find_ascii_case_insensitive(haystack: &str, needle: &str) -> Option<usize> {
    let needle = needle.as_bytes();
    haystack
        .as_bytes()
        .windows(needle.len())
        .position(|window| window.eq_ignore_ascii_case(needle))
}

#[cfg(test)]
mod tests {
    use super::*;

    // ----- derive_title -----

    #[test]
    fn title_prefers_first_visible_block() {
        let src =
            "---\ntags: [a]\n---\n\n[ref]: https://example.com\n\n# **Groceries** list\n\nmilk";
        assert_eq!(derive_title(src).as_deref(), Some("Groceries list"));
    }

    #[test]
    fn title_from_task_list_item() {
        assert_eq!(
            derive_title("- [ ] call `mom`\n- [x] done").as_deref(),
            Some("call mom")
        );
    }

    #[test]
    fn title_is_none_for_blank_documents() {
        assert_eq!(derive_title(""), None);
        assert_eq!(derive_title("  \n\n---\n"), None);
        assert_eq!(derive_title("![only an image](images/a.png)"), None);
        assert_eq!(derive_title("<div>\n</div>"), None);
    }

    #[test]
    fn title_truncates_on_char_boundaries() {
        let long = "便".repeat(TITLE_MAX_CHARS + 5);
        let title = derive_title(&long).expect("title");
        assert_eq!(title.chars().count(), TITLE_MAX_CHARS + 1);
        assert!(title.ends_with('…'));

        let exact = "a".repeat(TITLE_MAX_CHARS);
        assert_eq!(derive_title(&exact), Some(exact));
    }

    #[test]
    fn title_uses_first_line_of_multiline_paragraphs() {
        assert_eq!(derive_title("first\nsecond").as_deref(), Some("first"));
        assert_eq!(
            derive_title("hard break  \nsecond").as_deref(),
            Some("hard break"),
            "hard breaks end the first line instead of gluing words"
        );
        assert_eq!(derive_title("back\\\nslash").as_deref(), Some("back"));
    }

    #[test]
    fn title_strips_inline_html_and_links() {
        assert_eq!(
            derive_title("Press <kbd>Ctrl</kbd> and [docs](https://x.y)").as_deref(),
            Some("Press Ctrl and docs")
        );
    }

    #[test]
    fn title_handles_crlf_and_setext_headings() {
        assert_eq!(
            derive_title("Setext\r\n======\r\nbody").as_deref(),
            Some("Setext")
        );
        assert_eq!(derive_title("\r\n\r\n# Win\r\n").as_deref(), Some("Win"));
    }

    #[test]
    fn title_falls_back_to_code_blocks() {
        assert_eq!(
            derive_title("```\n\nlet x = 1;\n```").as_deref(),
            Some("let x = 1;")
        );
    }

    // ----- excerpt -----

    #[test]
    fn excerpt_collapses_blocks() {
        let src = "# Title\n\nFirst   line\nsecond\n\n- a\n- b";
        assert_eq!(excerpt(src, 100), "Title First line second a b");
        assert_eq!(excerpt(src, 5), "Title…");
    }

    #[test]
    fn excerpt_edge_cases() {
        assert_eq!(excerpt("", 10), "");
        assert_eq!(excerpt("hello", 0), "");
        assert_eq!(excerpt("hello", 5), "hello");
        assert_eq!(
            excerpt("hello world", 6),
            "hello…",
            "trailing space trimmed"
        );
        assert_eq!(excerpt("| a | b |\n| - | - |\n| c | d |", 50), "a b c d");
        assert_eq!(excerpt("中文字", 2), "中文…");
    }

    // ----- word_count -----

    #[test]
    fn word_count_mixed_scripts() {
        assert_eq!(word_count(""), 0);
        assert_eq!(word_count("Hello, world! 你好世界"), 6);
        assert_eq!(word_count("中文abc"), 3);
        assert_eq!(word_count("你好，world。"), 3);
        assert_eq!(word_count("ひらがな カタカナ"), 8);
        assert_eq!(word_count("한국어 단어"), 2, "Hangul is space-delimited");
        assert_eq!(word_count("𠀀𠀁"), 2, "supplementary-plane ideographs");
    }

    #[test]
    fn word_count_skips_kana_punctuation_and_voiced_marks() {
        assert_eq!(word_count("・ ゠"), 0);
        assert_eq!(word_count("ア・イ゠ウ"), 3);
        assert_eq!(word_count("abc・def"), 2);
        assert_eq!(word_count("か\u{3099}"), 1, "NFD が");
        assert_eq!(word_count("は\u{309A}"), 1, "NFD ぱ");
        assert_eq!(word_count("\u{3099} \u{309A} \u{309B} \u{309C}"), 0);
    }

    #[test]
    fn word_count_ignores_punctuation_and_syntax() {
        assert_eq!(word_count("— … --- | -"), 0);
        assert_eq!(word_count("don’t stop e-mail 3.14 1,000"), 5);
        assert_eq!(word_count("well—maybe"), 2);
        assert_eq!(word_count("# Title\n\n- [ ] task one\n- [x] two"), 4);
        assert_eq!(word_count("[click here](https://example.com/a/b)"), 2);
        assert_eq!(word_count("![alt text](images/a.png)"), 0);
        assert_eq!(word_count("---\ntitle: front matter\n---\nbody"), 1);
        assert_eq!(word_count("| a | b |\n|---|---|\n| c | d |"), 4);
    }

    #[test]
    fn word_count_includes_code_but_not_fences() {
        assert_eq!(word_count("```rust\nlet x = 1;\n```"), 3);
        assert_eq!(word_count("~~~\n~~~"), 0);
        assert_eq!(word_count("`inline code`"), 2);
    }

    // ----- toggle_task_checkbox -----

    #[test]
    fn toggles_tasks_in_order() {
        let src = "- [ ] a\n- [x] b\n* [X] c\n+ [ ] d\n1. [ ] e\n2) [x] f\n";
        assert_eq!(
            toggle_task_checkbox(src, 0).as_deref(),
            Some("- [x] a\n- [x] b\n* [X] c\n+ [ ] d\n1. [ ] e\n2) [x] f\n")
        );
        assert_eq!(
            toggle_task_checkbox(src, 1).as_deref(),
            Some("- [ ] a\n- [ ] b\n* [X] c\n+ [ ] d\n1. [ ] e\n2) [x] f\n")
        );
        assert_eq!(
            toggle_task_checkbox(src, 2).as_deref(),
            Some("- [ ] a\n- [x] b\n* [ ] c\n+ [ ] d\n1. [ ] e\n2) [x] f\n")
        );
        assert_eq!(
            toggle_task_checkbox(src, 4).as_deref(),
            Some("- [ ] a\n- [x] b\n* [X] c\n+ [ ] d\n1. [x] e\n2) [x] f\n")
        );
        assert_eq!(
            toggle_task_checkbox(src, 5).as_deref(),
            Some("- [ ] a\n- [x] b\n* [X] c\n+ [ ] d\n1. [ ] e\n2) [ ] f\n")
        );
        assert_eq!(toggle_task_checkbox(src, 6), None);
    }

    #[test]
    fn toggle_round_trips() {
        let src = "- [ ] once\n";
        let on = toggle_task_checkbox(src, 0).expect("on");
        assert_eq!(toggle_task_checkbox(&on, 0).as_deref(), Some(src));
    }

    #[test]
    fn toggle_skips_code_blocks_html_and_front_matter() {
        let src = "---\nitems:\n- [ ] yaml\n---\n\n```\n- [ ] fenced\n```\n\n~~~md\n- [ ] tilde\n~~~\n\n    - [ ] indented code\n\n<div>\n- [ ] html\n</div>\n\n- [ ] real\n";
        let toggled = toggle_task_checkbox(src, 0).expect("one real task");
        assert!(toggled.ends_with("- [x] real\n"));
        assert_eq!(toggled.matches("[x]").count(), 1);
        assert_eq!(toggle_task_checkbox(src, 1), None);
    }

    #[test]
    fn toggle_handles_nesting_and_blockquotes() {
        let src =
            "- [ ] parent\n  - [ ] child\n    1. [x] grandchild\n> - [ ] quoted\n> > * [ ] deep\n";
        assert_eq!(
            toggle_task_checkbox(src, 1).as_deref(),
            Some(
                "- [ ] parent\n  - [x] child\n    1. [x] grandchild\n> - [ ] quoted\n> > * [ ] deep\n"
            )
        );
        assert_eq!(
            toggle_task_checkbox(src, 2).as_deref(),
            Some(
                "- [ ] parent\n  - [ ] child\n    1. [ ] grandchild\n> - [ ] quoted\n> > * [ ] deep\n"
            )
        );
        assert_eq!(
            toggle_task_checkbox(src, 3).as_deref(),
            Some(
                "- [ ] parent\n  - [ ] child\n    1. [x] grandchild\n> - [x] quoted\n> > * [ ] deep\n"
            )
        );
        assert_eq!(
            toggle_task_checkbox(src, 4).as_deref(),
            Some(
                "- [ ] parent\n  - [ ] child\n    1. [x] grandchild\n> - [ ] quoted\n> > * [x] deep\n"
            )
        );
    }

    #[test]
    fn toggle_preserves_crlf_and_unicode() {
        let src = "標題\r\n\r\n- [ ] 買牛奶 🥛\r\n- [x] done\r\n";
        assert_eq!(
            toggle_task_checkbox(src, 0).as_deref(),
            Some("標題\r\n\r\n- [x] 買牛奶 🥛\r\n- [x] done\r\n")
        );
        assert_eq!(
            toggle_task_checkbox(src, 1).as_deref(),
            Some("標題\r\n\r\n- [ ] 買牛奶 🥛\r\n- [ ] done\r\n")
        );
    }

    #[test]
    fn toggle_ignores_non_tasks() {
        assert_eq!(toggle_task_checkbox("", 0), None);
        assert_eq!(toggle_task_checkbox("- plain item\n- [link](x)", 0), None);
        assert_eq!(toggle_task_checkbox("[ ] not in a list", 0), None);
        assert_eq!(toggle_task_checkbox("-[ ] no space", 0), None);
        assert_eq!(toggle_task_checkbox("`- [ ] inline code`", 0), None);
    }

    // ----- list_tasks -----

    fn task(index: usize, checked: bool, text: &str) -> TaskItem {
        TaskItem {
            index,
            checked,
            text: text.to_owned(),
        }
    }

    #[test]
    fn lists_tasks_in_document_order_with_their_own_text() {
        let src = "# Plan\n\n- [ ] call `mom`\n- [x] **buy** milk\n  - [X] nested child\n  - plain\n> - [ ] quoted [link](https://x.y)\n\n1. [ ] numbered\n   second line\n";
        assert_eq!(
            list_tasks(src),
            vec![
                task(0, false, "call mom"),
                task(1, true, "buy milk"),
                task(2, true, "nested child"),
                task(3, false, "quoted link"),
                task(4, false, "numbered second line"),
            ]
        );
    }

    #[test]
    fn listed_indices_are_the_ones_toggle_uses() {
        let src = "---\nitems:\n- [ ] yaml\n---\n\n```\n- [ ] fenced\n```\n\n<div>\n- [ ] html\n</div>\n\n- [ ] parent\n  - [ ] child\n> > * [x] deep\r\n- [ ] 買牛奶 🥛\n";
        let tasks = list_tasks(src);
        assert_eq!(
            tasks
                .iter()
                .map(|task| task.text.as_str())
                .collect::<Vec<_>>(),
            ["parent", "child", "deep", "買牛奶 🥛"],
            "code, HTML and front matter hold no tasks"
        );
        for task in &tasks {
            let toggled = toggle_task_checkbox(src, task.index).expect("toggle");
            let after = list_tasks(&toggled);
            assert_eq!(after.len(), tasks.len());
            for other in &after {
                let expected = tasks[other.index].checked != (other.index == task.index);
                assert_eq!(other.checked, expected, "toggling {} only", task.index);
            }
        }
        assert_eq!(toggle_task_checkbox(src, tasks.len()), None);
    }

    #[test]
    fn no_tasks_in_plain_documents() {
        assert!(list_tasks("").is_empty());
        assert!(list_tasks("- plain\n- [link](x)\n\n[ ] not in a list").is_empty());
    }

    // ----- task_progress -----

    fn progress(done: usize, total: usize) -> TaskProgress {
        TaskProgress { done, total }
    }

    #[test]
    fn task_progress_counts_checked_items_in_every_case() {
        let src = "- [ ] a\n- [x] b\n* [X] c\n+ [ ] d\n1. [x] e\n2) [ ] f\n";
        assert_eq!(task_progress(src), progress(3, 6));
        assert_eq!(
            task_progress("標題\r\n\r\n- [x] 買牛奶 🥛\r\n- [ ] done\r\n"),
            progress(1, 2),
            "CRLF and Unicode"
        );
    }

    #[test]
    fn task_progress_counts_nested_and_quoted_tasks() {
        let src = concat!(
            "- [x] parent\n",
            "  - [ ] child\n",
            "    1. [X] grandchild\n",
            "  - plain child\n",
            "> - [ ] quoted\n",
            "> > * [x] deep\n",
        );
        assert_eq!(task_progress(src), progress(3, 5));
    }

    #[test]
    fn task_progress_skips_code_html_and_front_matter() {
        let src = concat!(
            "---\nitems:\n- [x] yaml\n---\n\n",
            "```\n- [ ] fenced\n- [x] fenced\n```\n\n",
            "~~~md\n- [ ] tilde\n~~~\n\n",
            "    - [ ] indented code\n\n",
            "<div>\n- [x] html\n</div>\n\n",
            "`- [ ] inline code`\n\n",
            "- [x] real one\n",
            "- [ ] real two\n",
        );
        assert_eq!(task_progress(src), progress(1, 2));
        let toml = "+++\ntodo = \"- [ ] toml\"\n+++\n\n- [x] real\n";
        assert_eq!(task_progress(toml), progress(1, 1));
    }

    #[test]
    fn task_progress_is_empty_without_tasks() {
        for src in [
            "",
            "   \n\n",
            "# Title\n\nJust text.",
            "- plain item\n- [link](x)\n",
            "[ ] not in a list",
            "-[ ] no space",
            "```\n- [x] only in code\n```",
        ] {
            let found = task_progress(src);
            assert_eq!(found, TaskProgress::default(), "{src:?}");
            assert!(!found.has_tasks());
            assert!(!found.is_complete(), "no tasks is not \"all done\"");
        }
    }

    #[test]
    fn task_progress_reports_completion() {
        assert!(task_progress("- [x] a\n- [X] b\n").is_complete());
        assert!(!task_progress("- [x] a\n- [ ] b\n").is_complete());
        assert!(task_progress("- [ ] a\n").has_tasks());
    }

    #[test]
    fn task_progress_agrees_with_toggle_indices() {
        // Every counted task can be toggled, and toggling moves `done` by one.
        let src = "---\na: 1\n---\n\n```\n- [ ] code\n```\n\n- [ ] a\n  - [x] b\n> - [ ] c\n";
        let before = task_progress(src);
        assert_eq!(before, progress(1, 3));
        assert!(toggle_task_checkbox(src, before.total).is_none());
        for index in 0..before.total {
            let toggled = toggle_task_checkbox(src, index).expect("countable task");
            let after = task_progress(&toggled);
            assert_eq!(after.total, before.total);
            assert_eq!(after.done.abs_diff(before.done), 1, "task {index}");
        }
    }

    // ----- extract_local_images -----

    #[test]
    fn extracts_markdown_image_variants() {
        let src = concat!(
            "![a](images/one.png)\n",
            "![b](<images/two words.png> \"Title\")\n",
            "![c](./images/three.jpg 'single')\n",
            "![d](images/four.webp?v=2#frag)\n",
            "![e][ref]\n\n",
            "[ref]: images/five.gif\n",
        );
        assert_eq!(
            extract_local_images(src),
            vec![
                "images/one.png",
                "images/two words.png",
                "images/three.jpg",
                "images/four.webp",
                "images/five.gif",
            ]
        );
    }

    #[test]
    fn extracts_html_img_sources() {
        let src = concat!(
            "<img src=\"images/a.png\" alt=\"x\">\n\n",
            "<p><IMG alt='y' SRC='images/b.svg' /></p>\n\n",
            "Inline <img width=10 src='images/c.gif'> tag\n\n",
            "<imgx src=\"images/not-an-img.png\">\n\n",
            "<img data-src=\"images/lazy.png\" src = \"images/d.jpeg\">\n",
        );
        assert_eq!(
            extract_local_images(src),
            vec![
                "images/a.png",
                "images/b.svg",
                "images/c.gif",
                "images/d.jpeg"
            ]
        );
    }

    #[test]
    fn unparsed_html_is_not_a_reference() {
        // markdown-rs (and therefore the renderer) does not accept an
        // unquoted attribute value containing `/` as inline HTML: the tag is
        // literal text, so it shows no image and references nothing.
        assert!(extract_local_images("Inline <img src=images/c.gif> tag").is_empty());
    }

    #[test]
    fn ignores_remote_nested_and_code_images() {
        let src = concat!(
            "![r](https://example.com/images/x.png)\n",
            "![n](images/sub/x.png)\n",
            "![t](images/../secret.png)\n",
            "![e](images/)\n",
            "![o](other/x.png)\n",
            "`![i](images/inline-code.png)`\n\n",
            "```\n![f](images/fenced.png)\n```\n",
        );
        assert!(extract_local_images(src).is_empty());
    }

    #[test]
    fn deduplicates_and_keeps_links() {
        let src = "![a](images/x.png) ![b](images/x.png) [download](images/y.png)";
        assert_eq!(
            extract_local_images(src),
            vec!["images/x.png", "images/y.png"]
        );
    }

    #[test]
    fn html_scanner_survives_malformed_tags() {
        assert!(html_img_sources("<img").is_empty());
        assert!(html_img_sources("<img src").is_empty());
        assert_eq!(
            html_img_sources("<img src=\"unterminated"),
            vec!["unterminated"]
        );
        assert_eq!(html_img_sources("<img src=>"), vec![""]);
        assert_eq!(
            html_img_sources("<img src=images/u.png>"),
            vec!["images/u.png"]
        );
        assert_eq!(
            html_img_sources("<img/src='a'><img\nsrc=\"b\">"),
            vec!["a", "b"]
        );
        assert_eq!(html_img_sources("<img 中文 src='ok'>"), vec!["ok"]);
    }
}
