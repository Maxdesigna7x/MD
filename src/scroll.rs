use crate::{App, Mode};
use gtk4::{Adjustment, TextView, glib, prelude::*};
use std::cell::{Cell, RefCell};

// Character offsets of matching Markdown blocks in source and rendered text.
pub type Anchors = Vec<[i32; 2]>;

#[derive(Default)]
pub struct Sync {
    pub anchors: RefCell<Anchors>,
    busy: Cell<bool>,
    queued: Cell<bool>,
    source: Cell<usize>,
    caret: Cell<bool>,
}

fn max_scroll(adj: &Adjustment) -> f64 {
    (adj.upper() - adj.page_size()).max(0.)
}

fn height(view: &TextView, offset: i32) -> f64 {
    let buf = view.buffer();
    let iter = buf.iter_at_offset(offset.min(buf.char_count()));
    (view.line_yrange(&iter).0 + view.top_margin()) as f64
}

// Only measure the two surrounding blocks. Measuring the entire buffer on
// each scroll would defeat GTK's lazy layout for large files.
fn translate(
    points: &[[i32; 2]],
    views: [&TextView; 2],
    source: usize,
    y: f64,
    extent: [f64; 2],
) -> f64 {
    let v = views[source];
    let (it, _) = v.line_at_y((y as i32 - v.top_margin()).max(0));
    let next = points.partition_point(|p| p[source] <= it.offset());
    let coords = |p: &[i32; 2]| [height(views[0], p[0]), height(views[1], p[1])];
    let a = if next == 0 {
        [0.; 2]
    } else {
        coords(&points[next - 1])
    };
    let b = points.get(next).map(coords).unwrap_or(extent);
    let t = ((y - a[source]) / (b[source] - a[source]).max(1.)).clamp(0., 1.);
    let target = 1 - source;
    a[target] + t * (b[target] - a[target])
}

impl App {
    pub fn connect_scroll(&self) {
        for (side, pane) in [&self.left, &self.right].into_iter().enumerate() {
            let weak = self.weak.clone();
            pane.vadjustment().connect_value_changed(move |_| {
                if let Some(a) = weak.upgrade()
                    && a.mode.get() == Mode::Split
                    && !a.sync.busy.get()
                    && !a.sync.queued.get()
                {
                    a.sync.source.set(side);
                    a.sync.caret.set(false);
                    a.sync_now();
                }
            });
            let weak = self.weak.clone();
            pane.vadjustment().connect_changed(move |_| {
                if let Some(a) = weak.upgrade()
                    && !a.sync.busy.get()
                {
                    a.queue_sync()
                }
            });
        }
        let weak = self.weak.clone();
        self.editor
            .buffer()
            .connect_cursor_position_notify(move |_| {
                if let Some(a) = weak.upgrade()
                    && a.mode.get() == Mode::Split
                    && a.editor.has_focus()
                {
                    a.follow_edit()
                }
            });
    }
    pub fn follow_edit(&self) {
        self.sync.source.set(0);
        self.sync.caret.set(true);
        self.queue_sync();
    }
    pub fn enter_split(&self, prev: Mode) {
        self.sync.source.set(usize::from(prev == Mode::Read));
        self.sync.caret.set(false);
        self.queue_sync();
    }
    // Reflow (including replacing the preview buffer) changes adjustment
    // values. Wait until allocation completes before following the active pane.
    pub fn queue_sync(&self) {
        if self.mode.get() != Mode::Split || self.sync.queued.replace(true) {
            return;
        }
        let weak = self.weak.clone();
        glib::idle_add_local_once(move || {
            if let Some(a) = weak.upgrade() {
                a.sync.queued.set(false);
                if a.mode.get() == Mode::Split {
                    a.sync_now()
                }
            }
        });
    }
    fn sync_now(&self) {
        if self.sync.busy.replace(true) {
            return;
        }
        self.align_views();
        self.sync.busy.set(false);
    }
    fn align_views(&self) {
        let views = [&self.editor, &self.reader];
        let adj = [self.left.vadjustment(), self.right.vadjustment()];
        let side = self.sync.source.get();
        let from = &adj[side];
        let to = &adj[1 - side];
        if to.page_size() < 1. || from.page_size() < 1. || max_scroll(to) < 1. {
            return;
        }
        let value = from.value();
        let max = max_scroll(from);
        // Keep the centre aligned except near the ends, where the reference
        // point moves smoothly toward the first or last visible line.
        let edge = from.page_size().min(max / 2.).max(1.);
        let focus =
            0.5 * (value / edge).clamp(0., 1.) + 0.5 * (1. - (max - value) / edge).clamp(0., 1.);
        let caret = self.sync.caret.get() && side == 0 && self.pending.borrow().is_none();
        let fraction = if caret {
            let buf = self.editor.buffer();
            let r = self
                .editor
                .iter_location(&buf.iter_at_offset(buf.cursor_position()));
            let y = (r.y() + self.editor.top_margin() + r.height() / 2) as f64;
            let f = (y - value) / from.page_size();
            if (0.0..=1.0).contains(&f) { f } else { focus }
        } else {
            if max < 1. {
                return;
            }
            if value <= 0.5 {
                to.set_value(0.);
                return;
            }
            if value >= max - 0.5 {
                to.set_value(max_scroll(to));
                return;
            }
            focus
        };
        let y = value + fraction * from.page_size();
        let mapped = translate(
            &self.sync.anchors.borrow(),
            views,
            side,
            y,
            [adj[0].upper(), adj[1].upper()],
        );
        let target = (mapped - fraction * to.page_size()).clamp(0., max_scroll(to));
        if (target - to.value()).abs() > 0.5 {
            to.set_value(target)
        }
    }
}

#[cfg(test)]
pub fn check(a: &App) {
    let wait = || {
        glib::MainContext::default()
            .block_on(glib::timeout_future(std::time::Duration::from_millis(160)))
    };
    let source=(0..30).map(|i| {
        format!("## Sección {i}\n\nUn párrafo con **énfasis**.\n\n- Uno\n- Dos\n\n~~~\nEjemplo {i}\n~~~\n\n| A | B |\n|---|---|\n| X | Ejemplo {i} |\n\n")
    }).collect::<String>();
    a.editor.buffer().set_text(&source);
    a.editor
        .buffer()
        .place_cursor(&a.editor.buffer().start_iter());
    a.refresh();
    a.win.present();
    wait();
    let left = a.left.vadjustment();
    let right = a.right.vadjustment();
    let points = a.sync.anchors.borrow().clone();
    assert_eq!(points.len(), 30 * 6);
    let at = |i: usize, side: usize| height([&a.editor, &a.reader][side], points[i][side]);
    assert!(left.page_size() > 100. && right.page_size() > 100.);
    for (i, side) in [(70, 0), (110, 1), (25, 0), (50, 1)] {
        let src = if side == 0 { &left } else { &right };
        let dst = if side == 0 { &right } else { &left };
        let before = at(i, side) - src.page_size() * 0.5;
        src.set_value(before);
        wait();
        let delta = at(i, 1 - side) - dst.value() - dst.page_size() * 0.5;
        assert!((src.value() - before).abs() < 2.);
        assert!(delta.abs() < dst.page_size() * 0.1);
    }
    let mut cursor = a.editor.buffer().iter_at_offset(points[50][0]);
    a.editor.buffer().place_cursor(&cursor);
    a.editor.buffer().insert(&mut cursor, "Más texto ");
    wait();
    wait();
    assert!((at(50, 1) - right.value() - right.page_size() * 0.5).abs() < right.page_size() * 0.4);
    left.set_value(max_scroll(&left));
    wait();
    assert!((right.value() - max_scroll(&right)).abs() < 2.);
    right.set_value(0.);
    wait();
    assert!(left.value() < 2.);
    a.win.set_visible(false);
}
