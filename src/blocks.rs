use gtk4::{self as gtk, glib, pango, prelude::*};
use pulldown_cmark::{Alignment, CodeBlockKind, Event, Tag, TagEnd};
use sourceview5::prelude::BufferExt;

pub enum Block {
    Table(Vec<Alignment>, Vec<Vec<String>>),
    Code(String, String),
}

fn escape(s: &str) -> String {
    glib::markup_escape_text(s).to_string()
}

pub fn table<'a>(align: Vec<Alignment>, events: &mut impl Iterator<Item = Event<'a>>) -> Block {
    let mut rows = Vec::new();
    let mut linked = false;
    let mut row = Vec::new();
    let mut cell = String::new();
    for e in events {
        match e {
            Event::End(TagEnd::Table) => break,
            Event::End(TagEnd::TableHead | TagEnd::TableRow) => rows.push(std::mem::take(&mut row)),
            Event::End(TagEnd::TableCell) => row.push(std::mem::take(&mut cell)),
            Event::Start(Tag::Strong) => cell.push_str("<b>"),
            Event::End(TagEnd::Strong) => cell.push_str("</b>"),
            Event::Start(Tag::Emphasis) => cell.push_str("<i>"),
            Event::End(TagEnd::Emphasis) => cell.push_str("</i>"),
            Event::Start(Tag::Strikethrough) => cell.push_str("<s>"),
            Event::End(TagEnd::Strikethrough) => cell.push_str("</s>"),
            Event::Start(Tag::Link { dest_url, .. }) => {
                linked = true;
                cell.push_str(&format!("<a href=\"{}\">", escape(&dest_url)))
            }
            Event::End(TagEnd::Link) => {
                linked = false;
                cell.push_str("</a>")
            }
            Event::Text(t) if !linked => crate::render::web_spans(&t, |part, url| {
                if let Some(url) = url {
                    cell.push_str(&format!(
                        "<a href=\"{}\">{}</a>",
                        escape(&url),
                        escape(part)
                    ))
                } else {
                    cell.push_str(&escape(part))
                }
            }),
            Event::Text(t) => cell.push_str(&escape(&t)),
            Event::InlineHtml(t) if matches!(t.as_ref(), "<br>" | "<br/>" | "<br />") => {
                cell.push('\n')
            }
            Event::InlineHtml(t) => cell.push_str(&escape(&t)),
            Event::Code(t) => cell.push_str(&format!("<tt>{}</tt>", escape(&t))),
            _ => {}
        }
    }
    Block::Table(align, rows)
}
pub fn code<'a>(kind: CodeBlockKind, events: &mut impl Iterator<Item = Event<'a>>) -> Block {
    let lang = match kind {
        CodeBlockKind::Fenced(s) => s.split_whitespace().next().unwrap_or("").to_lowercase(),
        _ => String::new(),
    };
    let mut text = String::new();
    for e in events {
        match e {
            Event::End(TagEnd::CodeBlock) => break,
            Event::Text(t) => text.push_str(&t),
            _ => {}
        }
    }
    if text.ends_with('\n') {
        text.pop();
    }
    Block::Code(lang, text)
}

fn highlight(label: &gtk::Label, lang: &str, text: &str) {
    label.set_text(text);
    if lang.is_empty() || text.len() > 128 * 1024 {
        return;
    }
    let id = match lang {
        "sh" | "shell" | "zsh" | "console" => "bash",
        "py" | "python3" => "python",
        "js" => "javascript",
        "ts" => "typescript",
        "rs" => "rust",
        "c++" => "cpp",
        "yml" => "yaml",
        "md" => "markdown",
        _ => lang,
    };
    let Some(language) = sourceview5::LanguageManager::default().language(id) else {
        return;
    };
    let buf = sourceview5::Buffer::with_language(&language);
    buf.set_style_scheme(
        sourceview5::StyleSchemeManager::default()
            .scheme("Adwaita-dark")
            .as_ref(),
    );
    buf.set_highlight_matching_brackets(false);
    buf.set_text(text);
    buf.ensure_highlight(&buf.start_iter(), &buf.end_iter());
    let attrs = pango::AttrList::new();
    let mut it = buf.start_iter();
    let mut pos = 0;
    while !it.is_end() {
        let start = it;
        it.forward_to_tag_toggle(None::<&gtk::TextTag>);
        let end = pos + buf.text(&start, &it, true).len() as u32;
        if let Some(c) = start
            .tags()
            .iter()
            .rev()
            .find_map(|tag| tag.foreground_rgba())
        {
            let channel = |v: f32| (v * 65535.) as u16;
            let mut attr = pango::AttrColor::new_foreground(
                channel(c.red()),
                channel(c.green()),
                channel(c.blue()),
            );
            attr.set_start_index(pos);
            attr.set_end_index(end);
            attrs.insert(attr);
        }
        pos = end;
    }
    label.set_attributes(Some(&attrs));
}

pub struct Panel {
    widget: gtk::Widget,
    columns: i32,
    pub(crate) labels: Vec<gtk::Label>,
}
fn label() -> gtk::Label {
    gtk::Label::builder()
        .selectable(true)
        .wrap(true)
        .wrap_mode(pango::WrapMode::WordChar)
        .max_width_chars(1)
        .xalign(0.)
        .build()
}
impl Panel {
    fn new(block: Block, app: &std::rc::Weak<crate::App>) -> Self {
        match block {
            Block::Code(lang, text) => {
                let l = label();
                l.add_css_class("snippet");
                highlight(&l, &lang, &text);
                Self {
                    widget: l.clone().upcast(),
                    columns: 0,
                    labels: vec![l],
                }
            }
            Block::Table(align, rows) => {
                let grid = gtk::Grid::builder()
                    .column_homogeneous(true)
                    .column_spacing(1)
                    .row_spacing(1)
                    .build();
                grid.add_css_class("table");
                let mut labels = Vec::new();
                for (y, row) in rows.iter().enumerate() {
                    for (x, markup) in row.iter().enumerate() {
                        let l = label();
                        l.set_markup(markup);
                        l.set_xalign(match align[x] {
                            Alignment::Right => 1.,
                            Alignment::Center => 0.5,
                            Alignment::None if y == 0 => 0.5,
                            _ => 0.,
                        });
                        l.add_css_class(if y == 0 {
                            "heading"
                        } else if y % 2 == 1 {
                            "odd"
                        } else {
                            "even"
                        });
                        let app = app.clone();
                        l.connect_activate_link(move |_, url| {
                            if let Some(app) = app.upgrade() {
                                app.follow(url)
                            }
                            glib::Propagation::Stop
                        });
                        grid.attach(&l, x as i32, y as i32, 1, 1);
                        labels.push(l);
                    }
                }
                Self {
                    widget: gtk::ScrolledWindow::builder()
                        .child(&grid)
                        .propagate_natural_height(true)
                        .vscrollbar_policy(gtk::PolicyType::Never)
                        .hscrollbar_policy(gtk::PolicyType::Automatic)
                        .build()
                        .upcast(),
                    columns: align.len() as i32,
                    labels,
                }
            }
        }
    }
    pub fn resize(&self, width: i32) {
        let w = width - 2;
        let col = if self.columns == 0 {
            w - 32
        } else {
            {
                self.widget.set_width_request(w);
                ((w - 2 - self.columns + 1) / self.columns - 24).max(80)
            }
        };
        for l in &self.labels {
            let layout = l.layout().copy();
            layout.set_width(col.max(12) * pango::SCALE);
            layout.set_wrap(pango::WrapMode::WordChar);
            l.set_size_request(
                col.max(12) + if self.columns == 0 { 32 } else { 24 },
                layout.pixel_size().1 + if self.columns == 0 { 28 } else { 16 },
            );
        }
    }
}

// Keep a lightweight row in the text buffer for off-screen blocks. Its
// estimated height reserves scroll space until the actual widget is needed.
pub struct Slot {
    pub offset: i32,
    host: gtk::Box,
    block: std::cell::RefCell<Option<Block>>,
    panel: std::cell::OnceCell<Panel>,
    measured: std::cell::Cell<(i32, i32)>,
    pub cells: usize,
}
impl Slot {
    pub fn new(
        offset: i32,
        block: Block,
        view: &gtk::TextView,
        anchor: &gtk::TextChildAnchor,
    ) -> Self {
        let (cells, height) = match &block {
            Block::Code(_, text) => (1, 28 + text.lines().count().max(1) as i32 * 19),
            Block::Table(_, rows) => (rows.iter().map(Vec::len).sum(), rows.len() as i32 * 39),
        };
        let host = gtk::Box::new(gtk::Orientation::Vertical, 0);
        host.set_height_request(height);
        view.add_child_at_anchor(&host, anchor);
        Self {
            offset,
            host,
            block: std::cell::RefCell::new(Some(block)),
            panel: Default::default(),
            measured: Default::default(),
            cells,
        }
    }

    pub fn get(&self, app: &crate::App) -> &Panel {
        let panel = self.panel.get_or_init(|| {
            let p = Panel::new(self.block.take().expect("unbuilt block"), &app.weak);
            self.host.set_height_request(-1);
            self.host.append(&p.widget);
            p
        });
        let key = (app.column_width.get(), app.zoom.percent.get());
        if key.0 > 0 && self.measured.replace(key) != key {
            panel.resize(key.0)
        }
        panel
    }

    // Search the unmounted source without creating an entire grid of labels.
    pub fn each_text(&self, scratch: &gtk::Label, mut visit: impl FnMut(usize, &str)) {
        if let Some(panel) = self.panel.get() {
            for (i, label) in panel.labels.iter().enumerate() {
                visit(i, &label.text())
            }
            return;
        }
        match self.block.borrow().as_ref() {
            Some(Block::Code(_, text)) => visit(0, text),
            Some(Block::Table(_, rows)) => {
                for (i, markup) in rows.iter().flatten().enumerate() {
                    if markup.contains(['<', '&']) {
                        scratch.set_markup(markup);
                        visit(i, &scratch.text());
                    } else {
                        visit(i, markup)
                    }
                }
            }
            None => {}
        }
    }
    #[cfg(test)]
    pub fn built(&self) -> bool {
        self.panel.get().is_some()
    }
}
