//! Markdown rendering for note previews.
//!
//! Four things the stock `TextView` does not do on its own:
//!
//! - **GitHub alerts** (`> [!NOTE]` …) render as tinted callouts with an
//!   icon and a localized title ([`floret_markdown_extensions`]).
//! - **Front matter** is hidden. `TextView` shows it as a code block, and a
//!   plugin claiming the node would still leave a paragraph gap in its place,
//!   so [`PreparedMarkdown`] blanks it out without moving any other byte.
//! - **Local images.** Notes reference pasted images as `images/<file>`,
//!   relative to the data folder. The preview rewrites those references to
//!   absolute `file:` URLs ([`prepare_markdown_for_preview`]) and installs an
//!   image resolver that loads them from disk, because `TextView` otherwise
//!   treats every image URL as a web address. Only image files directly in
//!   the note's images folder load; every other `file:` URL a note may
//!   contain (`file:///etc/passwd`, `file://host/share/x.png`, which would
//!   make Windows authenticate to that host) is refused without touching
//!   the file system.
//! - **Task checkboxes.** `TextView` reports clicks with byte ranges in the
//!   text it shows; [`PreparedMarkdown`] maps them back to the task index
//!   that `floret_core::markdown::toggle_task_checkbox` expects.

use std::collections::HashMap;
use std::fmt::Write as _;
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex, OnceLock};

use floret_core::storage::{IMAGES_DIR_NAME, MAX_IMAGE_BYTES, is_safe_image_file_name};
use gpui_kit::component::text::{MarkdownExtensions, TaskToggleEvent, TextView, TextViewStyle};
use gpui_kit::component::{ActiveTheme as _, Icon, Sizable as _, StyledExt as _, h_flex, v_flex};
use gpui_kit::{
    App, Div, ElementId, Hsla, Image, ImageCacheError, ImageFormat, ImageSource,
    ParentElement as _, SharedString, SharedUri, StyleRefinement, Styled as _, Window, rems,
};
use markdown::ParseOptions;
use markdown::mdast::Node;

use crate::assets::Lucide;
use crate::text::{AppText, tr_app};
use crate::theme::quote_line;

/// Called with the index of the clicked task checkbox, in document order.
pub type TaskToggleHandler = Arc<dyn Fn(usize, &mut Window, &mut App) + Send + Sync>;

/// Larger files in the images folder are not shown: the store never writes
/// them, so one is not a pasted image.
const MAX_PREVIEW_IMAGE_BYTES: u64 = MAX_IMAGE_BYTES;

/// GitHub alert kinds, rendered as block surfaces.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AlertKind {
    Note,
    Tip,
    Important,
    Warning,
    Caution,
}

impl AlertKind {
    const ALL: [Self; 5] = [
        Self::Note,
        Self::Tip,
        Self::Important,
        Self::Warning,
        Self::Caution,
    ];

    /// The marker name (`[!NOTE]` matches case-insensitively).
    const fn name(self) -> &'static str {
        match self {
            Self::Note => "note",
            Self::Tip => "tip",
            Self::Important => "important",
            Self::Warning => "warning",
            Self::Caution => "caution",
        }
    }

    const fn title(self) -> AppText {
        match self {
            Self::Note => AppText::AlertNote,
            Self::Tip => AppText::AlertTip,
            Self::Important => AppText::AlertImportant,
            Self::Warning => AppText::AlertWarning,
            Self::Caution => AppText::AlertCaution,
        }
    }

    const fn icon(self) -> Lucide {
        match self {
            Self::Note => Lucide::Info,
            Self::Tip => Lucide::Lightbulb,
            Self::Important => Lucide::MessageSquareWarning,
            Self::Warning => Lucide::TriangleAlert,
            Self::Caution => Lucide::OctagonAlert,
        }
    }

    /// Read at render time so theme switches need no re-parse.
    fn accent(self, cx: &App) -> Hsla {
        let colors = &cx.theme().colors;
        match self {
            Self::Note => colors.info,
            Self::Tip => colors.success,
            Self::Important => colors.magenta,
            Self::Warning => colors.warning,
            Self::Caution => colors.danger,
        }
    }
}

/// Markdown extensions for note previews: optional raw HTML, front matter
/// syntax (core parses it too, so titles and task indices agree) and GitHub
/// alert callouts.
pub fn floret_markdown_extensions(raw_html: bool) -> MarkdownExtensions {
    // The revision tells the view when a cached parse is stale; the HTML
    // switch changes how the source parses.
    let revision = if raw_html { 2 } else { 1 };
    let mut extensions = MarkdownExtensions::default()
        .raw_html(raw_html)
        .frontmatter()
        .parser_revision(revision);
    for kind in AlertKind::ALL {
        extensions = extensions.block_surface(kind.name(), move |_, cx: &mut App| {
            alert_container(kind, cx)
        });
    }
    extensions
}

fn alert_container(kind: AlertKind, cx: &App) -> Div {
    let accent = kind.accent(cx);
    v_flex()
        .w_full()
        .gap_1()
        .py_2()
        .px_3()
        .border_l_4()
        .border_color(accent)
        .bg(accent.opacity(0.08))
        .rounded_r(cx.theme().radius)
        .child(
            h_flex()
                .gap_1p5()
                .items_center()
                .text_color(accent)
                .font_semibold()
                .child(Icon::new(kind.icon()).small())
                .child(tr_app(cx, kind.title())),
        )
}

/// A note body ready for `TextView`, with what is needed to map task clicks
/// back and to load local images. Build it when the body changes, not on
/// every frame.
#[derive(Clone)]
pub struct PreparedMarkdown {
    source: Arc<str>,
    data_dir: Arc<Path>,
    /// What `TextView` shows with raw HTML off and on, built on first use.
    rendered: Arc<[OnceLock<Rendered>; 2]>,
    local_images: LocalImages,
    decoded_images: DecodedImages,
}

/// The text handed to `TextView` and where its task items are in it.
#[derive(Clone)]
struct Rendered {
    text: SharedString,
    /// Byte offsets of each task item's `[` in `text`, in document order.
    task_markers: Arc<[usize]>,
    /// Byte offsets where each task item starts in `text`.
    task_items: Arc<[usize]>,
}

impl Rendered {
    fn new(markdown: &str, data_dir: &Path, raw_html: bool) -> Self {
        let text = blank_front_matter(prepare_markdown_for_preview(markdown, data_dir, raw_html));
        let (task_items, task_markers) = task_offsets(&text);
        Self {
            text: text.into(),
            task_markers: task_markers.into(),
            task_items: task_items.into(),
        }
    }

    /// The task index a checkbox click refers to.
    fn task_index(&self, event: &TaskToggleEvent) -> Option<usize> {
        self.task_index_at(event.marker_range().start, event.item_range().start)
    }

    fn task_index_at(&self, marker_start: usize, item_start: usize) -> Option<usize> {
        self.task_markers
            .iter()
            .position(|offset| *offset == marker_start)
            .or_else(|| {
                self.task_items
                    .iter()
                    .position(|offset| *offset == item_start)
            })
    }
}

impl PreparedMarkdown {
    pub fn new(markdown: &str, data_dir: &Path) -> Self {
        Self {
            source: markdown.into(),
            data_dir: data_dir.into(),
            rendered: Arc::default(),
            local_images: LocalImages::new(data_dir.join(IMAGES_DIR_NAME)),
            decoded_images: DecodedImages::default(),
        }
    }

    fn rendered(&self, raw_html: bool) -> &Rendered {
        self.rendered[usize::from(raw_html)]
            .get_or_init(|| Rendered::new(&self.source, &self.data_dir, raw_html))
    }

    /// A selectable Markdown view of the note. Without a task handler the
    /// checkboxes are display-only.
    pub fn view(
        &self,
        id: impl Into<ElementId>,
        raw_html: bool,
        on_toggle_task: Option<TaskToggleHandler>,
        window: &Window,
        cx: &App,
    ) -> TextView {
        // Installed for every note, not only ones with local images: the
        // resolver is what keeps any other `file:` URL from being loaded.
        let rendered = self.rendered(raw_html).clone();
        let mut view = TextView::markdown(id, rendered.text.clone())
            .markdown_extensions(floret_markdown_extensions(raw_html))
            .style(text_view_style(window))
            .blockquote_style(StyleRefinement {
                border_color: quote_line(cx),
                ..StyleRefinement::default()
            })
            .selectable(true)
            .image_source(image_resolver(
                self.local_images.clone(),
                self.decoded_images.clone(),
            ));
        if let Some(handler) = on_toggle_task {
            view = view.on_task_toggle(move |event, window, cx| {
                if let Some(index) = rendered.task_index(event) {
                    handler(index, window, cx);
                }
            });
        }
        view
    }
}

/// What the theme says, plus the padding of table cells, which it does not name.
///
/// They have the same one without this, but then `TextView` does not leave enough room
/// for it at most UI scales, and the end of the longest cell in a column wraps to
/// another line. It takes it for the one at 100 % when it works out how wide the columns
/// are, and does not expect that GPUI rounds it to whole pixels of the screen.
fn text_view_style(window: &Window) -> TextViewStyle {
    let scale_factor = window.scale_factor();
    let padding = rems(0.75).to_pixels(window.rem_size());
    let padding = (padding * scale_factor).round() / scale_factor;
    TextViewStyle::default().table_cell(StyleRefinement::default().px(padding))
}

/// Rewrites `images/<file>` references (Markdown images, reference
/// definitions and HTML `<img src>`) to absolute `file:` URLs under
/// `data_dir`, leaving the note itself untouched. Code is never rewritten,
/// and other URLs (web, `data:`, absolute paths) are kept as written. With
/// `raw_html` off, HTML shows as text, so its `src` attributes stay as typed.
pub fn prepare_markdown_for_preview(markdown: &str, data_dir: &Path, raw_html: bool) -> String {
    let Ok(root) = markdown::to_mdast(markdown, &rewrite_parse_options(raw_html)) else {
        return markdown.to_owned();
    };
    let images_dir = data_dir.join(IMAGES_DIR_NAME);
    let mut edits = Vec::new();
    collect_image_edits(&root, markdown, &images_dir, &mut edits);
    if edits.is_empty() {
        return markdown.to_owned();
    }
    edits.sort_by_key(|(range, _)| range.start);
    let mut out = String::with_capacity(markdown.len() + edits.len() * 64);
    let mut cursor = 0;
    for (range, replacement) in edits {
        if range.start < cursor {
            continue; // Overlap cannot happen for distinct nodes; stay safe.
        }
        out.push_str(&markdown[cursor..range.start]);
        out.push_str(&replacement);
        cursor = range.end;
    }
    out.push_str(&markdown[cursor..]);
    out
}

/// Parse options that find the images `TextView` will show: core's, plus what
/// the renderer changes. `$$` blocks show as source. Inline math stays off
/// because the renderer re-reads an unclaimed `$…$` span as ordinary Markdown.
fn rewrite_parse_options(raw_html: bool) -> ParseOptions {
    let mut options = floret_core::markdown::parse_options();
    options.constructs.math_flow = true;
    options.constructs.html_flow = raw_html;
    options.constructs.html_text = raw_html;
    options
}

/// Replaces the leading YAML / TOML block with as many line breaks as it has
/// bytes, so every offset after it stays where it was.
fn blank_front_matter(mut text: String) -> String {
    let span =
        floret_core::markdown::parse(&text).and_then(|root| match root.children()?.first()? {
            node @ (Node::Yaml(_) | Node::Toml(_)) => node
                .position()
                .map(|position| position.start.offset..position.end.offset),
            _ => None,
        });
    if let Some(span) = span {
        let blank = "\n".repeat(span.len());
        text.replace_range(span, &blank);
    }
    text
}

fn collect_image_edits(
    node: &Node,
    source: &str,
    images_dir: &Path,
    edits: &mut Vec<(Range<usize>, String)>,
) {
    let span = node
        .position()
        .map(|position| position.start.offset..position.end.offset)
        .filter(|span| span.end <= source.len());
    if let Some(span) = span {
        let found = match node {
            Node::Image(_) => find_after(source, span.clone(), "](")
                .into_iter()
                .filter_map(|start| destination_at(source, start, span.end))
                .find(|range| local_image_name(&source[range.clone()]).is_some())
                .map(|range| vec![range]),
            Node::Definition(_) => find_after(source, span.clone(), "]:")
                .into_iter()
                .next()
                .and_then(|start| destination_at(source, start, span.end))
                .map(|range| vec![range]),
            Node::Html(_) => Some(html_img_sources(source, span)),
            _ => None,
        };
        for range in found.into_iter().flatten() {
            let raw = &source[range.clone()];
            if let Some(name) = local_image_name(raw) {
                let path = images_dir.join(name);
                edits.push((range, path_to_file_url(&path.to_string_lossy())));
            }
        }
    }
    for child in node.children().into_iter().flatten() {
        collect_image_edits(child, source, images_dir, edits);
    }
}

/// Offsets just past each occurrence of `needle` within `span`.
fn find_after(source: &str, span: Range<usize>, needle: &str) -> Vec<usize> {
    let slice = &source[span.clone()];
    slice
        .match_indices(needle)
        .map(|(index, _)| span.start + index + needle.len())
        .collect()
}

/// The link destination starting at `start` (after optional whitespace):
/// `<…>` including the brackets, or a run without spaces and with balanced
/// parentheses.
fn destination_at(source: &str, start: usize, end: usize) -> Option<Range<usize>> {
    let bytes = source.as_bytes();
    let mut i = start;
    while i < end && bytes[i].is_ascii_whitespace() {
        i += 1;
    }
    if i >= end {
        return None;
    }
    let begin = i;
    if bytes[i] == b'<' {
        let close = source[i..end].find('>')?;
        return Some(begin..i + close + 1);
    }
    let mut depth = 0usize;
    while i < end {
        match bytes[i] {
            b' ' | b'\t' | b'\r' | b'\n' => break,
            b'(' => depth += 1,
            b')' if depth == 0 => break,
            b')' => depth -= 1,
            b'\\' => i += 1,
            _ => {}
        }
        i += 1;
    }
    (i > begin).then_some(begin..i.min(end))
}

/// Value ranges of `src` attributes of `<img>` tags inside `span`.
fn html_img_sources(source: &str, span: Range<usize>) -> Vec<Range<usize>> {
    let slice = &source[span.clone()];
    let lower = slice.to_ascii_lowercase();
    let mut out = Vec::new();
    let mut search = 0;
    while let Some(tag) = lower[search..].find("<img") {
        let tag_start = search + tag;
        let tag_end = lower[tag_start..]
            .find('>')
            .map_or(lower.len(), |end| tag_start + end);
        let tag_text = &lower[tag_start..tag_end];
        if let Some(src) = find_attribute(tag_text, "src") {
            out.push(span.start + tag_start + src.start..span.start + tag_start + src.end);
        }
        search = tag_end;
    }
    out
}

/// The value range of `name="…"`, `name='…'` or `name=…` in a lowercase tag.
fn find_attribute(tag: &str, name: &str) -> Option<Range<usize>> {
    let bytes = tag.as_bytes();
    let mut from = 0;
    while let Some(found) = tag[from..].find(name) {
        let at = from + found;
        from = at + name.len();
        // Must be a whole attribute name: preceded by whitespace.
        if at == 0 || !bytes[at - 1].is_ascii_whitespace() {
            continue;
        }
        let mut i = at + name.len();
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        if bytes.get(i) != Some(&b'=') {
            continue;
        }
        i += 1;
        while i < bytes.len() && bytes[i].is_ascii_whitespace() {
            i += 1;
        }
        return match bytes.get(i)? {
            quote @ (b'"' | b'\'') => {
                let close = tag[i + 1..].find(*quote as char)?;
                Some(i + 1..i + 1 + close)
            }
            _ => {
                let end = tag[i..]
                    .find(|c: char| c.is_ascii_whitespace() || c == '>' || c == '/')
                    .map_or(tag.len(), |end| i + end);
                Some(i..end)
            }
        };
    }
    None
}

/// The file name of an `images/<file>` destination (optionally `./`-prefixed
/// or `<…>`-wrapped, percent-encoded, with a query or fragment), if it is a
/// plain image file name directly inside the images folder.
fn local_image_name(raw: &str) -> Option<String> {
    let raw = raw
        .strip_prefix('<')
        .and_then(|inner| inner.strip_suffix('>'))
        .unwrap_or(raw);
    let raw = raw.strip_prefix("./").unwrap_or(raw);
    let rest = raw.strip_prefix(IMAGES_DIR_NAME)?.strip_prefix('/')?;
    image_name_in_url_path(rest)
}

/// The image file name a URL path segment encodes (percent-encoded, maybe
/// followed by a query or fragment), if it is safe to join onto the images
/// folder: one component, no traversal, an image extension, no device name
/// (see [`is_safe_image_file_name`]).
fn image_name_in_url_path(rest: &str) -> Option<String> {
    let rest = rest.split(['?', '#']).next().unwrap_or_default();
    let name = percent_decode(rest)?;
    is_safe_image_file_name(&name).then_some(name)
}

/// Item and `[` marker offsets of every task list item, in document order —
/// the order `toggle_task_checkbox` counts in.
fn task_offsets(text: &str) -> (Vec<usize>, Vec<usize>) {
    fn walk(node: &Node, text: &str, items: &mut Vec<usize>, markers: &mut Vec<usize>) {
        if let Node::ListItem(item) = node
            && item.checked.is_some()
            && let Some(position) = &item.position
        {
            let start = position.start.offset;
            items.push(start);
            // Only indentation, quote markers and the list marker precede
            // the task marker, none of which contain `[`.
            let marker = text[start..].find('[').map_or(start, |at| start + at);
            markers.push(marker);
        }
        for child in node.children().into_iter().flatten() {
            walk(child, text, items, markers);
        }
    }
    let mut items = Vec::new();
    let mut markers = Vec::new();
    if let Some(root) = floret_core::markdown::parse(text) {
        walk(&root, text, &mut items, &mut markers);
    }
    (items, markers)
}

// ----- URLs ------------------------------------------------------------------

/// `file:` URL of an absolute path. Backslashes become `/`, and everything
/// except unreserved characters, `/` and `:` is percent-encoded, so the URL
/// never ends a Markdown destination or an HTML attribute early.
pub fn path_to_file_url(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let mut url = String::with_capacity(normalized.len() + 8);
    if normalized.starts_with("//") {
        url.push_str("file:"); // UNC: //server/share → file://server/share
    } else if normalized.starts_with('/') {
        url.push_str("file://");
    } else {
        url.push_str("file:///"); // Drive path: C:/… → file:///C:/…
    }
    for byte in normalized.bytes() {
        if byte.is_ascii_alphanumeric() || b"-._~/:".contains(&byte) {
            url.push(char::from(byte));
        } else {
            // Writing into a String cannot fail.
            let _ = write!(url, "%{byte:02X}");
        }
    }
    url
}

/// Whether `url` uses the `file:` scheme (in any letter case).
fn is_file_url(url: &str) -> bool {
    url.get(..5)
        .is_some_and(|scheme| scheme.eq_ignore_ascii_case("file:"))
}

fn percent_decode(text: &str) -> Option<String> {
    let bytes = text.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = text.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

// ----- Image loading -----------------------------------------------------------

/// `data:` images decoded once per prepared note, so frames don't decode
/// (and re-upload) the same bytes again.
#[derive(Clone, Default)]
struct DecodedImages(Arc<Mutex<HashMap<String, Arc<Image>>>>);

impl DecodedImages {
    fn get(&self, url: &str) -> Option<Arc<Image>> {
        let mut cache = self
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(image) = cache.get(url) {
            return Some(image.clone());
        }
        let image = Arc::new(decode_data_url(url)?);
        cache.insert(url.to_owned(), image.clone());
        Some(image)
    }
}

/// The images of one prepared note that may load from disk, looked up once
/// per file name (the resolver runs on every frame).
#[derive(Clone)]
struct LocalImages {
    images_dir: PathBuf,
    /// `file:` URL of `images_dir` with a trailing `/`, exactly as
    /// [`prepare_markdown_for_preview`] writes it.
    url_prefix: Arc<str>,
    found: Arc<Mutex<HashMap<String, Option<PathBuf>>>>,
}

impl LocalImages {
    fn new(images_dir: PathBuf) -> Self {
        let url_prefix = images_url_prefix(&images_dir);
        Self {
            images_dir,
            url_prefix: url_prefix.into(),
            found: Arc::default(),
        }
    }

    fn resolve(&self, url: &str) -> Option<PathBuf> {
        let name = local_image_name_in(&self.url_prefix, url)?;
        let mut found = self
            .found
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        found
            .entry(name)
            .or_insert_with_key(|name| {
                existing_image_file(self.images_dir.join(name), MAX_PREVIEW_IMAGE_BYTES)
            })
            .clone()
    }
}

/// The `file:` URL prefix of every image in `images_dir`.
fn images_url_prefix(images_dir: &Path) -> String {
    let mut prefix = path_to_file_url(&images_dir.to_string_lossy());
    prefix.push('/');
    prefix
}

/// The image file name `url` refers to inside the images folder whose URL
/// prefix is `url_prefix`: either a URL under that prefix, as rewritten by
/// [`prepare_markdown_for_preview`], or a leftover `images/…` path. No I/O.
fn local_image_name_in(url_prefix: &str, url: &str) -> Option<String> {
    match url.strip_prefix(url_prefix) {
        Some(rest) => image_name_in_url_path(rest),
        None => local_image_name(url),
    }
}

/// `path` if it is a regular file (not a link, directory or device) of at
/// most `max_bytes`.
fn existing_image_file(path: PathBuf, max_bytes: u64) -> Option<PathBuf> {
    let metadata = std::fs::symlink_metadata(&path).ok()?;
    (metadata.is_file() && metadata.len() <= max_bytes).then_some(path)
}

/// The file a preview may load for `url`, if any: see [`LocalImages`].
#[cfg(test)]
fn resolve_local_image(images_dir: &Path, url: &str, max_bytes: u64) -> Option<PathBuf> {
    let name = local_image_name_in(&images_url_prefix(images_dir), url)?;
    existing_image_file(images_dir.join(name), max_bytes)
}

/// Resolves the URLs of a prepared note: images in its images folder load
/// from disk, `data:` URLs decode inline, every other `file:` URL fails to
/// load, and anything else goes to GPUI's default loader.
fn image_resolver(
    local: LocalImages,
    decoded: DecodedImages,
) -> impl Fn(&SharedUri) -> ImageSource + Send + Sync + 'static {
    move |uri| {
        let url: &str = uri.as_ref();
        if url.starts_with("data:") {
            if let Some(image) = decoded.get(url) {
                return ImageSource::from(image);
            }
        } else if let Some(path) = local.resolve(url) {
            return ImageSource::from(path);
        } else if is_file_url(url) {
            // Never a path: a UNC host would receive the user's Windows
            // credentials, and a device or huge file would hang the loader.
            return refused_image();
        }
        ImageSource::from(uri.clone())
    }
}

/// An image source that fails to load (the view shows its fallback).
fn refused_image() -> ImageSource {
    ImageSource::Custom(Arc::new(|_, _| {
        Some(Err(ImageCacheError::Asset(
            "only images in the note's images folder load from disk".into(),
        )))
    }))
}

/// Decodes `data:image/<type>[;base64],<data>`.
fn decode_data_url(url: &str) -> Option<Image> {
    let (header, data) = url.strip_prefix("data:")?.split_once(',')?;
    let mut params = header.split(';');
    let mime = params.next()?.trim();
    let base64 = params.any(|param| param.trim().eq_ignore_ascii_case("base64"));
    let format = ImageFormat::from_mime_type(mime)?;
    let bytes = if base64 {
        decode_base64(data)?
    } else {
        percent_decode(data)?.into_bytes()
    };
    Some(Image::from_bytes(format, bytes))
}

/// Standard or URL-safe base64; whitespace and padding are ignored.
fn decode_base64(text: &str) -> Option<Vec<u8>> {
    fn value(byte: u8) -> Option<u32> {
        Some(match byte {
            b'A'..=b'Z' => byte - b'A',
            b'a'..=b'z' => byte - b'a' + 26,
            b'0'..=b'9' => byte - b'0' + 52,
            b'+' | b'-' => 62,
            b'/' | b'_' => 63,
            _ => return None,
        } as u32)
    }
    let mut out = Vec::with_capacity(text.len() * 3 / 4);
    let mut buffer = 0u32;
    let mut bits = 0;
    for byte in text.bytes() {
        if byte.is_ascii_whitespace() || byte == b'=' {
            continue;
        }
        buffer = (buffer << 6) | value(byte)?;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((buffer >> bits) as u8);
            buffer &= (1 << bits) - 1;
        }
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use gpui_kit::base::Root;
    use gpui_kit::{
        AnyWindowHandle, AppContext as _, Context, InteractiveElement as _, IntoElement, Render,
        TestAppContext, div,
    };

    use super::*;
    use crate::state::FloretAppGlobal;
    use crate::test_app::{TestApp, bounds};
    use crate::theme::note_text_size;

    const UNIX_DATA: &str = "/home/ann/.local/share/floret";
    const WINDOWS_DATA: &str = r"C:\Users\Ann Lee\AppData\Roaming\floret";

    /// A note that takes the height it needs.
    struct Page(PreparedMarkdown);

    impl Render for Page {
        fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
            let state = FloretAppGlobal::state(cx);
            let text_size = note_text_size(state.read(cx).config());
            let markdown = self
                .0
                .view("page-markdown", false, None, window, cx)
                .text_size(text_size);
            div().child(div().debug_selector(|| "page".into()).child(markdown))
        }
    }

    #[gpui_kit::test]
    fn cells_of_a_table_keep_to_one_line_at_every_ui_scale(cx: &mut TestAppContext) {
        let app = TestApp::start(&[], cx);
        let [table, single_letters] = [
            "| Key | Does |\n|---|---|\n| Ctrl+N | opens a new note |\n",
            "| a | b |\n|---|---|\n| c | d |\n",
        ]
        .map(|markdown| -> AnyWindowHandle {
            let page = Page(PreparedMarkdown::new(markdown, Path::new(UNIX_DATA)));
            cx.add_window(|window, cx| Root::new(cx.new(|_| page), window, cx))
                .into()
        });
        for ui_scale in [0.7, 0.9, 1., 1.1, 1.15, 1.2, 1.25, 1.4, 1.5, 2.] {
            app.zoom(ui_scale, cx);
            let mut height = |window| bounds(window, "page", cx).expect("drawn").size.height;
            // Nothing in the other table can wrap.
            assert_eq!(height(table), height(single_letters), "at {ui_scale}");
        }
    }

    fn prepare(markdown: &str, data_dir: &str) -> String {
        prepare_markdown_for_preview(markdown, Path::new(data_dir), true)
    }

    #[test]
    fn rewrites_images_to_unix_file_urls() {
        assert_eq!(
            prepare("![cat](images/cat.png)", UNIX_DATA),
            "![cat](file:///home/ann/.local/share/floret/images/cat.png)"
        );
        assert_eq!(
            prepare("![c](./images/cat%20b.png \"Title\")", UNIX_DATA),
            "![c](file:///home/ann/.local/share/floret/images/cat%20b.png \"Title\")"
        );
    }

    #[test]
    fn rewrites_images_to_windows_file_urls() {
        assert_eq!(
            prepare("![](<images/a b.png>)", WINDOWS_DATA),
            "![](file:///C:/Users/Ann%20Lee/AppData/Roaming/floret/images/a%20b.png)"
        );
    }

    #[test]
    fn rewrites_reference_definitions_and_html() {
        let source =
            "![x][pic]\n\n[pic]: images/p.png\n\n<img src=\"images/q.png\" width=\"40\">\n";
        let out = prepare(source, UNIX_DATA);
        assert!(out.contains("[pic]: file:///home/ann/.local/share/floret/images/p.png"));
        assert!(out.contains(
            "<img src=\"file:///home/ann/.local/share/floret/images/q.png\" width=\"40\">"
        ));
    }

    #[test]
    fn leaves_code_and_other_urls_alone() {
        let source = "```\n![x](images/a.png)\n```\n\n`![y](images/b.png)`\n\n\
                      ![web](https://example.com/images/c.png)\n\n![d](data:image/png;base64,AAAA)\n\n\
                      ![up](images/../secret.png)\n";
        assert_eq!(prepare(source, UNIX_DATA), source);
        let prepared = PreparedMarkdown::new(source, Path::new(UNIX_DATA));
        assert_eq!(&*prepared.rendered(true).text, source);
        assert_eq!(&*prepared.rendered(false).text, source);
    }

    #[test]
    fn only_image_file_names_are_rewritten() {
        for source in [
            "![](images/notes.txt)",
            "![](images/CON.png)",
            "![](images/a%2Fb.png)",
            "![](images/a%5Cb.png)",
            "![](images/)",
        ] {
            assert_eq!(prepare(source, UNIX_DATA), source, "{source}");
        }
    }

    #[test]
    fn file_urls_encode_every_path_form() {
        assert_eq!(
            path_to_file_url(r"C:\notes\images\x.png"),
            "file:///C:/notes/images/x.png"
        );
        assert_eq!(
            path_to_file_url("/home/ann/images/a b(1).png"),
            "file:///home/ann/images/a%20b%281%29.png"
        );
        assert_eq!(
            path_to_file_url("//server/share/x.png"),
            "file://server/share/x.png"
        );
        assert!(is_file_url("FILE:///x.png") && is_file_url("file:x"));
        assert!(!is_file_url("https://example.com/x.png") && !is_file_url("fil"));
    }

    /// A data folder with `images/cat.png` (and some decoys) in a temp dir.
    struct ImageFixture {
        _root: tempfile::TempDir,
        images: PathBuf,
    }

    impl ImageFixture {
        fn new() -> Self {
            let root = tempfile::tempdir().expect("temp dir");
            let images = root.path().join("data").join(IMAGES_DIR_NAME);
            std::fs::create_dir_all(images.join("folder.png")).expect("images dir");
            std::fs::write(images.join("cat.png"), b"\x89PNG").expect("image");
            std::fs::write(images.join("notes.txt"), b"text").expect("non-image");
            // A sibling folder whose URL starts like the images folder's.
            let evil = root.path().join("data").join("images-evil");
            std::fs::create_dir_all(&evil).expect("sibling dir");
            std::fs::write(evil.join("x.png"), b"\x89PNG").expect("sibling image");
            std::fs::write(root.path().join("data").join("outside.png"), b"\x89PNG")
                .expect("outside image");
            Self {
                _root: root,
                images,
            }
        }

        fn url(&self, name: &str) -> String {
            format!("{}{name}", images_url_prefix(&self.images))
        }

        fn resolve(&self, url: &str) -> Option<PathBuf> {
            resolve_local_image(&self.images, url, MAX_PREVIEW_IMAGE_BYTES)
        }
    }

    #[test]
    fn rewritten_images_resolve_to_files_in_the_images_folder() {
        let fixture = ImageFixture::new();
        let expected = Some(fixture.images.join("cat.png"));
        // The exact URL `prepare_markdown_for_preview` writes.
        let data_dir = fixture.images.parent().expect("data dir");
        let rewritten = prepare_markdown_for_preview("![](images/cat.png)", data_dir, true);
        let url = rewritten
            .strip_prefix("![](")
            .and_then(|rest| rest.strip_suffix(')'))
            .expect("rewritten image");
        assert_eq!(fixture.resolve(url), expected);
        assert_eq!(fixture.resolve(&fixture.url("cat.png?v=2#top")), expected);
        // Leftover relative references get the same checks.
        assert_eq!(fixture.resolve("images/cat.png"), expected);
        assert_eq!(fixture.resolve("./images/cat.png"), expected);
    }

    #[test]
    fn other_file_urls_never_become_paths() {
        let fixture = ImageFixture::new();
        for url in [
            // A UNC host would receive the user's Windows credentials.
            "file://attacker.example/share/x.png".to_owned(),
            "file:////attacker.example/share/x.png".to_owned(),
            "file:///etc/passwd".to_owned(),
            "file:///C:/Windows/win.ini".to_owned(),
            "file:///dev/zero".to_owned(),
            // Traversal out of the images folder, plain and encoded.
            fixture.url("../outside.png"),
            fixture.url("%2E%2E/outside.png"),
            fixture.url("..%2Foutside.png"),
            fixture.url("..%5Coutside.png"),
            fixture.url("sub/cat.png"),
            "images/../outside.png".to_owned(),
            // A sibling folder sharing the prefix minus the separator.
            path_to_file_url(
                &fixture
                    .images
                    .with_file_name("images-evil")
                    .join("x.png")
                    .to_string_lossy(),
            ),
            // The folder itself, a directory, a non-image, a device name,
            // a missing file.
            fixture.url(""),
            fixture.url("folder.png"),
            fixture.url("notes.txt"),
            fixture.url("NUL.png"),
            fixture.url("missing.png"),
        ] {
            assert_eq!(fixture.resolve(&url), None, "{url}");
        }
    }

    #[test]
    fn oversized_images_are_not_loaded() {
        let fixture = ImageFixture::new();
        let url = fixture.url("cat.png");
        assert!(resolve_local_image(&fixture.images, &url, 4).is_some());
        assert_eq!(resolve_local_image(&fixture.images, &url, 3), None);
    }

    #[cfg(unix)]
    #[test]
    fn links_in_the_images_folder_are_not_followed() {
        let fixture = ImageFixture::new();
        std::os::unix::fs::symlink("/etc/passwd", fixture.images.join("link.png"))
            .expect("symlink");
        assert_eq!(fixture.resolve(&fixture.url("link.png")), None);
    }

    #[test]
    fn the_resolver_refuses_foreign_file_urls_without_a_path() {
        let fixture = ImageFixture::new();
        let resolver = image_resolver(
            LocalImages::new(fixture.images.clone()),
            DecodedImages::default(),
        );
        let resolve = |url: &str| resolver(&SharedUri::from(url.to_owned()));
        assert!(matches!(
            resolve(&fixture.url("cat.png")),
            ImageSource::Resource(gpui_kit::Resource::Path(path)) if *path == *fixture.images.join("cat.png")
        ));
        for url in ["file://attacker.example/share/x.png", "FILE:///etc/passwd"] {
            assert!(
                matches!(resolve(url), ImageSource::Custom(_)),
                "{url} must not load"
            );
        }
        assert!(matches!(
            resolve("https://example.com/x.png"),
            ImageSource::Resource(gpui_kit::Resource::Uri(_))
        ));
    }

    #[test]
    fn task_indices_survive_rewritten_urls() {
        let source = "![a](images/a.png)\n\n- [ ] one\n  - [x] two\n> - [ ] three\n";
        let prepared = PreparedMarkdown::new(source, Path::new(UNIX_DATA));
        let prepared = prepared.rendered(true);
        let text = prepared.text.to_string();
        let markers: Vec<usize> = text.match_indices("- [").map(|(at, _)| at + 2).collect();
        assert_eq!(markers.len(), 3);
        for (index, marker) in markers.into_iter().enumerate() {
            assert_eq!(prepared.task_index_at(marker, usize::MAX), Some(index));
        }
        assert_eq!(prepared.task_index_at(0, 0), None);
    }

    #[test]
    fn front_matter_is_not_part_of_the_rendered_document() {
        for source in [
            "---\ntitle: 標題\ntags: [a]\n---\n\n- [ ] one\n![p](images/p.png)\n",
            "+++\ntitle = \"T\"\n+++\n- [ ] one\n![p](images/p.png)\n",
            "---\r\ntitle: T\r\n---\r\n- [ ] one\r\n![p](images/p.png)\r\n",
        ] {
            let prepared = PreparedMarkdown::new(source, Path::new(UNIX_DATA));
            for raw_html in [false, true] {
                let rendered = prepared.rendered(raw_html);
                let root = floret_core::markdown::parse(&rendered.text).expect("parses");
                let children = root.children().expect("root");
                assert!(
                    matches!(children.as_slice(), [Node::List(_)]),
                    "{source:?} {children:?}"
                );
                // Only the image destination changed length, after the task.
                let marker = source.find("[ ]").expect("task");
                assert_eq!(rendered.task_index_at(marker, usize::MAX), Some(0));
                assert!(rendered.text.contains("/images/p.png)"));
            }
        }
        // A thematic break later in the note is not front matter.
        let source = "text\n\n---\nmore\n---\n";
        assert_eq!(blank_front_matter(source.to_owned()), source);
    }

    #[test]
    fn html_shown_as_text_keeps_its_paths() {
        let source = "<img src=\"images/q.png\">\n\ntext <img src=\"images/r.png\"> here\n";
        let data_dir = Path::new(UNIX_DATA);
        assert_eq!(
            prepare_markdown_for_preview(source, data_dir, false),
            source
        );
        assert_eq!(
            prepare_markdown_for_preview(source, data_dir, true)
                .matches("file:///")
                .count(),
            2
        );
        // With HTML off a Markdown image inside an HTML block is a real image.
        let wrapped = "<div>\n![a](images/a.png)\n</div>\n";
        assert!(prepare_markdown_for_preview(wrapped, data_dir, false).contains("](file:///"));
        assert_eq!(
            prepare_markdown_for_preview(wrapped, data_dir, true),
            wrapped
        );
    }

    #[test]
    fn math_blocks_are_source_but_dollar_prose_keeps_its_images() {
        let data_dir = Path::new(UNIX_DATA);
        let block = "$$\n![a](images/a.png)\n$$\n";
        assert_eq!(prepare_markdown_for_preview(block, data_dir, true), block);
        let prose = "costs $5 ![a](images/a.png) or $10\n";
        assert!(prepare_markdown_for_preview(prose, data_dir, true).contains("](file:///"));
    }

    #[test]
    fn decodes_data_urls() {
        assert_eq!(decode_base64("aGVsbG8=").as_deref(), Some(&b"hello"[..]));
        assert_eq!(decode_base64("aGVs bG8").as_deref(), Some(&b"hello"[..]));
        assert!(decode_base64("a*b").is_none());
        let image = decode_data_url("data:image/png;base64,iVBORw0KGgo=").expect("png");
        assert_eq!(image.format, ImageFormat::Png);
        assert!(decode_data_url("data:text/plain,hi").is_none());
    }
}
