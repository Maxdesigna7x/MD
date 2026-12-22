use crate::{App, Mode, icons::button};
use gtk4::{self as gtk, pango, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
};

struct Hit {
    offset: i32,
    end: i32,
    label: Option<(usize, usize, u32, u32)>,
}

pub struct Find {
    pub bar: gtk::Box,
    pub input: gtk::Entry,
    count: gtk::Label,
    prev: gtk::Button,
    next: gtk::Button,
    close: gtk::Button,
    hits: RefCell<Vec<Hit>>,
    index: Cell<usize>,
    marked: RefCell<Option<(gtk::Label, Option<pango::AttrList>)>>,
}

fn matches(buf: &gtk::TextBuffer, q: &str, mut add: impl FnMut(i32, i32)) {
    let mut it = buf.start_iter();
    while let Some((a, b)) = it.forward_search(q, gtk::TextSearchFlags::CASE_INSENSITIVE, None) {
        if b.offset() <= it.offset() {
            break;
        }
        add(a.offset(), b.offset());
        it = b;
    }
}

impl Find {
    pub fn new() -> Self {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 5);
        bar.add_css_class("find");
        bar.set_visible(false);
        let input = gtk::Entry::builder()
            .placeholder_text("Buscar en el documento")
            .hexpand(true)
            .build();
        let count = gtk::Label::new(None);
        let prev = button("prev", "Anterior (Mayús+Enter)");
        let next = button("next", "Siguiente (Enter)");
        let close = button("close", "Cerrar búsqueda (Esc)");
        bar.append(&input);
        bar.append(&count);
        for b in [&prev, &next, &close] {
            bar.append(b)
        }
        Self {
            bar,
            input,
            count,
            prev,
            next,
            close,
            hits: Default::default(),
            index: Cell::new(0),
            marked: Default::default(),
        }
    }
    pub fn connect(&self, app: &Rc<App>) {
        for v in [&app.editor, &app.reader] {
            v.buffer().tag_table().add(
                &gtk::TextTag::builder()
                    .name("found")
                    .background("#805018")
                    .foreground("#ffffff")
                    .build(),
            );
        }
        let a = app.clone();
        self.input.connect_changed(move |_| a.search(true));
        let a = app.clone();
        self.prev.connect_clicked(move |_| a.step(-1));
        let a = app.clone();
        self.next.connect_clicked(move |_| a.step(1));
        let a = app.clone();
        self.close.connect_clicked(move |_| a.hide_find());
    }
    pub fn visible(&self) -> bool {
        self.bar.property("visible")
    }
}

impl App {
    pub fn show_find(&self) {
        self.find.bar.set_visible(true);
        self.find.input.grab_focus();
        self.find.input.select_region(0, -1);
        self.search(true);
    }
    pub fn hide_find(&self) {
        self.clear_mark();
        self.find.hits.borrow_mut().clear();
        self.find.bar.set_visible(false);
        self.search_view().grab_focus();
    }
    fn search_view(&self) -> &gtk::TextView {
        if self.mode.get() == Mode::Edit {
            &self.editor
        } else {
            &self.reader
        }
    }
    fn clear_mark(&self) {
        if let Some((l, attrs)) = self.find.marked.take() {
            l.set_attributes(attrs.as_ref());
            if l.uses_markup() {
                let markup = l.label();
                l.set_text("");
                l.set_markup(&markup);
            }
        }
        for v in [&self.editor, &self.reader] {
            let b = v.buffer();
            b.remove_tag_by_name("found", &b.start_iter(), &b.end_iter());
        }
    }
    pub fn search(&self, reset: bool) {
        let f = &self.find;
        if !f.visible() {
            return;
        }
        self.clear_mark();
        let q = f.input.text();
        let mut hits = vec![];
        if !q.is_empty() {
            let buf = self.search_view().buffer();
            matches(&buf, &q, |offset, end| {
                hits.push(Hit {
                    offset,
                    end,
                    label: None,
                })
            });
            if self.mode.get() != Mode::Edit && !self.panels.borrow().is_empty() {
                // Each embedded cell has its own text. GTK counts characters,
                // while Pango attributes use UTF-8 byte offsets.
                let scratch = gtk::TextBuffer::new(None);
                let plain = gtk::Label::new(None);
                for (slot, panel) in self.panels.borrow().iter().enumerate() {
                    panel.each_text(&plain, |cell, text| {
                        scratch.set_text(text);
                        let offsets: Vec<_> = text
                            .char_indices()
                            .map(|(i, _)| i as u32)
                            .chain([text.len() as u32])
                            .collect();
                        matches(&scratch, &q, |a, b| {
                            hits.push(Hit {
                                offset: panel.offset,
                                end: panel.offset + 1,
                                label: Some((slot, cell, offsets[a as usize], offsets[b as usize])),
                            })
                        });
                    });
                }
                hits.sort_by_key(|hit| hit.offset);
            }
        }
        let n = hits.len();
        f.hits.replace(hits);
        f.prev.set_sensitive(n > 1);
        f.next.set_sensitive(n > 1);
        f.index.set(if reset {
            0
        } else {
            f.index.get().min(n.saturating_sub(1))
        });
        if n == 0 {
            f.count
                .set_text(if q.is_empty() { "" } else { "Sin resultados" })
        } else {
            self.highlight(reset)
        }
    }
    pub fn step(&self, delta: i32) {
        let f = &self.find;
        let n = f.hits.borrow().len() as i32;
        if n == 0 {
            return;
        }
        self.clear_mark();
        f.index
            .set((f.index.get() as i32 + delta).rem_euclid(n) as usize);
        self.highlight(true)
    }
    fn highlight(&self, scroll: bool) {
        let f = &self.find;
        let hits = f.hits.borrow();
        let i = f.index.get();
        let hit = &hits[i];
        f.count.set_text(&format!("{} de {}", i + 1, hits.len()));
        let v = self.search_view();
        let b = v.buffer();
        let mut start = b.iter_at_offset(hit.offset);
        if let Some((slot, cell, a, z)) = &hit.label {
            let l = self.panels.borrow()[*slot].get(self).labels[*cell].clone();
            let original = l.attributes();
            let attrs = original.as_ref().and_then(|x| x.copy()).unwrap_or_default();
            let mut bg = pango::AttrColor::new_background(0x8080, 0x5050, 0x1818);
            bg.set_start_index(*a);
            bg.set_end_index(*z);
            attrs.change(bg);
            let mut fg = pango::AttrColor::new_foreground(65535, 65535, 65535);
            fg.set_start_index(*a);
            fg.set_end_index(*z);
            attrs.change(fg);
            f.marked.replace(Some((l.clone(), original)));
            l.set_attributes(Some(&attrs));
            if scroll
                && l.height() > 0
                && let Some(rect) = l.compute_bounds(v)
            {
                let y = l.layout().index_to_pos(*a as i32).y() / pango::SCALE;
                let adj = self.right.vadjustment();
                adj.set_value(adj.value() + rect.y() as f64 + y as f64 - adj.page_size() * 0.4);
                if let Some(sw) = l
                    .ancestor(gtk::ScrolledWindow::static_type())
                    .and_downcast::<gtk::ScrolledWindow>()
                    && sw != self.right
                    && let Some(r) = l.compute_bounds(&sw)
                {
                    let h = sw.hadjustment();
                    h.set_value(h.value() + r.x() as f64 + (r.width() as f64 - h.page_size()) / 2.);
                }
                return;
            }
        } else {
            b.apply_tag_by_name("found", &start, &b.iter_at_offset(hit.end));
        }
        if scroll {
            v.scroll_to_iter(&mut start, 0., true, 0., 0.4);
        }
    }
}
#[cfg(test)]
pub fn check(a: &App) {
    a.show_find();
    a.find.input.set_text("CAFÉ");
    assert_eq!(a.find.count.text(), "1 de 3");
    a.step(1);
    assert_eq!(a.find.count.text(), "2 de 3");
    assert!(a.find.marked.borrow().is_some());
    a.step(1);
    assert_eq!(a.find.count.text(), "3 de 3");
    a.step(1);
    assert_eq!(a.find.count.text(), "1 de 3");
    a.step(-1);
    assert_eq!(a.find.count.text(), "3 de 3");
    a.mode(Mode::Edit);
    assert_eq!(a.find.count.text(), "3 de 3");
    a.find.input.set_text("ausente");
    assert_eq!(a.find.count.text(), "Sin resultados");
    a.hide_find();
    assert!(!a.find.visible());
}
