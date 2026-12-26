//! Links that are written in the text of a note: `[[Title]]`, `[[Title|other text]]`,
//! and ordinary Markdown links to `floret://note/<id>`.
//!
//! What stands in code, in HTML or inside of another link is no link, and neither is
//! `\[[Title]]`.

use std::borrow::Cow;
use std::ops::Range;

use markdown::mdast::Node;

use crate::markdown::{parse, text_source};
use crate::model::NoteId;
use crate::url::{percent_decode, percent_encode};

const NOTE_URL: &str = "floret://note/";
const TITLE_URL: &str = "floret://title/";

/// The note that a link in a text means.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum LinkTarget {
    /// The one with this id, which may be cut off as long as it fits no other note.
    Id(String),
    /// The one with this title.
    Title(String),
}

impl LinkTarget {
    /// What a URL means, if it leads to a note at all.
    pub fn from_url(url: &str) -> Option<Self> {
        let after = |prefix: &str| {
            let head = url.get(..prefix.len())?;
            head.eq_ignore_ascii_case(prefix)
                .then(|| percent_decode(&url[prefix.len()..]))?
        };
        if let Some(id) = after(NOTE_URL) {
            return Some(Self::Id(id));
        }
        after(TITLE_URL).map(Self::Title)
    }

    pub fn to_url(&self) -> String {
        match self {
            Self::Id(id) => format!("{NOTE_URL}{}", percent_encode(id, "")),
            Self::Title(title) => format!("{TITLE_URL}{}", percent_encode(title, "")),
        }
    }
}

/// A Markdown link to the note `id`, to be pasted into another one.
pub fn markdown_link(id: NoteId, title: &str) -> String {
    let url = LinkTarget::Id(id.to_string()).to_url();
    format!("[{}]({url})", escaped(title))
}

/// `[[…]]` as it stands in a text.
#[derive(Debug, Clone, PartialEq, Eq)]
struct WikiLink {
    range: Range<usize>,
    title: String,
    /// What to show instead of the title.
    text: Option<String>,
}

/// Every note that `body` links to, in the order of the text, without duplicates.
pub(super) fn targets(body: &str) -> Vec<LinkTarget> {
    fn walk(node: &Node, body: &str, found: &mut Vec<LinkTarget>) {
        let mut push = |target| {
            if !found.contains(&target) {
                found.push(target);
            }
        };
        match node {
            Node::Link(link) => {
                if let Some(target) = LinkTarget::from_url(&link.url) {
                    push(target);
                }
            }
            Node::Definition(definition) => {
                if let Some(target) = LinkTarget::from_url(&definition.url) {
                    push(target);
                }
            }
            _ => {
                for link in wiki_links_in(node, body) {
                    push(LinkTarget::Title(link.title));
                }
                for child in children(node) {
                    walk(child, body, found);
                }
            }
        }
    }

    let mut found = Vec::new();
    // Hardly any note links to another one this way, and reading Markdown takes time.
    let may_have_links =
        has_wiki_link(body) || body.contains("://note/") || body.contains("://title/");
    if may_have_links && let Some(root) = parse(body) {
        walk(&root, body, &mut found);
    }
    found
}

/// `body` with ordinary Markdown links in place of `[[…]]`, for something that only
/// knows those. Where `is_link` says that no note is meant, the brackets stay, as they
/// do in `[[1, 2], [3, 4]]`.
///
/// [`LinkTarget::from_url`] reads the URLs in them.
pub fn with_plain_links(body: &str, is_link: impl Fn(&LinkTarget) -> bool) -> Cow<'_, str> {
    fn walk(node: &Node, body: &str, found: &mut Vec<WikiLink>) {
        if matches!(node, Node::Link(_) | Node::Definition(_)) {
            return;
        }
        found.extend(wiki_links_in(node, body));
        for child in children(node) {
            walk(child, body, found);
        }
    }

    if !has_wiki_link(body) {
        return body.into();
    }
    let Some(root) = parse(body) else {
        return body.into();
    };
    let mut links = Vec::new();
    walk(&root, body, &mut links);

    let mut out = String::with_capacity(body.len() + links.len() * 32);
    let mut copied = 0;
    for link in links {
        let text = link.text.unwrap_or_else(|| link.title.clone());
        let target = LinkTarget::Title(link.title);
        if is_link(&target) {
            out.push_str(&body[copied..link.range.start]);
            out.push_str(&format!("[{}]({})", escaped(&text), target.to_url()));
            copied = link.range.end;
        }
    }
    if copied == 0 {
        return body.into();
    }
    out.push_str(&body[copied..]);
    out.into()
}

/// `text`, which a Markdown parser has read already, without the brackets of wiki
/// links, the way they are shown.
pub(crate) fn without_brackets(text: &str) -> Cow<'_, str> {
    if !has_wiki_link(text) {
        return text.into();
    }
    let mut out = String::with_capacity(text.len());
    let mut copied = 0;
    for link in scan(text) {
        out.push_str(&text[copied..link.range.start]);
        out.push_str(link.text.as_ref().unwrap_or(&link.title));
        copied = link.range.end;
    }
    out.push_str(&text[copied..]);
    out.into()
}

/// Whether it is worth looking for wiki links.
fn has_wiki_link(text: &str) -> bool {
    text.contains("[[")
}

/// The nodes in which links can stand. Links do not stand in each other.
fn children(node: &Node) -> &[Node] {
    match node {
        Node::LinkReference(_) => &[],
        other => other.children().map_or(&[], Vec::as_slice),
    }
}

/// Those in the text of `node` itself, not of its children.
fn wiki_links_in(node: &Node, body: &str) -> Vec<WikiLink> {
    let Node::Text(text) = node else {
        return Vec::new();
    };
    let Some(position) = &text.position else {
        return Vec::new();
    };
    // Not `text.value`: it no longer tells which brackets were escaped, nor where in
    // the body they stand.
    let source = text_source(body, position.start.offset, position.end.offset);
    let start = position.end.offset - source.len();
    let mut links = scan(source);
    for link in &mut links {
        link.range = link.range.start + start..link.range.end + start;
    }
    links
}

/// Finds `[[…]]` in the source of a run of text.
fn scan(source: &str) -> Vec<WikiLink> {
    let mut links = Vec::new();
    let mut at = 0;
    while at < source.len() {
        let rest = &source[at..];
        if rest.starts_with("[[") {
            if let Some((len, title, text)) = scan_brackets(rest) {
                links.push(WikiLink {
                    range: at..at + len,
                    title,
                    text,
                });
                at += len;
                continue;
            }
        }
        at += match rest.as_bytes()[0] {
            b'\\' => 1 + rest[1..].chars().next().map_or(0, char::len_utf8),
            _ => rest.chars().next().map_or(1, char::len_utf8),
        };
    }
    links
}

/// Reads the link that `source` starts with: its length, its title and its text.
fn scan_brackets(source: &str) -> Option<(usize, String, Option<String>)> {
    let mut parts = [String::new(), String::new()];
    let mut part = 0;
    let mut chars = source.char_indices().skip(2).peekable();
    while let Some((at, c)) = chars.next() {
        match c {
            ']' if source[at..].starts_with("]]") => {
                let [title, text] = parts.map(|part| part.trim().to_owned());
                let text = (!text.is_empty()).then_some(text);
                return (!title.is_empty()).then_some((at + 2, title, text));
            }
            // Lists of lists look like this, and a link does not go over lines.
            '[' | ']' | '\n' | '\r' => return None,
            '|' if part == 0 => part = 1,
            '\\' => match chars.next_if(|(_, next)| next.is_ascii_punctuation()) {
                // In a table, the bar has to be written like this.
                Some((_, '|')) if part == 0 => part = 1,
                Some((_, escaped)) => parts[part].push(escaped),
                None => parts[part].push(c),
            },
            _ => parts[part].push(c),
        }
    }
    None
}

/// `text` as Markdown that shows exactly that.
fn escaped(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for c in text.chars() {
        if c.is_ascii_punctuation() {
            out.push('\\');
        }
        out.push(if c.is_control() { ' ' } else { c });
    }
    out
}

#[cfg(test)]
mod tests {
    use super::*;

    fn titles(body: &str) -> Vec<String> {
        targets(body)
            .into_iter()
            .map(|target| match target {
                LinkTarget::Title(title) => title,
                LinkTarget::Id(id) => panic!("{id} is no title"),
            })
            .collect()
    }

    fn shown(body: &str) -> String {
        with_plain_links(body, |_| true).into_owned()
    }

    /// What a reader sees of `body`, and where its links lead.
    fn read(body: &str) -> (String, Vec<String>) {
        fn walk(node: &Node, text: &mut String, urls: &mut Vec<String>) {
            match node {
                Node::Text(node) => text.push_str(&node.value),
                Node::Link(link) => urls.push(link.url.clone()),
                _ => {}
            }
            for child in node.children().into_iter().flatten() {
                walk(child, text, urls);
            }
        }
        let (mut text, mut urls) = (String::new(), Vec::new());
        walk(&parse(body).expect("Markdown"), &mut text, &mut urls);
        (text, urls)
    }

    #[test]
    fn links_by_title_are_found_wherever_text_can_stand() {
        let body = "# On [[Plan B]]\n\n\
                    - [ ] ask **about [[Budget 2027|the money]]**\n\
                    > quoted [[計畫]]，然後 [[Plan B]] again\n\n\
                    | a | b |\n|---|---|\n| [[In a table\\|x]] | [[ spaced ]] |\n";
        assert_eq!(
            titles(body),
            ["Plan B", "Budget 2027", "計畫", "In a table", "spaced"]
        );
    }

    #[test]
    fn what_only_looks_like_a_link_is_none() {
        for body in [
            "`[[code]]`",
            "```\n[[code]]\n```",
            "    [[indented code]]",
            "<b title=\"[[html]]\">",
            "[a [[link]] in a link](https://example.com)",
            "\\[[escaped]]",
            "[\\[escaped]]",
            "[[1, 2], [3, 4]]",
            "[[over\nlines]]",
            "[[ ]] and [[|text]]",
            "[[never closed]",
            "[single]",
        ] {
            assert_eq!(targets(body), [], "{body}");
            assert_eq!(shown(body), body);
        }
    }

    #[test]
    fn links_by_id_are_ordinary_links() {
        let body = "[one](floret://note/0193a4b2) and [two][2], \
                    [web](https://example.com/floret://note/9999)\n\n\
                    [2]: FLORET://note/0193-a4b3 \"title\"\n\n`[x](floret://note/9999)`";
        let ids = |body| targets(body).into_iter().map(|target| target.to_url());
        assert_eq!(
            ids(body).collect::<Vec<_>>(),
            ["floret://note/0193a4b2", "floret://note/0193-a4b3"]
        );
    }

    #[test]
    fn a_target_survives_being_a_url() {
        for title in ["Plan B", "100% (sure) [really]? #1", "計畫 / 一", "a\\b"] {
            let target = LinkTarget::Title(title.to_owned());
            assert_eq!(LinkTarget::from_url(&target.to_url()), Some(target));
        }
        let id = NoteId::new();
        let url = LinkTarget::Id(id.to_string()).to_url();
        assert_eq!(url, format!("floret://note/{id}"));
        for other in [
            "https://example.com",
            "floret:",
            "floret://notes/1",
            "計畫計畫計畫",
        ] {
            assert_eq!(LinkTarget::from_url(other), None, "{other}");
        }
    }

    #[test]
    fn a_copied_link_leads_to_the_note() {
        let id = NoteId::new();
        let title = "1. a *b* [c](d) `e` <f> \\ & 計畫";
        let link = markdown_link(id, title);
        let (text, urls) = read(&link);
        assert_eq!((text.as_str(), urls.len()), (title, 1));
        assert_eq!(targets(&link), [LinkTarget::Id(id.to_string())]);
    }

    #[test]
    fn brackets_become_links_that_ordinary_markdown_has() {
        let body = "> - see [[Plan B]] and [[100% (sure)|a_b_c]],\r\n> - [x] `[[no]]`";
        let (text, urls) = read(&shown(body));
        assert_eq!(text, "see Plan B and a_b_c,");
        assert_eq!(
            urls,
            [
                "floret://title/Plan%20B",
                "floret://title/100%25%20%28sure%29"
            ]
        );
        // Emphasis cannot stand in a title.
        let body = "[[very *sure*]]";
        assert_eq!(shown(body), body);

        let (text, urls) = read(&shown("| a |\n|---|\n| [[x\\|1. y]] |"));
        assert_eq!(
            (text.as_str(), urls),
            ("a1. y", vec!["floret://title/x".into()])
        );
    }

    #[test]
    fn brackets_that_mean_no_note_stay() {
        let body = "a[[0]] is [[Plan]], and [[Plan|so]] is [[this]].";
        let shown = with_plain_links(body, |target| {
            *target == LinkTarget::Title("Plan".to_owned())
        });
        assert_eq!(
            shown,
            "a[[0]] is [Plan](floret://title/Plan), and \
             [so](floret://title/Plan) is [[this]]."
        );
        assert!(matches!(
            with_plain_links(body, |_| false),
            Cow::Borrowed(same) if same == body
        ));
    }

    #[test]
    fn text_is_shown_without_the_brackets() {
        assert_eq!(without_brackets("see [[a|b]], [[c]]!"), "see b, c!");
        assert_eq!(without_brackets("[[1, 2], [3, 4]]"), "[[1, 2], [3, 4]]");
    }
}
