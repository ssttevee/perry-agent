//! A full markdown document for the file preview (WI-077). It parses CommonMark and the GitHub
//! extensions (tables, task lists, strikethrough, bare links) with `pulldown-cmark` into a tree
//! of blocks. It does not use GPUI. The transcript keeps its own small parser in `markdown.rs`.
//!
//! - [`parse`] runs once for each file load. The view keeps the [`Document`].
//! - Each text of the document (a paragraph, a heading, a table cell, a code block) has a number
//!   `ix` in document order. The number is the block number of the text selection, and
//!   `Document::texts[ix]` is the plain text for a copy.
//! - [`resolve_link`] decides what a click on a link does. It works on the path of the markdown
//!   file, so a relative link gives a path inside the session `cwd`.

use pulldown_cmark::{Alignment, CodeBlockKind, Event, HeadingLevel, Options, Parser, Tag, TagEnd};
use std::ops::Range;

#[derive(Debug, Clone, PartialEq)]
pub enum Style {
    Code,
    Bold,
    Italic,
    Strike,
    Link(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    /// Byte range in [`Inline::text`].
    pub range: Range<usize>,
    pub style: Style,
}

/// Text with the markers removed, the styled ranges in it, and its number in the document.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Inline {
    pub ix: usize,
    pub text: String,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Align {
    #[default]
    Left,
    Center,
    Right,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Item {
    /// `Some(done)` for a task list item.
    pub task: Option<bool>,
    pub blocks: Vec<Block>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading {
        level: u8,
        inline: Inline,
        slug: String,
    },
    Code {
        ix: usize,
        lang: Option<String>,
        text: String,
    },
    Quote(Vec<Block>),
    List {
        /// The number of the first item of an ordered list.
        start: Option<u64>,
        items: Vec<Item>,
    },
    Table {
        align: Vec<Align>,
        head: Vec<Inline>,
        rows: Vec<Vec<Inline>>,
    },
    Rule,
    /// A paragraph that has only an image.
    Image {
        src: String,
        alt: String,
    },
}

#[derive(Debug, Clone, PartialEq, Default)]
pub struct Document {
    pub blocks: Vec<Block>,
    /// The plain text of each selectable text, in document order.
    pub texts: Vec<String>,
    /// For each heading: the slug and the index of the top-level block that holds it.
    pub anchors: Vec<(String, usize)>,
}

impl Document {
    /// The top-level block of a heading slug.
    pub fn anchor(&self, slug: &str) -> Option<usize> {
        let slug = slug.to_lowercase();
        self.anchors
            .iter()
            .find(|(s, _)| *s == slug)
            .map(|(_, i)| *i)
    }
}

/// Is this file a markdown file? The check uses the extension.
pub fn is_markdown_path(path: &str) -> bool {
    let name = path.rsplit('/').next().unwrap_or(path);
    match name.rsplit_once('.') {
        Some((stem, ext)) if !stem.is_empty() => {
            matches!(ext.to_ascii_lowercase().as_str(), "md" | "markdown" | "mdx")
        }
        _ => false,
    }
}

/// The GitHub slug of a heading text: lower case, spaces to `-`, other punctuation removed.
pub fn slugify(text: &str) -> String {
    text.trim()
        .chars()
        .filter_map(|c| {
            if c.is_alphanumeric() || c == '-' || c == '_' {
                Some(c.to_lowercase().collect::<String>())
            } else if c == ' ' {
                Some("-".to_owned())
            } else {
                None
            }
        })
        .collect()
}

fn align_of(a: &Alignment) -> Align {
    match a {
        Alignment::Center => Align::Center,
        Alignment::Right => Align::Right,
        Alignment::None | Alignment::Left => Align::Left,
    }
}

enum Frame {
    Quote(Vec<Block>),
    List {
        start: Option<u64>,
        items: Vec<Item>,
    },
    Item {
        task: Option<bool>,
        blocks: Vec<Block>,
    },
}

#[derive(Default)]
struct TableBuilder {
    align: Vec<Align>,
    head: Vec<Inline>,
    rows: Vec<Vec<Inline>>,
    row: Vec<Inline>,
    in_head: bool,
}

struct Builder {
    root: Vec<Block>,
    frames: Vec<Frame>,
    texts: Vec<String>,
    anchors: Vec<(String, usize)>,
    /// The slugs in use, and the next suffix to try for each base slug.
    slugs: std::collections::HashMap<String, usize>,
    cur: Inline,
    links: Vec<(usize, String)>,
    styles: Vec<(usize, Style)>,
    code: Option<(Option<String>, String)>,
    image: Option<(String, String)>,
    /// An image that starts a paragraph. It becomes a block if the paragraph has nothing else.
    pending_image: Option<(String, String)>,
    table: Option<TableBuilder>,
}

impl Builder {
    fn new() -> Self {
        Self {
            root: Vec::new(),
            frames: Vec::new(),
            texts: Vec::new(),
            anchors: Vec::new(),
            slugs: std::collections::HashMap::new(),
            cur: Inline::default(),
            links: Vec::new(),
            styles: Vec::new(),
            code: None,
            image: None,
            pending_image: None,
            table: None,
        }
    }

    fn push_block(&mut self, block: Block) {
        match self.frames.last_mut() {
            Some(Frame::Quote(b)) | Some(Frame::Item { blocks: b, .. }) => b.push(block),
            Some(Frame::List { .. }) => {}
            None => self.root.push(block),
        }
    }

    /// Give the current inline a number and take it out.
    fn take_inline(&mut self) -> Inline {
        self.flush_pending_image();
        let mut inline = std::mem::take(&mut self.cur);
        inline.ix = self.texts.len();
        self.texts.push(inline.text.clone());
        inline
    }

    fn push_text(&mut self, s: &str) {
        self.flush_pending_image();
        if let Some((_, code)) = &mut self.code {
            code.push_str(s);
        } else if let Some((_, alt)) = &mut self.image {
            alt.push_str(s);
        } else {
            self.append_linkified(s);
        }
    }

    /// Add text. A bare `http://` or `https://` address becomes a link, as on GitHub.
    fn append_linkified(&mut self, s: &str) {
        if !self.links.is_empty() || !s.contains("://") {
            self.cur.text.push_str(s);
            return;
        }
        let mut rest = s;
        while let Some(at) = find_url(rest) {
            let (before, tail) = rest.split_at(at);
            self.cur.text.push_str(before);
            let len = url_len(tail);
            let start = self.cur.text.len();
            self.cur.text.push_str(&tail[..len]);
            self.cur.spans.push(Span {
                range: start..self.cur.text.len(),
                style: Style::Link(tail[..len].to_owned()),
            });
            rest = &tail[len..];
        }
        self.cur.text.push_str(rest);
    }

    fn flush_pending_image(&mut self) {
        if let Some((src, alt)) = self.pending_image.take() {
            self.append_image_text(&src, &alt);
        }
    }

    fn append_image_text(&mut self, src: &str, alt: &str) {
        let label = if alt.is_empty() { "image" } else { alt };
        let start = self.cur.text.len();
        self.cur.text.push_str(label);
        self.cur.spans.push(Span {
            range: start..self.cur.text.len(),
            style: Style::Link(src.to_owned()),
        });
    }

    fn start_style(&mut self, style: Style) {
        self.flush_pending_image();
        self.styles.push((self.cur.text.len(), style));
    }

    fn end_style(&mut self) {
        if let Some((start, style)) = self.styles.pop() {
            let end = self.cur.text.len();
            if start < end {
                self.cur.spans.push(Span {
                    range: start..end,
                    style,
                });
            }
        }
    }

    fn finish_cell(&mut self) {
        let inline = self.take_inline();
        if let Some(t) = &mut self.table {
            if t.in_head {
                t.head.push(inline);
            } else {
                t.row.push(inline);
            }
        }
    }

    fn event(&mut self, event: Event<'_>) {
        match event {
            Event::Start(tag) => self.start(tag),
            Event::End(tag) => self.end(tag),
            Event::Text(s) => self.push_text(&s),
            Event::Code(s) if self.image.is_some() => self.push_text(&s),
            Event::Code(s) => {
                self.flush_pending_image();
                let start = self.cur.text.len();
                self.cur.text.push_str(&s);
                self.cur.spans.push(Span {
                    range: start..self.cur.text.len(),
                    style: Style::Code,
                });
            }
            Event::Html(s) | Event::InlineHtml(s) => self.push_text(&s),
            Event::SoftBreak => self.push_text(" "),
            Event::HardBreak => self.push_text("\n"),
            Event::Rule => self.push_block(Block::Rule),
            Event::TaskListMarker(done) => {
                if let Some(Frame::Item { task, .. }) = self.frames.last_mut() {
                    *task = Some(done);
                }
            }
            _ => {}
        }
    }

    /// Text of a tight list item ends when a block starts inside the item.
    fn flush_loose_text(&mut self) {
        if !self.cur.text.is_empty() || self.pending_image.is_some() {
            let inline = self.take_inline();
            self.push_block(Block::Paragraph(inline));
        }
    }

    fn start(&mut self, tag: Tag<'_>) {
        match tag {
            Tag::Paragraph | Tag::Heading { .. } => {}
            Tag::BlockQuote(_) => {
                self.flush_loose_text();
                self.frames.push(Frame::Quote(Vec::new()));
            }
            Tag::CodeBlock(kind) => {
                self.flush_loose_text();
                let lang = match kind {
                    CodeBlockKind::Fenced(info) => info
                        .split_whitespace()
                        .next()
                        .filter(|s| !s.is_empty())
                        .map(str::to_owned),
                    CodeBlockKind::Indented => None,
                };
                self.code = Some((lang, String::new()));
            }
            Tag::List(start) => {
                self.flush_loose_text();
                self.frames.push(Frame::List {
                    start,
                    items: Vec::new(),
                });
            }
            Tag::Item => self.frames.push(Frame::Item {
                task: None,
                blocks: Vec::new(),
            }),
            Tag::Table(align) => {
                self.flush_loose_text();
                self.table = Some(TableBuilder {
                    align: align.iter().map(align_of).collect(),
                    ..Default::default()
                });
            }
            Tag::TableHead => {
                if let Some(t) = &mut self.table {
                    t.in_head = true;
                }
            }
            Tag::TableRow => {}
            Tag::TableCell => {}
            Tag::Emphasis => self.start_style(Style::Italic),
            Tag::Strong => self.start_style(Style::Bold),
            Tag::Strikethrough => self.start_style(Style::Strike),
            Tag::Link { dest_url, .. } => {
                self.flush_pending_image();
                self.links.push((self.cur.text.len(), dest_url.to_string()));
            }
            Tag::Image { dest_url, .. } => {
                self.flush_pending_image();
                self.image = Some((dest_url.to_string(), String::new()));
            }
            _ => {}
        }
    }

    fn end(&mut self, tag: TagEnd) {
        match tag {
            TagEnd::Paragraph => {
                if self.cur.text.is_empty()
                    && let Some((src, alt)) = self.pending_image.take()
                {
                    self.push_block(Block::Image { src, alt });
                } else if !self.cur.text.is_empty() {
                    let inline = self.take_inline();
                    self.push_block(Block::Paragraph(inline));
                }
            }
            TagEnd::Heading(level) => {
                let inline = self.take_inline();
                let base = slugify(&inline.text);
                let mut slug = base.clone();
                if let Some(&last) = self.slugs.get(&base) {
                    let mut n = last;
                    loop {
                        n += 1;
                        slug = format!("{base}-{n}");
                        if !self.slugs.contains_key(&slug) {
                            break;
                        }
                    }
                    self.slugs.insert(base.clone(), n);
                }
                self.slugs.entry(slug.clone()).or_insert(0);
                // The top-level index is the block that holds the heading.
                self.anchors.push((slug.clone(), self.root.len()));
                self.push_block(Block::Heading {
                    level: heading_level(level),
                    inline,
                    slug,
                });
            }
            TagEnd::BlockQuote(_) => {
                self.flush_loose_text();
                if let Some(Frame::Quote(blocks)) = self.frames.pop() {
                    self.push_block(Block::Quote(blocks));
                }
            }
            TagEnd::CodeBlock => {
                if let Some((lang, mut text)) = self.code.take() {
                    if text.ends_with('\n') {
                        text.pop();
                    }
                    let ix = self.texts.len();
                    self.texts.push(text.clone());
                    self.push_block(Block::Code { ix, lang, text });
                }
            }
            TagEnd::List(_) => {
                if let Some(Frame::List { start, items }) = self.frames.pop() {
                    self.push_block(Block::List { start, items });
                }
            }
            TagEnd::Item => {
                self.flush_loose_text();
                if let Some(Frame::Item { task, blocks }) = self.frames.pop()
                    && let Some(Frame::List { items, .. }) = self.frames.last_mut()
                {
                    items.push(Item { task, blocks });
                }
            }
            TagEnd::Table => {
                if let Some(t) = self.table.take() {
                    self.push_block(Block::Table {
                        align: t.align,
                        head: t.head,
                        rows: t.rows,
                    });
                }
            }
            TagEnd::TableHead => {
                if let Some(t) = &mut self.table {
                    t.in_head = false;
                }
            }
            TagEnd::TableRow => {
                if let Some(t) = &mut self.table {
                    let row = std::mem::take(&mut t.row);
                    t.rows.push(row);
                }
            }
            TagEnd::TableCell => self.finish_cell(),
            TagEnd::Emphasis | TagEnd::Strong | TagEnd::Strikethrough => self.end_style(),
            TagEnd::Link => {
                if let Some((start, url)) = self.links.pop() {
                    let end = self.cur.text.len();
                    if start < end {
                        self.cur.spans.push(Span {
                            range: start..end,
                            style: Style::Link(url),
                        });
                    }
                }
            }
            TagEnd::Image => {
                if let Some((src, alt)) = self.image.take() {
                    if self.cur.text.is_empty() && self.links.is_empty() && self.styles.is_empty() {
                        self.pending_image = Some((src, alt));
                    } else {
                        self.append_image_text(&src, &alt);
                    }
                }
            }
            _ => {}
        }
    }
}

fn heading_level(level: HeadingLevel) -> u8 {
    match level {
        HeadingLevel::H1 => 1,
        HeadingLevel::H2 => 2,
        HeadingLevel::H3 => 3,
        HeadingLevel::H4 => 4,
        HeadingLevel::H5 => 5,
        HeadingLevel::H6 => 6,
    }
}

/// The index of the first bare address in a text, if any.
fn find_url(s: &str) -> Option<usize> {
    ["https://", "http://"]
        .iter()
        .filter_map(|p| s.find(p))
        .min()
        .filter(|&at| {
            s[at..]
                .split_once("://")
                .is_some_and(|(_, rest)| rest.chars().next().is_some_and(|c| !c.is_whitespace()))
        })
}

/// The length of the address at the start of `s`. Trailing punctuation is not part of it.
fn url_len(s: &str) -> usize {
    let end = s.find(char::is_whitespace).unwrap_or(s.len());
    s[..end]
        .trim_end_matches(['.', ',', ';', ':', '!', '?', ')', ']', '\'', '"'])
        .len()
}

/// Parse a markdown text into a document.
pub fn parse(src: &str) -> Document {
    let options =
        Options::ENABLE_TABLES | Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TASKLISTS;
    let mut b = Builder::new();
    for event in Parser::new_ext(src, options) {
        b.event(event);
    }
    b.flush_loose_text();
    Document {
        blocks: b.root,
        texts: b.texts,
        anchors: b.anchors,
    }
}

/// What a click on a link does.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LinkTarget {
    /// An `http`, `https` or `mailto` address: the browser opens it.
    External(String),
    /// A heading of this document (the slug, in lower case).
    Anchor(String),
    /// A file of the session `cwd`, with an optional heading slug.
    File {
        path: String,
        anchor: Option<String>,
    },
    /// A link that the preview does not follow.
    Invalid,
}

/// The URL scheme of a link, if it has one.
fn scheme(href: &str) -> Option<&str> {
    let (s, _) = href.split_once(':')?;
    let mut chars = s.chars();
    let first = chars.next()?;
    (first.is_ascii_alphabetic()
        && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '+' | '.' | '-')))
    .then_some(s)
}

/// Decode `%XX` escapes. It gives `None` when the result is not UTF-8.
pub fn percent_decode(s: &str) -> Option<String> {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' {
            let hex = s.get(i + 1..i + 3)?;
            out.push(u8::from_str_radix(hex, 16).ok()?);
            i += 3;
        } else {
            out.push(bytes[i]);
            i += 1;
        }
    }
    String::from_utf8(out).ok()
}

/// A path relative to the folder of `base_file`, or from the root when it starts with `/`.
/// The result has no `.` or `..` component. It gives `None` when the path leaves the root, is
/// empty, or has a `.git` component.
pub fn resolve_path(base_file: &str, rel: &str) -> Option<String> {
    let mut parts: Vec<&str> = Vec::new();
    if !rel.starts_with('/') {
        let dir = base_file.rsplit_once('/').map_or("", |(d, _)| d);
        parts.extend(dir.split('/').filter(|p| !p.is_empty()));
    }
    for part in rel.split('/') {
        match part {
            "" | "." => {}
            ".." => {
                parts.pop()?;
            }
            ".git" => return None,
            p => parts.push(p),
        }
    }
    (!parts.is_empty()).then(|| parts.join("/"))
}

/// Decide what a link of the markdown file `base_file` does.
pub fn resolve_link(base_file: &str, href: &str) -> LinkTarget {
    let href = href.trim();
    if let Some(s) = scheme(href) {
        return match s.to_ascii_lowercase().as_str() {
            "http" | "https" | "mailto" => LinkTarget::External(href.to_owned()),
            _ => LinkTarget::Invalid,
        };
    }
    if href.starts_with("//") || href.is_empty() {
        return LinkTarget::Invalid;
    }
    let (path, anchor) = match href.split_once('#') {
        Some((p, a)) => (p, percent_decode(a).map(|a| a.to_lowercase())),
        None => (href, None),
    };
    let path = path.split_once('?').map_or(path, |(p, _)| p);
    if path.is_empty() {
        return match anchor {
            Some(a) => LinkTarget::Anchor(a),
            None => LinkTarget::Invalid,
        };
    }
    let Some(decoded) = percent_decode(path) else {
        return LinkTarget::Invalid;
    };
    match resolve_path(base_file, &decoded) {
        Some(path) => LinkTarget::File { path, anchor },
        None => LinkTarget::Invalid,
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn para(doc: &Document, i: usize) -> &Inline {
        match &doc.blocks[i] {
            Block::Paragraph(p) => p,
            other => panic!("not a paragraph: {other:?}"),
        }
    }

    #[test]
    fn headings_paragraphs_and_rules() {
        let doc = parse("# Title\n\nHello world.\n\n---\n\n###### Small\n");
        assert!(matches!(&doc.blocks[0], Block::Heading { level: 1, slug, .. } if slug == "title"));
        assert_eq!(para(&doc, 1).text, "Hello world.");
        assert_eq!(doc.blocks[2], Block::Rule);
        assert!(matches!(&doc.blocks[3], Block::Heading { level: 6, .. }));
        assert_eq!(doc.texts, vec!["Title", "Hello world.", "Small"]);
    }

    #[test]
    fn inline_styles() {
        let doc = parse("a **b** *c* ~~d~~ `e` [f](g.md)");
        let p = para(&doc, 0);
        assert_eq!(p.text, "a b c d e f");
        let styles: Vec<_> = p
            .spans
            .iter()
            .map(|s| (&p.text[s.range.clone()], &s.style))
            .collect();
        assert!(styles.contains(&("b", &Style::Bold)));
        assert!(styles.contains(&("c", &Style::Italic)));
        assert!(styles.contains(&("d", &Style::Strike)));
        assert!(styles.contains(&("e", &Style::Code)));
        assert!(styles.contains(&("f", &Style::Link("g.md".into()))));
    }

    #[test]
    fn bare_and_angle_autolinks() {
        let doc = parse("See https://a.test/x, and <https://b.test>.");
        let p = para(&doc, 0);
        let links: Vec<_> = p
            .spans
            .iter()
            .filter_map(|s| match &s.style {
                Style::Link(u) => Some((&p.text[s.range.clone()], u.as_str())),
                _ => None,
            })
            .collect();
        assert_eq!(
            links,
            vec![
                ("https://a.test/x", "https://a.test/x"),
                ("https://b.test", "https://b.test")
            ]
        );
    }

    #[test]
    fn fenced_and_indented_code() {
        let doc = parse("```rust\nfn a() {}\n```\n\n    indented\n    two\n");
        assert_eq!(
            doc.blocks[0],
            Block::Code {
                ix: 0,
                lang: Some("rust".into()),
                text: "fn a() {}".into()
            }
        );
        assert_eq!(
            doc.blocks[1],
            Block::Code {
                ix: 1,
                lang: None,
                text: "indented\ntwo".into()
            }
        );
    }

    #[test]
    fn block_quote_with_paragraphs() {
        let doc = parse("> one\n>\n> two\n");
        let Block::Quote(inner) = &doc.blocks[0] else {
            panic!()
        };
        assert_eq!(inner.len(), 2);
    }

    #[test]
    fn nested_lists() {
        let doc = parse("- a\n  - b\n  - c\n- d\n\n3. x\n4. y\n");
        let Block::List { start: None, items } = &doc.blocks[0] else {
            panic!()
        };
        assert_eq!(items.len(), 2);
        assert_eq!(items[0].blocks.len(), 2);
        let Block::List { items: inner, .. } = &items[0].blocks[1] else {
            panic!()
        };
        assert_eq!(inner.len(), 2);
        assert!(
            matches!(&doc.blocks[1], Block::List { start: Some(3), items } if items.len() == 2)
        );
        assert_eq!(doc.texts, vec!["a", "b", "c", "d", "x", "y"]);
    }

    #[test]
    fn task_lists() {
        let doc = parse("- [x] done\n- [ ] open\n- plain\n");
        let Block::List { items, .. } = &doc.blocks[0] else {
            panic!()
        };
        assert_eq!(items[0].task, Some(true));
        assert_eq!(items[1].task, Some(false));
        assert_eq!(items[2].task, None);
    }

    #[test]
    fn table_with_alignment() {
        let doc = parse("| a | b | c |\n|:--|:-:|--:|\n| 1 | 2 | 3 |\n| 4 | 5 | 6 |\n");
        let Block::Table { align, head, rows } = &doc.blocks[0] else {
            panic!()
        };
        assert_eq!(align, &vec![Align::Left, Align::Center, Align::Right]);
        assert_eq!(
            head.iter().map(|c| c.text.as_str()).collect::<Vec<_>>(),
            ["a", "b", "c"]
        );
        assert_eq!(rows.len(), 2);
        assert_eq!(rows[1][2].text, "6");
        assert_eq!(doc.texts.len(), 9);
    }

    #[test]
    fn image_block_and_inline_image() {
        let doc = parse("![logo](img/a.png)\n\ntext ![small](b.png) end\n");
        assert_eq!(
            doc.blocks[0],
            Block::Image {
                src: "img/a.png".into(),
                alt: "logo".into()
            }
        );
        let p = para(&doc, 1);
        assert_eq!(p.text, "text small end");
    }

    #[test]
    fn image_alt_keeps_inline_code() {
        let doc = parse("![the `logo`](a.png)\n");
        assert_eq!(
            doc.blocks[0],
            Block::Image {
                src: "a.png".into(),
                alt: "the logo".into()
            }
        );
    }

    #[test]
    fn slugs_are_unique_and_github_like() {
        let doc = parse("# Hello, World!\n\n## Hello, World!\n\n## A_b c-d\n");
        let slugs: Vec<_> = doc.anchors.iter().map(|(s, _)| s.as_str()).collect();
        assert_eq!(slugs, ["hello-world", "hello-world-1", "a_b-c-d"]);
        assert_eq!(doc.anchor("Hello-World"), Some(0));
        assert_eq!(doc.anchor("hello-world-1"), Some(1));
        assert_eq!(doc.anchor("nope"), None);
    }

    #[test]
    fn markdown_extensions() {
        assert!(is_markdown_path("README.md"));
        assert!(is_markdown_path("docs/a.MARKDOWN"));
        assert!(is_markdown_path("x.mdx"));
        assert!(!is_markdown_path("a.rs"));
        assert!(!is_markdown_path(".md"));
        assert!(!is_markdown_path("md"));
    }

    #[test]
    fn link_resolution() {
        let r = |h| resolve_link("docs/guide/a.md", h);
        assert_eq!(
            r("https://x.test/a"),
            LinkTarget::External("https://x.test/a".into())
        );
        assert_eq!(
            r("mailto:a@b.test"),
            LinkTarget::External("mailto:a@b.test".into())
        );
        assert_eq!(r("javascript:alert(1)"), LinkTarget::Invalid);
        assert_eq!(r("#My-Head"), LinkTarget::Anchor("my-head".into()));
        assert_eq!(
            r("b.md"),
            LinkTarget::File {
                path: "docs/guide/b.md".into(),
                anchor: None
            }
        );
        assert_eq!(
            r("../c.md#top"),
            LinkTarget::File {
                path: "docs/c.md".into(),
                anchor: Some("top".into())
            }
        );
        assert_eq!(
            r("/src/main.rs"),
            LinkTarget::File {
                path: "src/main.rs".into(),
                anchor: None
            }
        );
        assert_eq!(
            r("My%20File.md?x=1"),
            LinkTarget::File {
                path: "docs/guide/My File.md".into(),
                anchor: None
            }
        );
        assert_eq!(r("../../../x.md"), LinkTarget::Invalid);
        assert_eq!(r("../../.git/config"), LinkTarget::Invalid);
        assert_eq!(r("//evil.test/x"), LinkTarget::Invalid);
        assert_eq!(r("%ff.md"), LinkTarget::Invalid);
        assert_eq!(
            resolve_link("README.md", "src/a.rs"),
            LinkTarget::File {
                path: "src/a.rs".into(),
                anchor: None
            }
        );
    }

    #[test]
    fn large_file_parses_fast() {
        let src = "# Head\n\nSome *text* with `code` and [a link](x.md).\n\n- item\n- item\n\n"
            .repeat(15_000);
        assert!(src.len() > 900_000);
        let start = std::time::Instant::now();
        let doc = parse(&src);
        assert!(doc.blocks.len() > 30_000);
        assert!(start.elapsed().as_secs() < 5);
    }
}
