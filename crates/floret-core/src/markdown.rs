//! Markdown helpers built on the `markdown` (markdown-rs) mdast parser.
//!
//! The same parser backs `gpui-component`'s `TextView::markdown`, so titles
//! and excerpts derived here agree with what the note renderer shows.

use markdown::ParseOptions;
use markdown::mdast::Node;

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
pub fn excerpt(source: &str, max_chars: usize) -> String {
    let Some(root) = parse(source) else {
        return String::new();
    };
    let joined = leaf_block_texts(&root).join(" ");
    let collapsed = joined.split_whitespace().collect::<Vec<_>>().join(" ");
    truncate_chars(&collapsed, max_chars)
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
            leaf => {
                let text = leaf.to_string();
                if !text.trim().is_empty() {
                    out.push(text);
                }
            }
        }
    }

    let mut out = Vec::new();
    walk(root, &mut out);
    out
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    match text.char_indices().nth(max_chars) {
        Some((cut, _)) => format!("{}…", text[..cut].trim_end()),
        None => text.to_owned(),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        assert_eq!(derive_title("  \n\n---\n"), None);
    }

    #[test]
    fn title_truncates_on_char_boundaries() {
        let long = "便".repeat(TITLE_MAX_CHARS + 5);
        let title = derive_title(&long).expect("title");
        assert_eq!(title.chars().count(), TITLE_MAX_CHARS + 1);
        assert!(title.ends_with('…'));
    }

    #[test]
    fn excerpt_collapses_blocks() {
        let src = "# Title\n\nFirst   line\nsecond\n\n- a\n- b";
        assert_eq!(excerpt(src, 100), "Title First line second a b");
        assert_eq!(excerpt(src, 5), "Title…");
    }
}
