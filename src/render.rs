use gtk4::{self as gtk, TextTag, prelude::*};
use pulldown_cmark::{Event, Options, Parser, Tag, TagEnd};

#[derive(Default)]
struct Page {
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

fn parse(source: &str) -> Page {
    let mut p = Page::default();
    let mut stack = Vec::new();
    let mut lists = Vec::new();
    let mut cell = 0;
    let options =
        Options::ENABLE_STRIKETHROUGH | Options::ENABLE_TABLES | Options::ENABLE_TASKLISTS;
    for event in Parser::new_ext(source, options) {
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
                    Tag::CodeBlock(_) => {
                        p.line();
                        "block"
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
                    Tag::Table(_) => {
                        p.line();
                        "table"
                    }
                    Tag::TableHead => {
                        cell = 0;
                        "head"
                    }
                    Tag::TableRow => {
                        cell = 0;
                        ""
                    }
                    Tag::TableCell => {
                        if cell > 0 {
                            p.push("\t")
                        }
                        cell += 1;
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
            Event::Text(t) => p.push(&t),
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
        tag("table").family("Adwaita Mono,monospace").scale(0.91),
        tag("head").weight(700).paragraph_background("#262626"),
        tag("quote")
            .foreground("#b9b9b9")
            .style(gtk::pango::Style::Italic),
        tag("muted").foreground("#a5a5a5"),
        tag("bold").weight(700).foreground("#ffffff"),
        tag("italic").style(gtk::pango::Style::Italic),
        tag("strike").strikethrough(true),
        tag("link")
            .foreground("#ededed")
            .underline(gtk::pango::Underline::Single),
        tag("block")
            .family("Adwaita Mono,monospace")
            .scale(0.9)
            .paragraph_background("#232323")
            .pixels_below_lines(5)
            .pixels_above_lines(5),
        tag("code")
            .family("Adwaita Mono,monospace")
            .scale(0.9)
            .background("#303030"),
    ] {
        table.add(&t.build());
    }
}

pub type Links = Vec<(i32, i32, String)>;
pub fn render(buf: &gtk::TextBuffer, source: &str) -> (Links, Vec<(i32, String)>) {
    let p = parse(source);
    buf.set_text(&p.text);
    for (a, b, name) in p.spans {
        buf.apply_tag_by_name(name, &buf.iter_at_offset(a), &buf.iter_at_offset(b));
    }
    (p.links, p.images)
}

#[cfg(test)]
mod tests {
    use super::*;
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
    fn code() {
        let p = parse("~~~\n**literal**\n~~~\n\n`a+b`");
        assert_eq!(p.text, "**literal**\na+b\n");
    }
}
