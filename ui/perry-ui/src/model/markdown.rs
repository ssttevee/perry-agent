//! A small markdown subset: paragraphs, headings, bullet and numbered items, fenced code,
//! inline code, bold text and links. Text that streams in can end inside a fence. The parser
//! then shows the open fence as code.

use std::ops::Range;

#[derive(Debug, Clone, PartialEq)]
pub enum SpanStyle {
    Code,
    Bold,
    Link(String),
}

#[derive(Debug, Clone, PartialEq)]
pub struct Span {
    /// Byte range in [`Inline::text`].
    pub range: Range<usize>,
    pub style: SpanStyle,
}

/// Text with the markers removed, and the styled ranges in it.
#[derive(Debug, Clone, PartialEq, Default)]
pub struct Inline {
    pub text: String,
    pub spans: Vec<Span>,
}

#[derive(Debug, Clone, PartialEq)]
pub enum Block {
    Paragraph(Inline),
    Heading {
        level: u8,
        inline: Inline,
    },
    /// A bullet or numbered item. `marker` is the text to show before it.
    Item {
        marker: String,
        inline: Inline,
    },
    Code {
        lang: Option<String>,
        text: String,
    },
}

impl Block {
    /// The plain text that the user can select in this block.
    pub fn plain(&self) -> &str {
        match self {
            Block::Paragraph(i)
            | Block::Heading { inline: i, .. }
            | Block::Item { inline: i, .. } => &i.text,
            Block::Code { text, .. } => text,
        }
    }
}

pub fn parse(src: &str) -> Vec<Block> {
    let mut blocks = Vec::new();
    let mut para: Vec<&str> = Vec::new();
    let mut lines = src.lines();
    fn flush(para: &mut Vec<&str>, blocks: &mut Vec<Block>) {
        if !para.is_empty() {
            blocks.push(Block::Paragraph(parse_inline(&para.join("\n"))));
            para.clear();
        }
    }
    while let Some(line) = lines.next() {
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            flush(&mut para, &mut blocks);
            let lang = rest.trim();
            let mut code: Vec<&str> = Vec::new();
            for l in lines.by_ref() {
                if l.trim_start().starts_with("```") {
                    break;
                }
                code.push(l);
            }
            blocks.push(Block::Code {
                lang: (!lang.is_empty()).then(|| lang.to_owned()),
                text: code.join("\n"),
            });
        } else if trimmed.is_empty() {
            flush(&mut para, &mut blocks);
        } else if let Some((level, rest)) = heading(trimmed) {
            flush(&mut para, &mut blocks);
            blocks.push(Block::Heading {
                level,
                inline: parse_inline(rest),
            });
        } else if let Some((marker, rest)) = item(trimmed) {
            flush(&mut para, &mut blocks);
            blocks.push(Block::Item {
                marker,
                inline: parse_inline(rest),
            });
        } else {
            para.push(line);
        }
    }
    flush(&mut para, &mut blocks);
    blocks
}

fn heading(line: &str) -> Option<(u8, &str)> {
    let n = line.chars().take_while(|c| *c == '#').count();
    if (1..=6).contains(&n) {
        line[n..].strip_prefix(' ').map(|r| (n as u8, r.trim()))
    } else {
        None
    }
}

fn item(line: &str) -> Option<(String, &str)> {
    for p in ["- ", "* ", "+ "] {
        if let Some(rest) = line.strip_prefix(p) {
            return Some(("• ".to_owned(), rest));
        }
    }
    let digits = line.chars().take_while(char::is_ascii_digit).count();
    if (1..=9).contains(&digits)
        && let Some(rest) = line[digits..].strip_prefix(". ")
    {
        return Some((format!("{}. ", &line[..digits]), rest));
    }
    None
}

pub fn parse_inline(src: &str) -> Inline {
    let mut out = Inline::default();
    let mut i = 0;
    while i < src.len() {
        let rest = &src[i..];
        let next = rest.find(['`', '*', '[']).unwrap_or(rest.len());
        out.text.push_str(&rest[..next]);
        i += next;
        if i >= src.len() {
            break;
        }
        let rest = &src[i..];
        let mut done = false;
        if let Some(body) = rest.strip_prefix('`') {
            if let Some(end) = body.find('`').filter(|e| *e > 0) {
                push_span(&mut out, &body[..end], SpanStyle::Code);
                i += end + 2;
                done = true;
            }
        } else if let Some(body) = rest.strip_prefix("**") {
            if let Some(end) = body.find("**").filter(|e| *e > 0) {
                push_span(&mut out, &body[..end], SpanStyle::Bold);
                i += end + 4;
                done = true;
            }
        } else if let Some(body) = rest.strip_prefix('[')
            && let Some(close) = body.find("](")
            && let Some(end) = body[close + 2..].find(')')
        {
            let label = &body[..close];
            let url = &body[close + 2..close + 2 + end];
            if !label.is_empty() && !label.contains('\n') && !url.is_empty() {
                push_span(&mut out, label, SpanStyle::Link(url.to_owned()));
                i += close + end + 4;
                done = true;
            }
        }
        if !done {
            // The marker is plain text.
            let ch = rest.chars().next().unwrap();
            out.text.push(ch);
            i += ch.len_utf8();
        }
    }
    out
}

fn push_span(out: &mut Inline, text: &str, style: SpanStyle) {
    let start = out.text.len();
    out.text.push_str(text);
    out.spans.push(Span {
        range: start..out.text.len(),
        style,
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn blocks() {
        let b = parse(
            "# Title\n\nSome **bold** and `code`.\nSecond line.\n\n- one\n- two\n3. three\n\n```rust\nfn main() {}\n\nlet x = 1;\n```\nafter",
        );
        assert_eq!(b.len(), 7);
        assert!(matches!(&b[0], Block::Heading { level: 1, inline } if inline.text == "Title"));
        let Block::Paragraph(p) = &b[1] else { panic!() };
        assert_eq!(p.text, "Some bold and code.\nSecond line.");
        assert_eq!(
            p.spans[0],
            Span {
                range: 5..9,
                style: SpanStyle::Bold
            }
        );
        assert_eq!(&p.text[p.spans[1].range.clone()], "code");
        assert!(
            matches!(&b[2], Block::Item { marker, inline } if marker == "• " && inline.text == "one")
        );
        assert!(matches!(&b[4], Block::Item { marker, .. } if marker == "3. "));
        assert_eq!(
            b[5],
            Block::Code {
                lang: Some("rust".into()),
                text: "fn main() {}\n\nlet x = 1;".into()
            }
        );
        assert_eq!(b[6].plain(), "after");
    }

    #[test]
    fn an_open_fence_is_code_while_streaming() {
        let b = parse("text\n```py\nprint(1)\nprint(");
        assert_eq!(b.len(), 2);
        assert_eq!(
            b[1],
            Block::Code {
                lang: Some("py".into()),
                text: "print(1)\nprint(".into()
            }
        );
    }

    #[test]
    fn inline_markers_without_a_pair_stay_text() {
        for s in ["a * b", "2 ** 3", "a ` b", "[x] (y)", "[x](", "**", "``"] {
            let i = parse_inline(s);
            assert_eq!(i.text, s, "{s}");
            assert!(i.spans.is_empty(), "{s}");
        }
    }

    #[test]
    fn links_and_unicode() {
        let i = parse_inline("日本 [site](http://x.test/a) 😀 `é`");
        assert_eq!(i.text, "日本 site 😀 é");
        assert_eq!(i.spans[0].style, SpanStyle::Link("http://x.test/a".into()));
        assert_eq!(&i.text[i.spans[0].range.clone()], "site");
        assert_eq!(&i.text[i.spans[1].range.clone()], "é");
    }

    #[test]
    fn empty_input_has_no_blocks() {
        assert!(parse("").is_empty());
        assert!(parse("\n\n").is_empty());
    }
}
