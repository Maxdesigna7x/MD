use gtk4::{self as gtk, TextTag, prelude::*};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

#[derive(Default)]
struct Page {
    anchors: crate::scroll::Anchors,
    blocks: Vec<(i32, crate::blocks::Block)>,
    images: Vec<(i32, String)>,
    text: String,
    offset: i32,
    spans: Vec<(i32, i32, &'static str)>,
    links: Vec<(i32, i32, String)>,
}
impl Page {
    fn push(&mut self, s: &str) {
        self.offset += s.chars().count() as i32;
        self.text.push_str(s)
    }
    fn line(&mut self) {
        if !self.text.is_empty() && !self.text.ends_with('\n') {
            self.push("\n")
        }
    }
    fn styled(&mut self, s: &str, name: &'static str) {
        let from = self.offset;
        self.push(s);
        self.spans.push((from, self.offset, name))
    }
}

// Keep surrounding punctuation out of the clickable range, including
// unbalanced closing parentheses such as the one in "(https://example.org)".
pub fn web_spans(text: &str, mut emit: impl FnMut(&str, Option<String>)) {
    if !text.contains('.') && !text.contains("://") {
        emit(text, None);
        return;
    }
    let mut finder = linkify::LinkFinder::new();
    finder
        .kinds(&[linkify::LinkKind::Url])
        .url_must_have_scheme(false);
    for span in finder.spans(text) {
        let part = span.as_str();
        let target = if span.kind().is_none() {
            None
        } else if part.starts_with("www.") {
            Some(format!("https://{part}"))
        } else if part.starts_with("https://") || part.starts_with("http://") {
            Some(part.to_owned())
        } else {
            None
        };
        emit(part, target)
    }
}

fn parse(source: &str) -> Page {
    let mut p = Page::default();
    let mut stack = Vec::new();
    let mut lists = Vec::new();

    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    let mut events = pulldown_cmark::TextMergeWithOffset::new(
        Parser::new_ext(source, options).into_offset_iter(),
    );
    let (mut byte, mut chars) = (0, 0);
    while let Some((event, range)) = events.next() {
        if matches!(
            event,
            Event::Start(
                Tag::Paragraph
                    | Tag::Heading { .. }
                    | Tag::CodeBlock(_)
                    | Tag::Table(_)
                    | Tag::Item
                    | Tag::BlockQuote(_)
            ) | Event::Rule
        ) && range.start >= byte
            && (p.text.is_empty() || p.text.ends_with('\n'))
            && p.anchors.last().is_none_or(|pair| pair[1] < p.offset)
        {
            chars += source[byte..range.start].chars().count() as i32;
            byte = range.start;
            p.anchors.push([chars, p.offset]);
        }
        match event {
            Event::Start(tag) => {
                let mut url = None;
                let style = match tag {
                    Tag::Heading { level, .. } => {
                        p.line();
                        match level as u8 {
                            1 => "h1",
                            2 => "h2",
                            _ => "h3",
                        }
                    }
                    Tag::Strong => "bold",
                    Tag::Emphasis => "italic",
                    Tag::Strikethrough => "strike",
                    Tag::Link { dest_url, .. } => {
                        url = Some(dest_url.into_string());
                        "link"
                    }
                    Tag::Image { dest_url, .. } => {
                        p.images.push((p.offset, dest_url.into_string()));
                        p.push("▧  ");
                        "muted"
                    }
                    Tag::BlockQuote(_) => {
                        p.line();
                        p.push("┃  ");
                        "quote"
                    }
                    Tag::CodeBlock(_) | Tag::Table(_) => {
                        p.line();
                        let mut inner = events.by_ref().map(|(e, _)| e);
                        let block = match tag {
                            Tag::CodeBlock(kind) => crate::blocks::code(kind, &mut inner),
                            Tag::Table(align) => crate::blocks::table(align, &mut inner),
                            _ => unreachable!(),
                        };
                        p.blocks.push((p.offset, block));
                        p.push("\u{fffc}\n");
                        continue;
                    }
                    Tag::List(n) => {
                        p.line();
                        lists.push(n);
                        ""
                    }
                    Tag::Item => {
                        p.line();
                        p.push(&"    ".repeat(lists.len().saturating_sub(1)));
                        if let Some(Some(n)) = lists.last_mut() {
                            p.styled(&format!("{n}.  "), "muted");
                            *n += 1
                        } else {
                            p.styled("•   ", "muted")
                        }
                        ""
                    }
                    _ => "",
                };
                stack.push((p.offset, style, url));
            }
            Event::End(tag) => {
                let (start, style, url) = stack.pop().unwrap();
                let end = p.offset - i32::from(p.text.ends_with('\n'));
                if start < end && !style.is_empty() {
                    p.spans.push((start, end, style))
                }
                if let Some(url) = url {
                    p.links.push((start, end, url))
                }
                match tag {
                    TagEnd::List(_) => {
                        lists.pop();
                        p.line()
                    }
                    TagEnd::Paragraph
                    | TagEnd::Item
                    | TagEnd::Heading(_)
                    | TagEnd::CodeBlock
                    | TagEnd::BlockQuote(_)
                    | TagEnd::TableRow
                    | TagEnd::TableHead => p.line(),
                    _ => {}
                }
            }
            Event::Text(t) if stack.iter().any(|(_, _, url)| url.is_some()) => p.push(&t),
            Event::Text(t) => web_spans(&t, |part, url| {
                let start = p.offset;
                p.push(part);
                if let Some(url) = url {
                    p.spans.push((start, p.offset, "link"));
                    p.links.push((start, p.offset, url));
                }
            }),
            Event::Html(t) | Event::InlineHtml(t) => p.styled(&t, "muted"),
            Event::Code(t) => p.styled(&t, "code"),
            Event::SoftBreak => p.push(" "),
            Event::HardBreak => p.push("\n"),
            Event::Rule => {
                p.line();
                p.styled("━━━━━━━━━━━━━━━━━━━━", "muted");
                p.line()
            }
            Event::TaskListMarker(done) => {
                if p.text.ends_with("•   ") {
                    p.text.truncate(p.text.len() - 6);
                    p.offset -= 4;
                    p.spans.pop();
                }
                p.push(if done { "☑  " } else { "☐  " })
            }
            _ => {}
        }
    }
    p
}

pub fn styles(buf: &gtk::TextBuffer) {
    let table = buf.tag_table();
    let tag = |name| TextTag::builder().name(name);
    for (name, size, pad) in [("h1", 25., 4), ("h2", 18., 16), ("h3", 14., 10)] {
        table.add(
            &tag(name)
                .size_points(size)
                .weight(700)
                .foreground("#fafafa")
                .pixels_above_lines(pad)
                .pixels_below_lines(12)
                .build(),
        );
    }
    for t in [
        tag("quote")
            .foreground("#b9b9b9")
            .style(gtk::pango::Style::Italic),
        tag("muted").foreground("#a5a5a5"),
        tag("bold").weight(700).foreground("#ffffff"),
        tag("italic").style(gtk::pango::Style::Italic),
        tag("strike").strikethrough(true),
        tag("link")
            .foreground("#71bdff")
            .underline(gtk::pango::Underline::Single),
        tag("code")
            .family("Adwaita Mono,monospace")
            .scale(0.9)
            .background("#202022"),
    ] {
        table.add(&t.build());
    }
}

pub type Links = Vec<(i32, i32, String)>;
pub fn render(
    view: &gtk::TextView,
    source: &str,
    app: &std::rc::Weak<crate::App>,
) -> (Links, Vec<(i32, String)>, Vec<crate::blocks::Panel>) {
    let buf = view.buffer();
    let p = parse(source);
    if let Some(a) = app.upgrade() {
        a.sync.anchors.replace(p.anchors);
    }
    buf.set_text(&p.text);
    for (a, b, name) in p.spans {
        buf.apply_tag_by_name(name, &buf.iter_at_offset(a), &buf.iter_at_offset(b));
    }
    let mut panels = Vec::new();
    for (offset, block) in p.blocks {
        let mut start = buf.iter_at_offset(offset);
        let mut end = buf.iter_at_offset(offset + 1);
        buf.delete(&mut start, &mut end);
        let anchor = buf.create_child_anchor(&mut start);
        let panel = crate::blocks::Panel::new(offset, block, app);
        panel.attach(view, &anchor);
        panels.push(panel);
    }
    (p.links, p.images, panels)
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn pasted_urls() {
        let p = parse(
            "Café [1] (https://github.com/ZJU4EmbodiedAI/Cheetah). www.example.org y `https://example.net` [https://a.org](https://b.org)",
        );
        assert_eq!(p.links.len(), 3);
        assert_eq!(p.links[0].2, "https://github.com/ZJU4EmbodiedAI/Cheetah");
        assert_eq!(p.links[0].0, 10);
        assert_eq!(p.links[1].2, "https://www.example.org");
        assert_eq!(p.links[2].2, "https://b.org");
        let p = parse("| Página |\n|---|\n| https://example.org/a_b?q=1&b=2 |");
        let crate::blocks::Block::Table(_, rows) = &p.blocks[0].1 else {
            panic!()
        };
        assert!(
            rows[1][0].contains("href=\"https://example.org/a_b?q=1&amp;b=2\""),
            "{rows:?}"
        );
    }
    #[test]
    fn unicode() {
        let p = parse("# Perú 🌵\n\n**Sí** [ir](https://example.org)");
        assert_eq!(p.text, "Perú 🌵\nSí ir\n");
        assert!(p.spans.contains(&(7, 9, "bold")));
        assert_eq!(p.links[0].0, 10);
    }
    #[test]
    fn lists() {
        let p = parse("- [x] café\n- [ ] té\n\n3. uno\n4. dos");
        assert_eq!(p.text, "☑  café\n☐  té\n3.  uno\n4.  dos\n");
    }
    #[test]
    fn table_and_links() {
        let p = parse("| A | B |\n| --- | ---: |\n| café | **sí** |\n\n[leer](Otro.md)");
        let crate::blocks::Block::Table(align, rows) = &p.blocks[0].1 else {
            panic!()
        };
        assert_eq!(rows[1], ["café", "<b>sí</b>"]);
        assert_eq!(align[1], pulldown_cmark::Alignment::Right);
        assert_eq!(p.links[0].0, 2);
    }
    #[test]
    fn code() {
        let p = parse("~~~\n**literal**\n~~~\n\n`a+b`");
        assert_eq!(p.text, "\u{fffc}\na+b\n");
        assert!(matches!(&p.blocks[0].1,crate::blocks::Block::Code(_,s) if s=="**literal**"));
    }
}
