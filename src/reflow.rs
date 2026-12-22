// GTK already lays out normal paragraphs incrementally. Very long paragraphs
// and embedded grids, however, can cost more than a frame per allocation.
use gtk4::{self as gtk, gdk, glib, prelude::*};
use std::{
    cell::{Cell, RefCell},
    rc::Rc,
    time::Duration,
};

#[derive(Default)]
pub struct Reflow {
    pub heavy: Cell<bool>,
    current: Cell<i32>,
    requested: Cell<i32>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl Reflow {
    pub fn reset(&self) {
        if let Some(id) = self.timer.take() {
            id.remove()
        }
        self.current.set(0);
        self.requested.set(0);
    }

    pub fn wrap(self: &Rc<Self>, pane: &gtk::ScrolledWindow) -> gtk::Overlay {
        let frame = gtk::Overlay::builder()
            .hexpand(true)
            .vexpand(true)
            .overflow(gtk::Overflow::Hidden)
            .build();
        frame.add_overlay(pane);
        pane.bind_property("visible", &frame, "visible")
            .sync_create()
            .build();
        let state = self.clone();
        frame.connect_get_child_position(move |frame, _| {
            let w = frame.width();
            if w <= 0 {
                return None;
            }
            if !state.heavy.get() || state.current.get() == 0 || state.current.get() == w {
                state.reset();
                state.current.set(w);
            } else if state.requested.replace(w) != w {
                if let Some(id) = state.timer.take() {
                    id.remove()
                }
                let weak = frame.downgrade();
                let resize = state.clone();
                state.timer.replace(Some(glib::timeout_add_local_once(
                    Duration::from_millis(95),
                    move || {
                        resize.timer.take();
                        if let Some(frame) = weak.upgrade() {
                            resize.current.set(resize.requested.get());
                            frame.queue_allocate();
                        }
                    },
                )));
            }
            // Keep the existing text layout during a drag. Height, clipping
            // and the position of the reading column still follow the window.
            let width = state.current.get();
            let x = if width > 0 && w >= 977 && width >= 977 {
                (w - width) / 2
            } else {
                0
            };
            Some(gdk::Rectangle::new(x, 0, width, frame.height()))
        });
        frame
    }
}

impl crate::App {
    pub fn resize_panels(&self) {
        let panels = self.panels.borrow();
        if panels.len() <= 8 {
            for panel in panels.iter() {
                panel.get(self);
            }
        } else {
            // Populate the first screen before GTK's first allocation.
            if !self.reader.is_mapped() {
                for slot in panels.iter().take(4).take_while(|p| p.offset < 2400) {
                    slot.get(self);
                }
            }
            self.queue_panels();
        }
    }

    pub fn queue_panels(&self) {
        if self.panels.borrow().len() <= 8 || self.panels_queued.replace(true) {
            return;
        }
        let weak = self.weak.clone();
        glib::idle_add_local_once(move || {
            if let Some(app) = weak.upgrade() {
                app.panels_queued.set(false);
                app.visible_panels();
            }
        });
    }

    fn visible_panels(&self) {
        if self.mode.get() == crate::Mode::Edit {
            return;
        }
        let rect = self.reader.visible_rect();
        let h = rect.height().max(600);
        let start = self.reader.line_at_y((rect.y() - h).max(0)).0.offset();
        let end = self.reader.line_at_y(rect.y() + 2 * h).0.offset();
        let panels = self.panels.borrow();
        let first = panels
            .partition_point(|p| p.offset < start)
            .saturating_sub(1);
        let limit = panels.partition_point(|p| p.offset <= end);
        for panel in &panels[first..limit.max(first)] {
            panel.get(self);
        }
    }
}

#[cfg(test)]
pub fn check(a: &crate::App) {
    let wait =
        |ms| glib::MainContext::default().block_on(glib::timeout_future(Duration::from_millis(ms)));
    let text=(0..50).map(|i|{
        format!("# Sección {i}\n\n| Tema | Nota |\n|---|---|\n|fila| **valor-{i}** |\n\n~~~\ncódigo-{i}\n~~~\n\n")
    }).collect::<String>();
    a.editor.buffer().set_text(&text);
    a.editor
        .buffer()
        .place_cursor(&a.editor.buffer().start_iter());
    a.mode(crate::Mode::Split);
    a.right.vadjustment().set_value(0.);
    a.left.vadjustment().set_value(0.);
    wait(350);
    let built = || a.panels.borrow().iter().filter(|p| p.built()).count();
    assert!(built() > 0 && built() < 50, "{} mounted", built());
    let initial = a.right.width();
    for i in 1..=6 {
        a.panes.set_position(240 + i * 8);
        wait(15);
    }
    wait(350);
    assert_ne!(a.right.width(), initial);
    assert_eq!(a.right.width(), a.right.parent().unwrap().width());
    assert_eq!(a.reader.width(), a.right.width());
    a.show_find();
    a.find.input.set_text("valor-49");
    wait(350);
    assert!(a.panels.borrow()[98].built());
    assert!(built() < 70);
    a.hide_find();
    a.right.vadjustment().set_value(0.);
    wait(180);
    a.mode(crate::Mode::Read);
    assert!(a.panels.borrow()[98].built());
}
