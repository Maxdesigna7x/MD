use crate::App;
use gtk4::{self as gtk, gdk, prelude::*};
use std::cell::Cell;

pub struct Zoom {
    pub bar: gtk::Box,
    pub less: gtk::Button,
    pub reset: gtk::Button,
    pub more: gtk::Button,
    pub percent: Cell<i32>,
    css: gtk::CssProvider,
}
impl Zoom {
    pub fn new() -> Self {
        let bar = gtk::Box::new(gtk::Orientation::Horizontal, 0);
        bar.add_css_class("zoom");
        bar.set_valign(gtk::Align::Center);
        let control = |name: &str, tip: &str| {
            let b = gtk::Button::builder()
                .label(name)
                .tooltip_text(tip)
                .focus_on_click(false)
                .build();
            bar.append(&b);
            b
        };
        let less = control("−", "Reducir texto (Ctrl+−)");
        let reset = control("100%", "Restablecer tamaño (Ctrl+0)");
        reset.add_css_class("percentage");
        let more = control("+", "Ampliar texto (Ctrl++)");
        let css = gtk::CssProvider::new();
        gtk::style_context_add_provider_for_display(
            &gdk::Display::default().unwrap(),
            &css,
            gtk::STYLE_PROVIDER_PRIORITY_APPLICATION + 1,
        );
        Self {
            bar,
            less,
            reset,
            more,
            css,
            percent: Cell::new(100),
        }
    }
}
impl App {
    pub fn zoom_by(&self, delta: i32) {
        let z = &self.zoom;
        let next = if delta == 0 {
            100
        } else {
            (z.percent.get() + delta).clamp(60, 200)
        };
        if z.percent.replace(next) == next {
            return;
        }
        z.less.set_sensitive(next > 60);
        z.more.set_sensitive(next < 200);
        z.reset.set_label(&format!("{next}%"));
        let scale = next as f64 / 100.;
        let tags = self.reader.buffer().tag_table();
        for (name, size) in [("h1", 25.), ("h2", 18.), ("h3", 14.)] {
            if let Some(tag) = tags.lookup(name) {
                tag.set_size_points(size * scale)
            }
        }
        z.css.load_from_data(&format!(
            ".reader {{font-size:{}px;}} .editor,.snippet {{font-size:{}px;}} .table label {{font-size:{}px;}}",
            17.*scale,15.*scale,16.*scale
        ));
        self.resize_panels();
        self.queue_sync();
    }
    pub fn resize_panels(&self) {
        let column = self.column_width.get();
        if column > 0 {
            for panel in self.panels.borrow().iter() {
                panel.resize(column);
            }
        }
    }
}
