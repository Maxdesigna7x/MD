//! MD-Zero: Ultra-fast Markdown & plain-text reader/editor in pure Rust + custom Wayland engine.
//! Visually and functionally faithful to https://github.com/Maxdesigna7x/MD,
//! with zero GTK4, GtkSourceView5, Cairo, Pango, or GLib/GIO dependencies.
mod dialog;
mod document;
mod editor;
mod highlight;
mod icons;
mod layout;
mod markdown;
mod menu;
mod portal;

use dialog::{ConfirmTarget, Dialog, DialogOutcome};
use document::Document;
use editor::Editor;
use layout::{BG, DecodedImage, ReaderHit, ReaderLayout, ReaderPos, reading_margins};
use markdown::ParsedDoc;
use menu::{ContextMenu, MenuAction, MenuItem};
use portal::PortalResult;
use std::os::{fd::AsRawFd, unix::net::UnixStream};
use md_wayland::{
    Action, App, CursorKind, Input, Options, Ui,
    paint::{Canvas, Face, Rect},
};
use std::{
    collections::HashMap,
    ffi::OsStr,
    path::{Path, PathBuf},
    process::Command,
    sync::mpsc::{self, Receiver},
    time::{Duration, Instant},
};

const BAR_H: i32 = 38;
const FIND_H: i32 = 42;
const BAR_BORDER: u32 = 0x2b2b2b;
const PILL_BG: u32 = 0x242424;
const BTN_HOVER: u32 = 0x333334;
const ICON_IDLE: u32 = 0xbbbbbb;
const ICON_DISABLED: u32 = 0x555555;
const SELECTED_BG: u32 = 0xe2e2e2;
const SELECTED_FG: u32 = 0x141414;
const SEP_COLOR: u32 = 0x333333;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Read,
    Edit,
    Split,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum FocusTarget {
    Body,
    FindInput,
}

struct MdApp {
    doc: Document,
    editor: Editor,
    last_editor_click: Option<(Instant, i32, i32)>,
    parsed: ParsedDoc,
    layout: ReaderLayout,
    mode: Mode,
    dirty: bool,
    zoom: i32,
    reader_scroll_y: f32,
    split_ratio: f32,
    dragging_split: bool,

    // Find state
    find_open: bool,
    find_query: String,
    find_focus: FocusTarget,
    reader_hits: Vec<ReaderHit>,
    editor_hits: Vec<(usize, usize)>,
    find_index: usize,

    // Live preview debounce & pending anchor jump
    preview_dirty: bool,
    preview_due: Option<Instant>,
    layout_dirty: bool,
    pending_anchor: Option<String>,
    title_dirty: bool,

    // Background image decoding
    images: HashMap<String, DecodedImage>,
    img_rx: Option<Receiver<(u64, String, DecodedImage)>>,
    img_gen: u64,

    // Modal dialog & right-click context menu
    dialog: Option<Dialog>,
    menu: Option<ContextMenu>,

    // Reader text selection
    reader_sel: Option<(ReaderPos, ReaderPos)>,
    reader_dragging: bool,
    reader_focused: bool,

    // Interactive overlay scrollbar drag state: (is_reader, grab_offset_px)
    scroll_drag: Option<(bool, i32)>,

    // Pending native XDG portal file chooser result + wakeup pipe
    portal_rx: Option<(Receiver<PortalReply>, UnixStream)>,
}

struct PortalReply {
    save: bool,
    result: PortalResult,
    fallback_dir: PathBuf,
    fallback_name: String,
    after_close: bool,
    after_open: Option<PathBuf>,
}

impl MdApp {
    fn new() -> Self {
        Self {
            doc: Document::default(),
            editor: Editor::default(),
            last_editor_click: None,
            parsed: ParsedDoc::default(),
            layout: ReaderLayout::default(),
            mode: Mode::Read,
            dirty: false,
            zoom: 100,
            reader_scroll_y: 0.0,
            split_ratio: 0.5,
            dragging_split: false,
            find_open: false,
            find_query: String::new(),
            find_focus: FocusTarget::Body,
            reader_hits: Vec::new(),
            editor_hits: Vec::new(),
            find_index: 0,
            preview_dirty: false,
            preview_due: None,
            layout_dirty: true,
            pending_anchor: None,
            title_dirty: true,
            images: HashMap::new(),
            img_rx: None,
            img_gen: 0,
            dialog: None,
            menu: None,
            reader_sel: None,
            reader_dragging: false,
            reader_focused: false,
            scroll_drag: None,
            portal_rx: None,
        }
    }

    fn spawn_portal_picker(
        &mut self,
        save: bool,
        dir: PathBuf,
        default_name: String,
        after_close: bool,
        after_open: Option<PathBuf>,
    ) {
        if self.portal_rx.is_some() {
            return;
        }
        let Ok((wake_r, mut wake_w)) = UnixStream::pair() else {
            self.dialog = Some(Dialog::file_picker(save, dir, default_name, after_close, after_open));
            return;
        };
        let _ = wake_r.set_nonblocking(true);
        let (tx, rx) = mpsc::channel();
        self.portal_rx = Some((rx, wake_r));
        std::thread::spawn(move || {
            let result = if save {
                portal::save_file("Guardar como", "Guardar", Some(&dir), &default_name)
            } else {
                portal::open_file("Abrir documento", "Abrir", Some(&dir))
            };
            let _ = tx.send(PortalReply {
                save,
                result,
                fallback_dir: dir,
                fallback_name: default_name,
                after_close,
                after_open,
            });
            use std::io::Write;
            let _ = wake_w.write_all(&[1]);
        });
    }

    fn scrollbar_hit(&self, pane: Rect, scroll_y: f32, total_h: f32, mx: i32, my: i32) -> Option<ScrollbarGeom> {
        let geom = scrollbar_geom(pane, scroll_y, total_h)?;
        if geom.hot.has(mx, my) {
            Some(geom)
        } else {
            None
        }
    }

    fn set_scroll_from_thumb_y(&mut self, is_reader: bool, pane: Rect, thumb_top: i32) {
        let total_h = if is_reader {
            self.layout.total_height
        } else {
            self.editor.total_height
        };
        let Some(geom) = scrollbar_geom(pane, 0.0, total_h) else {
            return;
        };
        let travel = (pane.3 - geom.thumb_h).max(1) as f32;
        let frac = ((thumb_top - pane.1) as f32 / travel).clamp(0.0, 1.0);
        let max_s = (total_h - pane.3 as f32).max(0.0);
        if is_reader {
            self.reader_scroll_y = frac * max_s;
            self.sync_from_reader(pane.3);
        } else {
            self.editor.scroll_y = frac * max_s;
            self.sync_from_editor(pane.3);
        }
    }

    fn reader_has_selection(&self) -> bool {
        self.reader_sel.is_some_and(|(a, b)| a != b)
    }

    fn reader_selected_text(&self) -> Option<String> {
        let (a, b) = self.reader_sel?;
        if a == b {
            return None;
        }
        let s = self.layout.extract_selected_text(a, b);
        if s.is_empty() { None } else { Some(s) }
    }

    fn open_context_menu(&mut self, u: &Ui, mx: i32, my: i32) {
        let ch = self.chrome_rects(u);
        let (left_pane, right_pane, _) = self.panes(u);

        if my < BAR_H {
            let max_label = if u.max { "Restaurar" } else { "Maximizar" };
            let items = vec![
                MenuItem::Action {
                    label: "Minimizar",
                    shortcut: "",
                    enabled: true,
                    action: MenuAction::Minimize,
                },
                MenuItem::Action {
                    label: max_label,
                    shortcut: "",
                    enabled: true,
                    action: MenuAction::Maximize,
                },
                MenuItem::Separator,
                MenuItem::Action {
                    label: "Cerrar",
                    shortcut: "Ctrl+W",
                    enabled: true,
                    action: MenuAction::Close,
                },
            ];
            self.menu = Some(ContextMenu::new(mx, my, items, false, false));
            return;
        }

        if self.find_open && ch.f_input.has(mx, my) {
            let has_q = !self.find_query.is_empty();
            let items = vec![
                MenuItem::Action {
                    label: "Cortar",
                    shortcut: "Ctrl+X",
                    enabled: has_q,
                    action: MenuAction::Cut,
                },
                MenuItem::Action {
                    label: "Copiar",
                    shortcut: "Ctrl+C",
                    enabled: has_q,
                    action: MenuAction::Copy,
                },
                MenuItem::Action {
                    label: "Pegar",
                    shortcut: "Ctrl+V",
                    enabled: true,
                    action: MenuAction::Paste,
                },
                MenuItem::Separator,
                MenuItem::Action {
                    label: "Seleccionar todo",
                    shortcut: "Ctrl+A",
                    enabled: has_q,
                    action: MenuAction::SelectAll,
                },
            ];
            self.find_focus = FocusTarget::FindInput;
            self.menu = Some(ContextMenu::new(mx, my, items, true, false));
            return;
        }

        if self.is_welcome() {
            return;
        }

        if let Some(lp) = left_pane.filter(|r| r.has(mx, my)) {
            self.find_focus = FocusTarget::Body;
            self.reader_focused = false;
            if self.editor.selection_range().is_none() {
                let pos = self.editor.hit_test(lp, mx, my);
                self.editor.cursor = pos;
                self.editor.anchor = pos;
            }
            let has_sel = self.editor.selection_range().is_some();
            let items = vec![
                MenuItem::Action {
                    label: "Deshacer",
                    shortcut: "Ctrl+Z",
                    enabled: self.editor.can_undo(),
                    action: MenuAction::Undo,
                },
                MenuItem::Action {
                    label: "Rehacer",
                    shortcut: "Ctrl+Mayús+Z",
                    enabled: self.editor.can_redo(),
                    action: MenuAction::Redo,
                },
                MenuItem::Separator,
                MenuItem::Action {
                    label: "Cortar",
                    shortcut: "Ctrl+X",
                    enabled: has_sel,
                    action: MenuAction::Cut,
                },
                MenuItem::Action {
                    label: "Copiar",
                    shortcut: "Ctrl+C",
                    enabled: has_sel,
                    action: MenuAction::Copy,
                },
                MenuItem::Action {
                    label: "Pegar",
                    shortcut: "Ctrl+V",
                    enabled: true,
                    action: MenuAction::Paste,
                },
                MenuItem::Action {
                    label: "Eliminar",
                    shortcut: "Supr",
                    enabled: has_sel,
                    action: MenuAction::Delete,
                },
                MenuItem::Separator,
                MenuItem::Action {
                    label: "Seleccionar todo",
                    shortcut: "Ctrl+A",
                    enabled: self.editor.char_count() > 0,
                    action: MenuAction::SelectAll,
                },
            ];
            self.menu = Some(ContextMenu::new(mx, my, items, false, false));
            return;
        }

        if let Some(rp) = right_pane.filter(|r| r.has(mx, my)) {
            self.find_focus = FocusTarget::Body;
            self.reader_focused = true;
            let mut items = Vec::new();
            if let Some(url) = self.layout.link_at(rp, self.reader_scroll_y, mx, my) {
                items.push(MenuItem::Action {
                    label: "Abrir enlace",
                    shortcut: "",
                    enabled: true,
                    action: MenuAction::OpenLink(url.clone()),
                });
                items.push(MenuItem::Action {
                    label: "Copiar dirección del enlace",
                    shortcut: "",
                    enabled: true,
                    action: MenuAction::CopyLink(url),
                });
                items.push(MenuItem::Separator);
            }
            items.push(MenuItem::Action {
                label: "Copiar",
                shortcut: "Ctrl+C",
                enabled: self.reader_has_selection(),
                action: MenuAction::Copy,
            });
            items.push(MenuItem::Action {
                label: "Seleccionar todo",
                shortcut: "Ctrl+A",
                enabled: !self.layout.items.is_empty(),
                action: MenuAction::SelectAll,
            });
            self.menu = Some(ContextMenu::new(mx, my, items, false, true));
        }
    }

    fn run_menu_action(&mut self, u: &mut Ui, action: MenuAction, target_find: bool, target_reader: bool, now: Instant) {
        let body = self.body_rect(u);
        match action {
            MenuAction::Minimize => u.action = Action::Min,
            MenuAction::Maximize => u.action = Action::Max,
            MenuAction::Close => self.request_close(u),
            MenuAction::OpenLink(url) => self.follow_link(&url),
            MenuAction::CopyLink(url) => u.action = Action::Copy(url),
            MenuAction::Undo => {
                if self.editor.undo() {
                    self.editor.ensure_cursor_visible(body.3);
                    self.on_editor_changed(now);
                }
            }
            MenuAction::Redo => {
                if self.editor.redo() {
                    self.editor.ensure_cursor_visible(body.3);
                    self.on_editor_changed(now);
                }
            }
            MenuAction::Cut => {
                if target_find {
                    if !self.find_query.is_empty() {
                        u.action = Action::Copy(std::mem::take(&mut self.find_query));
                        self.recompute_search(true);
                    }
                } else if let Some(sel) = self.editor.selected_text() {
                    u.action = Action::Copy(sel);
                    self.editor.backspace();
                    self.on_editor_changed(now);
                }
            }
            MenuAction::Copy => {
                if target_find {
                    if !self.find_query.is_empty() {
                        u.action = Action::Copy(self.find_query.clone());
                    }
                } else if target_reader {
                    if let Some(sel) = self.reader_selected_text() {
                        u.action = Action::Copy(sel);
                    }
                } else if let Some(sel) = self.editor.selected_text() {
                    u.action = Action::Copy(sel);
                }
            }
            MenuAction::Paste => {
                if target_find {
                    self.find_focus = FocusTarget::FindInput;
                }
                u.action = Action::Paste;
            }
            MenuAction::Delete => {
                if self.editor.delete() {
                    self.on_editor_changed(now);
                }
            }
            MenuAction::SelectAll => {
                if target_find {
                    self.find_focus = FocusTarget::FindInput;
                } else if target_reader {
                    self.reader_sel = self.layout.full_selection();
                } else {
                    self.editor.select_all();
                }
            }
        }
    }

    fn is_welcome(&self) -> bool {
        self.doc.path.is_none() && self.editor.char_count() == 0 && self.mode == Mode::Read
    }

    fn title_text(&self) -> String {
        let file = self
            .doc
            .path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .unwrap_or(if self.dirty { "Sin título.md" } else { "MD" });
        if self.dirty {
            format!("●  {file}")
        } else {
            file.to_owned()
        }
    }

    fn load_file(&mut self, path: &Path) {
        match Document::load(path) {
            Ok((d, text)) => {
                self.doc = d;
                self.editor.set_text(&text);
                self.dirty = false;
                self.title_dirty = true;
                self.mode = if self.doc.plain() { Mode::Edit } else { Mode::Read };
                self.reader_scroll_y = 0.0;
                self.editor.scroll_y = 0.0;
                self.reader_sel = None;
                self.menu = None;
                self.images.clear();
                self.refresh_parsed();
            }
            Err(msg) => {
                self.dialog = Some(Dialog::Error(msg));
            }
        }
    }

    fn refresh_parsed(&mut self) {
        self.preview_dirty = false;
        self.preview_due = None;
        if self.doc.plain() {
            self.parsed = ParsedDoc::default();
        } else {
            self.parsed = markdown::parse(&self.editor.text);
        }
        self.layout_dirty = true;
        self.spawn_image_loads();
        if self.find_open {
            self.recompute_search(false);
        }
    }

    fn spawn_image_loads(&mut self) {
        let urls: Vec<String> = self
            .parsed
            .items
            .iter()
            .filter_map(|it| {
                if let markdown::DocItem::Image { url, .. } = it {
                    if !self.images.contains_key(url) {
                        return Some(url.clone());
                    }
                }
                None
            })
            .collect();
        if urls.is_empty() {
            return;
        }
        let doc_path = self.doc.path.clone();
        self.img_gen = self.img_gen.wrapping_add(1);
        let generation = self.img_gen;
        let (tx, rx) = mpsc::channel();
        self.img_rx = Some(rx);
        std::thread::spawn(move || {
            for url in urls {
                if let Some(img) = layout::decode_local_image(doc_path.as_deref(), &url) {
                    if tx.send((generation, url, img)).is_err() {
                        break;
                    }
                }
            }
        });
    }

    fn set_mode(&mut self, next: Mode) {
        let m = if self.doc.plain() { Mode::Edit } else { next };
        let prev = self.mode;
        self.mode = m;
        if m != Mode::Edit && self.preview_dirty {
            self.refresh_parsed();
        }
        self.reader_sel = None;
        self.menu = None;
        if m == Mode::Split && prev != Mode::Split {
            self.split_ratio = 0.5;
        }
        self.layout_dirty = true;
        if self.find_open {
            self.recompute_search(false);
        }
    }

    fn zoom_by(&mut self, delta: i32) {
        let next = if delta == 0 {
            100
        } else {
            (self.zoom + delta).clamp(60, 200)
        };
        if next != self.zoom {
            self.zoom = next;
            self.layout_dirty = true;
        }
    }

    fn on_editor_changed(&mut self, now: Instant) {
        if !self.dirty {
            self.dirty = true;
            self.title_dirty = true;
        }
        self.preview_dirty = true;
        if self.mode == Mode::Edit && self.find_open {
            self.recompute_search(false);
        }
        if self.mode == Mode::Split {
            let delay = if self.parsed.heavy { 220 } else { 85 };
            self.preview_due = Some(now + Duration::from_millis(delay));
        }
    }

    fn show_find(&mut self) {
        self.find_open = true;
        self.find_focus = FocusTarget::FindInput;
        self.recompute_search(true);
    }

    fn hide_find(&mut self) {
        self.find_open = false;
        self.find_focus = FocusTarget::Body;
        self.reader_hits.clear();
        self.editor_hits.clear();
    }

    fn recompute_search(&mut self, reset: bool) {
        if !self.find_open {
            return;
        }
        if self.mode == Mode::Edit {
            self.reader_hits.clear();
            self.editor_hits = self.editor.search(&self.find_query);
        } else {
            self.editor_hits.clear();
            self.reader_hits = self.layout.search(&self.find_query);
        }
        let n = self.hit_count();
        if reset {
            self.find_index = 0;
        } else {
            self.find_index = self.find_index.min(n.saturating_sub(1));
        }
    }

    fn hit_count(&self) -> usize {
        if self.mode == Mode::Edit {
            self.editor_hits.len()
        } else {
            self.reader_hits.len()
        }
    }

    fn step_find(&mut self, delta: i32, body_h: i32) {
        let n = self.hit_count() as i32;
        if n == 0 {
            return;
        }
        self.find_index = (self.find_index as i32 + delta).rem_euclid(n) as usize;
        self.scroll_to_active_hit(body_h);
    }

    fn scroll_to_active_hit(&mut self, body_h: i32) {
        if self.mode == Mode::Edit {
            if let Some(&(a, _)) = self.editor_hits.get(self.find_index) {
                let y = self.editor.y_for_char(a);
                self.editor.scroll_y = (y - body_h as f32 * 0.4).max(0.0);
                self.editor.clamp_scroll(body_h);
            }
        } else if let Some(hit) = self.reader_hits.get(self.find_index) {
            let max_s = (self.layout.total_height - body_h as f32).max(0.0);
            self.reader_scroll_y = (hit.y - body_h as f32 * 0.4).clamp(0.0, max_s);
        }
    }

    fn sync_from_editor(&mut self, pane_h: i32) {
        if self.mode != Mode::Split || self.parsed.anchors.is_empty() {
            return;
        }
        let max_ed = (self.editor.total_height - pane_h as f32).max(0.0);
        let max_rd = (self.layout.total_height - pane_h as f32).max(0.0);
        if max_rd < 1.0 {
            return;
        }
        if self.editor.scroll_y <= 0.5 {
            self.reader_scroll_y = 0.0;
            return;
        }
        if max_ed > 0.5 && self.editor.scroll_y >= max_ed - 0.5 {
            self.reader_scroll_y = max_rd;
            return;
        }
        let mid_y = self.editor.scroll_y + pane_h as f32 * 0.5;
        let ch = self.editor.char_at_y(mid_y);
        let anchors = &self.parsed.anchors;
        let next = anchors.partition_point(|a| a.0 <= ch);
        let (a_ed, a_rd) = if next == 0 {
            (0.0, 0.0)
        } else {
            let (sc, idx) = anchors[next - 1];
            (self.editor.y_for_char(sc), self.layout.item_y(idx))
        };
        let (b_ed, b_rd) = if let Some(&(sc, idx)) = anchors.get(next) {
            (self.editor.y_for_char(sc), self.layout.item_y(idx))
        } else {
            (self.editor.total_height, self.layout.total_height)
        };
        let t = ((mid_y - a_ed) / (b_ed - a_ed).max(1.0)).clamp(0.0, 1.0);
        let mapped = a_rd + t * (b_rd - a_rd);
        self.reader_scroll_y = (mapped - pane_h as f32 * 0.5).clamp(0.0, max_rd);
    }

    fn sync_from_reader(&mut self, pane_h: i32) {
        if self.mode != Mode::Split || self.parsed.anchors.is_empty() {
            return;
        }
        let max_ed = (self.editor.total_height - pane_h as f32).max(0.0);
        let max_rd = (self.layout.total_height - pane_h as f32).max(0.0);
        if max_ed < 1.0 {
            return;
        }
        if self.reader_scroll_y <= 0.5 {
            self.editor.scroll_y = 0.0;
            return;
        }
        if max_rd > 0.5 && self.reader_scroll_y >= max_rd - 0.5 {
            self.editor.scroll_y = max_ed;
            return;
        }
        let mid_y = self.reader_scroll_y + pane_h as f32 * 0.5;
        let item_idx = self.layout.item_at_y(mid_y);
        let anchors = &self.parsed.anchors;
        let next = anchors.partition_point(|a| a.1 <= item_idx);
        let (a_ed, a_rd) = if next == 0 {
            (0.0, 0.0)
        } else {
            let (sc, idx) = anchors[next - 1];
            (self.editor.y_for_char(sc), self.layout.item_y(idx))
        };
        let (b_ed, b_rd) = if let Some(&(sc, idx)) = anchors.get(next) {
            (self.editor.y_for_char(sc), self.layout.item_y(idx))
        } else {
            (self.editor.total_height, self.layout.total_height)
        };
        let t = ((mid_y - a_rd) / (b_rd - a_rd).max(1.0)).clamp(0.0, 1.0);
        let mapped = a_ed + t * (b_ed - a_ed);
        self.editor.scroll_y = (mapped - pane_h as f32 * 0.5).clamp(0.0, max_ed);
    }

    fn jump_to_anchor(&mut self, anchor: &str, pane_h: i32) {
        let target = md_wayland::percent_decode(anchor).to_lowercase();
        for (idx, item) in self.parsed.items.iter().enumerate() {
            if item.heading_slug().as_deref() == Some(target.as_str()) {
                let y = self.layout.item_y(idx);
                let max_s = (self.layout.total_height - pane_h as f32).max(0.0);
                self.reader_scroll_y = (y - 16.0).clamp(0.0, max_s);
                return;
            }
        }
    }

    fn follow_link(&mut self, url: &str) {
        if url.starts_with("https://") || url.starts_with("http://") {
            let _ = Command::new("xdg-open").arg(url).spawn();
            return;
        }
        let Some(current) = self.doc.path.as_deref() else {
            return;
        };
        let raw = md_wayland::percent_decode(url.split(['#', '?']).next().unwrap_or(""));
        let file = if raw.is_empty() {
            current.to_owned()
        } else if let Some(rest) = raw.strip_prefix("file://") {
            PathBuf::from(rest)
        } else {
            current.parent().unwrap_or(Path::new(".")).join(raw)
        };
        if matches!(
            file.extension()
                .and_then(OsStr::to_str)
                .unwrap_or("")
                .to_ascii_lowercase()
                .as_str(),
            "md" | "markdown" | "mdown" | "txt"
        ) {
            if let Ok(exe) = std::env::current_exe() {
                let anchor = url.split_once('#').map(|(_, id)| id).unwrap_or("");
                let mut cmd = Command::new(exe);
                cmd.arg(&file);
                if !anchor.is_empty() {
                    cmd.arg(anchor);
                }
                let _ = cmd.spawn();
            }
        }
    }

    fn start_open(&mut self, path: Option<PathBuf>) {
        if self.dirty {
            self.dialog = Some(Dialog::Confirm {
                target: ConfirmTarget::Open(path.is_some()),
                pending_path: path,
            });
            return;
        }
        if let Some(p) = path {
            self.load_file(&p);
        } else {
            let dir = self
                .doc
                .path
                .as_deref()
                .and_then(Path::parent)
                .map(Path::to_path_buf)
                .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
            self.spawn_portal_picker(false, dir, String::new(), false, None);
        }
    }

    fn start_save(&mut self, save_as: bool, after_close: bool, after_open: Option<PathBuf>) -> bool {
        if !save_as {
            if let Some(path) = self.doc.path.clone() {
                return self.write_to(&path);
            }
        }
        let dir = self
            .doc
            .path
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_path_buf)
            .unwrap_or_else(|| std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/")));
        let default_name = self
            .doc
            .path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .unwrap_or(if self.doc.plain() {
                "Documento.txt"
            } else {
                "Documento.md"
            })
            .to_owned();
        self.spawn_portal_picker(
            true,
            dir,
            default_name,
            after_close,
            after_open,
        );
        false
    }

    fn write_to(&mut self, path: &Path) -> bool {
        let was_plain = self.doc.plain();
        match self.doc.write(path, &self.editor.text) {
            Ok(()) => {
                self.dirty = false;
                self.title_dirty = true;
                if was_plain != self.doc.plain() {
                    self.mode = Mode::Edit;
                    self.refresh_parsed();
                }
                true
            }
            Err(msg) => {
                self.dialog = Some(Dialog::Error(msg));
                false
            }
        }
    }

    fn request_close(&mut self, u: &mut Ui) {
        if !self.dirty {
            u.quit = true;
        } else {
            self.dialog = Some(Dialog::Confirm {
                target: ConfirmTarget::Close,
                pending_path: None,
            });
        }
    }

    fn body_rect(&self, u: &Ui) -> Rect {
        let top = BAR_H + if self.find_open { FIND_H } else { 0 };
        Rect(0, top, u.width, (u.height - top).max(0))
    }

    fn panes(&self, u: &Ui) -> (Option<Rect>, Option<Rect>, Option<i32>) {
        let body = self.body_rect(u);
        match self.mode {
            Mode::Read => (None, Some(body), None),
            Mode::Edit => (Some(body), None, None),
            Mode::Split => {
                let split_x = ((body.2 as f32 * self.split_ratio).round() as i32)
                    .clamp(160, (body.2 - 160).max(160));
                let left = Rect(body.0, body.1, split_x, body.3);
                let right = Rect(body.0 + split_x + 1, body.1, (body.2 - split_x - 1).max(0), body.3);
                (Some(left), Some(right), Some(split_x))
            }
        }
    }

    fn chrome_rects(&self, u: &Ui) -> Chrome {
        let y = 5;
        let open = Rect(10, y, 28, 28);
        let close = Rect(u.width - 10 - 28, y, 28, 28);
        let max = Rect(close.0 - 3 - 28, y, 28, 28);
        let min = Rect(max.0 - 3 - 28, y, 28, 28);
        let save = Rect(min.0 - 3 - 28, y, 28, 28);
        let find = Rect(save.0 - 3 - 28, y, 28, 28);

        let zoom_pill = Rect(find.0 - 7 - 90, 6, 90, 26);
        let zoom_less = Rect(zoom_pill.0, zoom_pill.1, 24, 26);
        let zoom_reset = Rect(zoom_pill.0 + 24, zoom_pill.1, 42, 26);
        let zoom_more = Rect(zoom_pill.0 + 66, zoom_pill.1, 24, 26);

        let modes_pill = Rect((u.width - 122) / 2, 4, 122, 29);
        let m_read = Rect(modes_pill.0 + 2, modes_pill.1 + 2, 38, 25);
        let m_edit = Rect(m_read.right() + 2, modes_pill.1 + 2, 38, 25);
        let m_split = Rect(m_edit.right() + 2, modes_pill.1 + 2, 38, 25);

        let name_end = if !self.doc.plain() {
            modes_pill.0 - 10
        } else {
            zoom_pill.0 - 10
        };
        let name = Rect(open.right() + 8, 0, (name_end - open.right() - 8).max(40), BAR_H);

        // Find bar rects
        let fy = BAR_H + 6;
        let f_close = Rect(u.width - 14 - 28, fy + 1, 28, 28);
        let f_next = Rect(f_close.0 - 5 - 28, fy + 1, 28, 28);
        let f_prev = Rect(f_next.0 - 5 - 28, fy + 1, 28, 28);
        let f_count = Rect(f_prev.0 - 8 - 88, fy, 88, 30);
        let f_input = Rect(14, fy, (f_count.0 - 14 - 8).max(120), 30);

        // Welcome pick button
        let body = self.body_rect(u);
        let cy = body.1 + body.3 / 2;
        let pick = Rect((u.width - 136) / 2, cy + 54, 136, 34);

        Chrome {
            open,
            name,
            modes_pill,
            modes: [m_read, m_edit, m_split],
            zoom_pill,
            zoom_less,
            zoom_reset,
            zoom_more,
            find,
            save,
            min,
            max,
            close,
            f_input,
            f_count,
            f_prev,
            f_next,
            f_close,
            pick,
        }
    }

    fn handle_dialog_outcome(&mut self, u: &mut Ui, outcome: DialogOutcome) {
        match outcome {
            DialogOutcome::None => {}
            DialogOutcome::CloseModal => self.dialog = None,
            DialogOutcome::OpenPath(p) => {
                self.dialog = None;
                self.load_file(&p);
            }
            DialogOutcome::SavePath {
                path,
                after_close,
                after_open,
            } => {
                self.dialog = None;
                if self.write_to(&path) {
                    if after_close {
                        u.quit = true;
                    } else if let Some(open_p) = after_open {
                        self.load_file(&open_p);
                    }
                }
            }
            DialogOutcome::ConfirmDiscard { target, pending_path } => {
                self.dialog = None;
                self.dirty = false;
                match target {
                    ConfirmTarget::Close => u.quit = true,
                    ConfirmTarget::Open(_) => {
                        if let Some(p) = pending_path {
                            self.load_file(&p);
                        } else {
                            self.start_open(None);
                        }
                    }
                }
            }
            DialogOutcome::ConfirmSave { target, pending_path } => {
                self.dialog = None;
                match target {
                    ConfirmTarget::Close => {
                        if self.start_save(false, true, None) {
                            u.quit = true;
                        }
                    }
                    ConfirmTarget::Open(_) => {
                        if self.start_save(false, false, pending_path.clone()) {
                            if let Some(p) = pending_path {
                                self.load_file(&p);
                            } else {
                                self.start_open(None);
                            }
                        }
                    }
                }
            }
        }
    }
}

struct Chrome {
    open: Rect,
    name: Rect,
    modes_pill: Rect,
    modes: [Rect; 3],
    zoom_pill: Rect,
    zoom_less: Rect,
    zoom_reset: Rect,
    zoom_more: Rect,
    find: Rect,
    save: Rect,
    min: Rect,
    max: Rect,
    close: Rect,
    f_input: Rect,
    f_count: Rect,
    f_prev: Rect,
    f_next: Rect,
    f_close: Rect,
    pick: Rect,
}

impl App for MdApp {
    fn input(&mut self, u: &mut Ui, event: Input) {
        let now = Instant::now();
        let ch = self.chrome_rects(u);
        let body = self.body_rect(u);
        let (left_pane, right_pane, split_x) = self.panes(u);

        let previous_click = match event {
            Input::Motion | Input::Button(272, false) => None,
            _ => self.last_editor_click.take(),
        };
        match event {
            Input::CloseRequest => {
                self.request_close(u);
                u.dirty();
            }
            Input::Drop(path) => {
                self.start_open(Some(path));
                u.dirty();
            }
            Input::Focus(_) => {
                u.dirty();
            }
            Input::Motion => {
                let (mx, my) = u.cursor;
                if let Some((is_reader, grab_off)) = self.scroll_drag {
                    let target_pane = if is_reader { right_pane } else { left_pane };
                    if let Some(p) = target_pane {
                        self.set_scroll_from_thumb_y(is_reader, p, my - grab_off);
                        u.cursor_kind = CursorKind::Default;
                        u.dirty();
                    }
                    return;
                }
                if self.dragging_split {
                    self.split_ratio = (mx as f32 / u.width.max(1) as f32).clamp(0.2, 0.8);
                    self.layout_dirty = true;
                    u.cursor_kind = CursorKind::EwResize;
                    u.dirty();
                    return;
                }
                if self.editor.dragging {
                    if let Some(lp) = left_pane {
                        self.editor.cursor = self.editor.hit_test(lp, mx, my);
                        if self.editor.cursor != self.editor.anchor {
                            self.last_editor_click = None;
                        }
                        u.dirty();
                    }
                    return;
                }
                if self.reader_dragging {
                    if let Some(rp) = right_pane {
                        if let Some(pos) = self.layout.hit_test_pos(rp, self.reader_scroll_y, mx, my) {
                            if let Some((a, _)) = self.reader_sel {
                                self.reader_sel = Some((a, pos));
                                u.dirty();
                            }
                        }
                    }
                    return;
                }
                if self.dialog.is_some() || self.menu.is_some() {
                    u.cursor_kind = CursorKind::Default;
                    u.dirty();
                    return;
                }
                if let Some(sx) = split_x {
                    if my >= body.1 && (mx - sx).abs() <= 4 {
                        u.cursor_kind = CursorKind::EwResize;
                        return;
                    }
                }
                if my < BAR_H {
                    u.cursor_kind = CursorKind::Default;
                    u.dirty();
                } else if self.find_open && my < BAR_H + FIND_H {
                    u.cursor_kind = if ch.f_input.has(mx, my) {
                        CursorKind::Text
                    } else {
                        CursorKind::Default
                    };
                    u.dirty();
                } else if self.is_welcome() {
                    u.cursor_kind = if ch.pick.has(mx, my) {
                        CursorKind::Pointer
                    } else {
                        CursorKind::Default
                    };
                    u.dirty();
                } else if let Some(rp) = right_pane.filter(|r| r.has(mx, my)) {
                    if self.scrollbar_hit(rp, self.reader_scroll_y, self.layout.total_height, mx, my).is_some() {
                        u.cursor_kind = CursorKind::Default;
                        u.dirty();
                    } else if self.layout.link_at(rp, self.reader_scroll_y, mx, my).is_some() {
                        u.cursor_kind = CursorKind::Pointer;
                        u.dirty();
                    } else {
                        u.cursor_kind = CursorKind::Text;
                        u.dirty();
                    }
                } else if let Some(lp) = left_pane.filter(|r| r.has(mx, my)) {
                    if self.scrollbar_hit(lp, self.editor.scroll_y, self.editor.total_height, mx, my).is_some() {
                        u.cursor_kind = CursorKind::Default;
                    } else {
                        u.cursor_kind = CursorKind::Text;
                    }
                    u.dirty();
                } else {
                    u.cursor_kind = CursorKind::Default;
                    u.dirty();
                }
            }
            Input::Button(273, true) => {
                // Right-click context menu
                if self.dialog.is_some() {
                    return;
                }
                let (mx, my) = u.cursor;
                self.open_context_menu(u, mx, my);
                u.dirty();
            }
            Input::Button(272, pressed) => {
                let (mx, my) = u.cursor;
                if !pressed {
                    let was_reader_drag = self.reader_dragging;
                    let was_scroll_drag = self.scroll_drag.take().is_some();
                    self.dragging_split = false;
                    self.editor.dragging = false;
                    self.reader_dragging = false;
                    if was_scroll_drag {
                        u.dirty();
                        return;
                    }
                    // Follow reader link on release only if user didn't drag-select text
                    if was_reader_drag && !self.reader_has_selection() {
                        if let Some(rp) = right_pane.filter(|r| r.has(mx, my)) {
                            if let Some(url) = self.layout.link_at(rp, self.reader_scroll_y, mx, my) {
                                self.follow_link(&url);
                            }
                        }
                    }
                    return;
                }
                if let Some(menu) = self.menu.take() {
                    let tf = menu.target_find;
                    let tr = menu.target_reader;
                    if let Some(action) = menu.click(u.width, u.height, mx, my) {
                        self.run_menu_action(u, action, tf, tr, now);
                        u.dirty();
                        return;
                    }
                    u.dirty();
                }
                if let Some(dlg) = self.dialog.as_mut() {
                    let out = dlg.click(u.width, u.height, mx, my);
                    self.handle_dialog_outcome(u, out);
                    u.dirty();
                    return;
                }

                // Top bar buttons
                if my < BAR_H {
                    if ch.open.has(mx, my) {
                        self.start_open(None);
                    } else if ch.close.has(mx, my) {
                        self.request_close(u);
                    } else if ch.max.has(mx, my) {
                        u.action = Action::Max;
                    } else if ch.min.has(mx, my) {
                        u.action = Action::Min;
                    } else if ch.save.has(mx, my) && self.dirty {
                        self.start_save(false, false, None);
                    } else if ch.find.has(mx, my) {
                        if self.find_open {
                            self.hide_find();
                        } else {
                            self.show_find();
                        }
                    } else if ch.zoom_less.has(mx, my) {
                        self.zoom_by(-10);
                    } else if ch.zoom_reset.has(mx, my) {
                        self.zoom_by(0);
                    } else if ch.zoom_more.has(mx, my) {
                        self.zoom_by(10);
                    } else if !self.doc.plain() && ch.modes[0].has(mx, my) {
                        self.set_mode(Mode::Read);
                    } else if !self.doc.plain() && ch.modes[1].has(mx, my) {
                        self.set_mode(Mode::Edit);
                    } else if !self.doc.plain() && ch.modes[2].has(mx, my) {
                        self.set_mode(Mode::Split);
                    } else {
                        u.action = Action::Move;
                    }
                    u.dirty();
                    return;
                }

                // Find bar clicks
                if self.find_open && my < BAR_H + FIND_H {
                    if ch.f_close.has(mx, my) {
                        self.hide_find();
                    } else if ch.f_prev.has(mx, my) {
                        self.step_find(-1, body.3);
                    } else if ch.f_next.has(mx, my) {
                        self.step_find(1, body.3);
                    } else if ch.f_input.has(mx, my) {
                        self.find_focus = FocusTarget::FindInput;
                    }
                    u.dirty();
                    return;
                }

                // Welcome screen button
                if self.is_welcome() {
                    if ch.pick.has(mx, my) {
                        self.start_open(None);
                        u.dirty();
                    }
                    return;
                }

                // Split divider drag
                if let Some(sx) = split_x {
                    if (mx - sx).abs() <= 4 {
                        self.dragging_split = true;
                        return;
                    }
                }

                self.find_focus = FocusTarget::Body;

                // Scrollbar click / drag (Editor left pane or Reader right pane)
                if let Some(lp) = left_pane {
                    if let Some(geom) = self.scrollbar_hit(lp, self.editor.scroll_y, self.editor.total_height, mx, my) {
                        let grab_off = if my >= geom.thumb_y && my <= geom.thumb_y + geom.thumb_h {
                            my - geom.thumb_y
                        } else {
                            let half = geom.thumb_h / 2;
                            self.set_scroll_from_thumb_y(false, lp, my - half);
                            half
                        };
                        self.scroll_drag = Some((false, grab_off));
                        u.cursor_kind = CursorKind::Default;
                        u.dirty();
                        return;
                    }
                }
                if let Some(rp) = right_pane {
                    if let Some(geom) = self.scrollbar_hit(rp, self.reader_scroll_y, self.layout.total_height, mx, my) {
                        let grab_off = if my >= geom.thumb_y && my <= geom.thumb_y + geom.thumb_h {
                            my - geom.thumb_y
                        } else {
                            let half = geom.thumb_h / 2;
                            self.set_scroll_from_thumb_y(true, rp, my - half);
                            half
                        };
                        self.scroll_drag = Some((true, grab_off));
                        u.cursor_kind = CursorKind::Default;
                        u.dirty();
                        return;
                    }
                }

                // Editor click
                if let Some(lp) = left_pane.filter(|r| r.has(mx, my)) {
                    self.reader_focused = false;
                    self.reader_sel = None;
                    let double_click = !u.shift() && previous_click.is_some_and(|(time, x, y)| {
                        now.duration_since(time) <= Duration::from_millis(400)
                            && x.abs_diff(mx) <= 5 && y.abs_diff(my) <= 5
                    });
                    if double_click && self.editor.select_word_at(lp, mx, my) {
                        self.editor.dragging = false;
                    } else {
                        let pos = self.editor.hit_test(lp, mx, my);
                        self.editor.cursor = pos;
                        if !u.shift() {
                            self.editor.anchor = pos;
                            self.last_editor_click = Some((now, mx, my));
                        }
                        self.editor.dragging = true;
                    }
                    u.dirty();
                    return;
                }

                // Reader press (starts selection; link is followed on release if no drag)
                if let Some(rp) = right_pane.filter(|r| r.has(mx, my)) {
                    self.reader_focused = true;
                    if let Some(pos) = self.layout.hit_test_pos(rp, self.reader_scroll_y, mx, my) {
                        if u.shift() {
                            if let Some((a, _)) = self.reader_sel {
                                self.reader_sel = Some((a, pos));
                            } else {
                                self.reader_sel = Some((pos, pos));
                            }
                        } else {
                            self.reader_sel = Some((pos, pos));
                        }
                        self.reader_dragging = true;
                        u.dirty();
                    }
                }
            }
            Input::Wheel(_dx, dy) => {
                if let Some(dlg) = self.dialog.as_mut() {
                    dlg.wheel(dy);
                    u.dirty();
                    return;
                }
                let step = (dy as f32) * 3.5;
                let (mx, my) = u.cursor;
                if let Some(lp) = left_pane.filter(|r| r.has(mx, my)) {
                    self.editor.scroll_y += step;
                    self.editor.clamp_scroll(lp.3);
                    self.sync_from_editor(lp.3);
                    u.dirty();
                } else if let Some(rp) = right_pane.filter(|r| r.has(mx, my)) {
                    let max_s = (self.layout.total_height - rp.3 as f32).max(0.0);
                    self.reader_scroll_y = (self.reader_scroll_y + step).clamp(0.0, max_s);
                    self.sync_from_reader(rp.3);
                    u.dirty();
                }
            }
            Input::Paste(s) => {
                if self.dialog.is_some() {
                    return;
                }
                if self.find_open && self.find_focus == FocusTarget::FindInput {
                    let clean = s.replace(['\r', '\n'], " ");
                    self.find_query.push_str(&clean);
                    self.recompute_search(true);
                    self.scroll_to_active_hit(body.3);
                    u.dirty();
                } else if self.mode != Mode::Read {
                    if self.editor.insert_str(&s) {
                        self.editor.ensure_cursor_visible(body.3);
                        self.on_editor_changed(now);
                        u.dirty();
                    }
                }
            }
            Input::Key(key, text) => {
                if self.menu.is_some() {
                    if key == 1 {
                        self.menu = None;
                        u.dirty();
                        return;
                    }
                    self.menu = None;
                }
                if let Some(dlg) = self.dialog.as_mut() {
                    let out = dlg.key(key, &text);
                    self.handle_dialog_outcome(u, out);
                    u.dirty();
                    return;
                }

                // Evdev keycodes:
                // Esc=1, 1=2, 2=3, 3=4, 0=11, Minus=12, Equal=13, Backspace=14, Tab=15
                // Q=16, W=17, Y=21, O=24, Enter=28, A=30, S=31, F=33, Z=44, X=45, C=46, V=47
                // F3=61, KP_Sub=74, KP_Add=78, KP_0=82, KP_Enter=96
                // Home=102, Up=103, PgUp=104, Left=105, Right=106, End=107, Down=108, PgDn=109, Del=111
                if key == 1 {
                    if self.find_open {
                        self.hide_find();
                    } else {
                        self.request_close(u);
                    }
                    u.dirty();
                    return;
                }

                // F3 or Enter in find bar
                if self.find_open
                    && (key == 61
                        || (matches!(key, 28 | 96) && self.find_focus == FocusTarget::FindInput))
                {
                    self.step_find(if u.shift() { -1 } else { 1 }, body.3);
                    u.dirty();
                    return;
                }

                // Ctrl shortcuts
                if u.ctrl() {
                    match key {
                        13 | 78 => {
                            self.zoom_by(10);
                            u.dirty();
                            return;
                        }
                        12 | 74 => {
                            self.zoom_by(-10);
                            u.dirty();
                            return;
                        }
                        11 | 82 => {
                            self.zoom_by(0);
                            u.dirty();
                            return;
                        }
                        2 => {
                            self.set_mode(Mode::Read);
                            u.dirty();
                            return;
                        }
                        3 => {
                            self.set_mode(Mode::Edit);
                            u.dirty();
                            return;
                        }
                        4 => {
                            self.set_mode(Mode::Split);
                            u.dirty();
                            return;
                        }
                        33 => {
                            self.show_find();
                            u.dirty();
                            return;
                        }
                        24 => {
                            self.start_open(None);
                            u.dirty();
                            return;
                        }
                        31 => {
                            self.start_save(u.shift(), false, None);
                            u.dirty();
                            return;
                        }
                        16 | 17 => {
                            self.request_close(u);
                            u.dirty();
                            return;
                        }
                        46 => {
                            if self.find_open && self.find_focus == FocusTarget::FindInput {
                                if !self.find_query.is_empty() {
                                    u.action = Action::Copy(self.find_query.clone());
                                }
                            } else if self.mode == Mode::Read || (self.mode == Mode::Split && self.reader_focused) {
                                if let Some(sel) = self.reader_selected_text() {
                                    u.action = Action::Copy(sel);
                                }
                            } else if let Some(sel) = self.editor.selected_text() {
                                u.action = Action::Copy(sel);
                            }
                            return;
                        }
                        47 => {
                            u.action = Action::Paste;
                            return;
                        }
                        45 if self.mode != Mode::Read && self.find_focus == FocusTarget::Body => {
                            if let Some(sel) = self.editor.selected_text() {
                                u.action = Action::Copy(sel);
                                self.editor.backspace();
                                self.on_editor_changed(now);
                                u.dirty();
                            }
                            return;
                        }
                        30 if self.find_focus == FocusTarget::Body => {
                            if self.mode == Mode::Read || (self.mode == Mode::Split && self.reader_focused) {
                                self.reader_sel = self.layout.full_selection();
                            } else {
                                self.editor.select_all();
                            }
                            u.dirty();
                            return;
                        }
                        44 if self.mode != Mode::Read && self.find_focus == FocusTarget::Body => {
                            let ok = if u.shift() {
                                self.editor.redo()
                            } else {
                                self.editor.undo()
                            };
                            if ok {
                                self.editor.ensure_cursor_visible(body.3);
                                self.on_editor_changed(now);
                                u.dirty();
                            }
                            return;
                        }
                        21 if self.mode != Mode::Read && self.find_focus == FocusTarget::Body => {
                            if self.editor.redo() {
                                self.editor.ensure_cursor_visible(body.3);
                                self.on_editor_changed(now);
                                u.dirty();
                            }
                            return;
                        }
                        _ => {}
                    }
                }

                // Typing in Find input
                if self.find_open && self.find_focus == FocusTarget::FindInput {
                    match key {
                        14 => {
                            self.find_query.pop();
                            self.recompute_search(true);
                            self.scroll_to_active_hit(body.3);
                            u.dirty();
                        }
                        _ if !u.ctrl() && !u.alt() && !text.is_empty() => {
                            let mut changed = false;
                            for ch in text.chars() {
                                if !ch.is_control() {
                                    self.find_query.push(ch);
                                    changed = true;
                                }
                            }
                            if changed {
                                self.recompute_search(true);
                                self.scroll_to_active_hit(body.3);
                                u.dirty();
                            }
                        }
                        _ => {}
                    }
                    return;
                }

                // Reader keyboard scrolling
                if self.mode == Mode::Read {
                    let max_s = (self.layout.total_height - body.3 as f32).max(0.0);
                    match key {
                        103 => self.reader_scroll_y = (self.reader_scroll_y - 48.0).clamp(0.0, max_s),
                        108 => self.reader_scroll_y = (self.reader_scroll_y + 48.0).clamp(0.0, max_s),
                        104 => self.reader_scroll_y = (self.reader_scroll_y - body.3 as f32 * 0.85).clamp(0.0, max_s),
                        109 => self.reader_scroll_y = (self.reader_scroll_y + body.3 as f32 * 0.85).clamp(0.0, max_s),
                        102 => self.reader_scroll_y = 0.0,
                        107 => self.reader_scroll_y = max_s,
                        _ => return,
                    }
                    u.dirty();
                    return;
                }

                // Editor keyboard handling
                let shift = u.shift();
                let ctrl = u.ctrl();
                match key {
                    105 => self.editor.move_left(shift, ctrl),
                    106 => self.editor.move_right(shift, ctrl),
                    103 => self.editor.move_vertical(-1, shift),
                    108 => self.editor.move_vertical(1, shift),
                    104 => self.editor.move_vertical(-16, shift),
                    109 => self.editor.move_vertical(16, shift),
                    102 => self.editor.move_home(shift, ctrl),
                    107 => self.editor.move_end(shift, ctrl),
                    14 => {
                        if self.editor.backspace() {
                            self.on_editor_changed(now);
                        }
                    }
                    111 => {
                        if self.editor.delete() {
                            self.on_editor_changed(now);
                        }
                    }
                    28 | 96 => {
                        if self.editor.insert_str("\n") {
                            self.on_editor_changed(now);
                        }
                    }
                    15 => {
                        if self.editor.insert_str("    ") {
                            self.on_editor_changed(now);
                        }
                    }
                    _ if !ctrl && !u.alt() && !text.is_empty() => {
                        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
                        if self.editor.insert_str(&clean) {
                            self.on_editor_changed(now);
                        }
                    }
                    _ => return,
                }
                self.editor.ensure_cursor_visible(body.3);
                if self.mode == Mode::Split {
                    self.sync_from_editor(body.3);
                }
                u.dirty();
            }
            _ => {}
        }
    }

    fn tick(&mut self, u: &mut Ui, now: Instant, fds: &mut Vec<libc::pollfd>) -> Instant {
        if self.title_dirty {
            self.title_dirty = false;
            u.action = Action::Title(self.title_text());
        }
        // Poll native XDG portal file chooser
        if let Some((rx, wake_r)) = &self.portal_rx {
            match rx.try_recv() {
                Ok(reply) => {
                    self.portal_rx = None;
                    match reply.result {
                        PortalResult::Selected(path) => {
                            if reply.save {
                                if self.write_to(&path) {
                                    if reply.after_close {
                                        u.quit = true;
                                    } else if let Some(open_p) = reply.after_open {
                                        self.load_file(&open_p);
                                    }
                                }
                            } else {
                                self.load_file(&path);
                            }
                        }
                        PortalResult::Cancelled => {}
                        PortalResult::Unavailable => {
                            self.dialog = Some(Dialog::file_picker(
                                reply.save,
                                reply.fallback_dir,
                                reply.fallback_name,
                                reply.after_close,
                                reply.after_open,
                            ));
                        }
                    }
                    u.dirty();
                }
                Err(mpsc::TryRecvError::Empty) => {
                    fds.push(libc::pollfd {
                        fd: wake_r.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    });
                }
                Err(mpsc::TryRecvError::Disconnected) => {
                    self.portal_rx = None;
                }
            }
        }
        // Poll decoded local images from background thread
        if let Some(rx) = &self.img_rx {
            let mut got = false;
            while let Ok((generation, url, img)) = rx.try_recv() {
                if generation == self.img_gen {
                    self.images.insert(url, img);
                    got = true;
                }
            }
            if got {
                self.layout_dirty = true;
                u.dirty();
            }
        }
        // Debounced live preview in split mode
        if let Some(due) = self.preview_due {
            if now >= due {
                self.refresh_parsed();
                u.dirty();
            } else {
                return due;
            }
        }
        now + Duration::from_secs(10)
    }

    fn draw(&mut self, u: &Ui, c: &mut Canvas) {
        c.rect(Rect(0, 0, u.width, u.height), BG);
        let ch = self.chrome_rects(u);
        let (left_pane, right_pane, split_x) = self.panes(u);

        // Ensure layouts are up to date
        if let Some(lp) = left_pane {
            self.editor.ensure_layout(c.font, lp.2, self.zoom, u.scale);
            self.editor.clamp_scroll(lp.3);
        }
        if let Some(rp) = right_pane {
            let (lm, rm) = reading_margins(rp.2);
            let col_w = (rp.2 - lm - rm).max(48);
            let size_or_zoom_changed = self.layout.col_width > 0
                && (self.layout.col_width != col_w
                    || self.layout.zoom_percent != self.zoom
                    || self.layout.scale != u.scale);
            if self.layout_dirty || size_or_zoom_changed {
                // Anchor the item & relative position currently at the top of the viewport
                // so resizing or zooming keeps the same text in view.
                let scroll_anchor = if !self.layout.items.is_empty() && self.reader_scroll_y > 0.5 {
                    let idx = self
                        .layout
                        .items
                        .partition_point(|it| it.y + it.h < self.reader_scroll_y)
                        .min(self.layout.items.len() - 1);
                    let it = &self.layout.items[idx];
                    let frac = ((self.reader_scroll_y - it.y) / it.h.max(1.0)).clamp(0.0, 1.0);
                    Some((it.item_index, frac))
                } else {
                    None
                };
                self.layout.rebuild(&self.parsed, c.font, col_w, self.zoom, u.scale, &self.images);
                self.layout_dirty = false;
                if let Some((item_idx, frac)) = scroll_anchor {
                    if let Some(it) = self.layout.items.get(item_idx) {
                        self.reader_scroll_y = (it.y + frac * it.h).max(0.0);
                    }
                }
                if self.find_open && self.mode != Mode::Edit {
                    self.recompute_search(false);
                }
                if let Some(anchor) = self.pending_anchor.take() {
                    self.jump_to_anchor(&anchor, rp.3);
                }
            }
            let max_s = (self.layout.total_height - rp.3 as f32).max(0.0);
            self.reader_scroll_y = self.reader_scroll_y.clamp(0.0, max_s);
        }

        // Draw top bar
        draw_top_bar(self, u, c, &ch);

        // Draw find bar if open
        if self.find_open {
            draw_find_bar(self, u, c, &ch);
        }

        // Draw main body
        if self.is_welcome() {
            draw_welcome(u, c, &ch, self.body_rect(u));
        } else {
            if let Some(lp) = left_pane {
                let hit = if self.find_open && self.mode == Mode::Edit {
                    self.editor_hits.get(self.find_index).copied()
                } else {
                    None
                };
                let focused = u.focus && self.find_focus == FocusTarget::Body && self.dialog.is_none();
                self.editor.draw(c, lp, self.zoom, focused, hit);
                let dragging_ed = matches!(self.scroll_drag, Some((false, _)));
                draw_scrollbar(c, lp, self.editor.scroll_y, self.editor.total_height, u.cursor, dragging_ed);
            }
            if let Some(sx) = split_x {
                let body = self.body_rect(u);
                c.rect(Rect(sx, body.1, 1, body.3), SEP_COLOR);
            }
            if let Some(rp) = right_pane {
                let hit = if self.find_open && self.mode != Mode::Edit {
                    self.reader_hits.get(self.find_index)
                } else {
                    None
                };
                self.layout.draw(c, rp, self.reader_scroll_y, &self.images, hit, self.reader_sel);
                let dragging_rd = matches!(self.scroll_drag, Some((true, _)));
                draw_scrollbar(c, rp, self.reader_scroll_y, self.layout.total_height, u.cursor, dragging_rd);
            }
        }

        // Draw right-click context menu if open
        if let Some(menu) = &self.menu {
            menu.draw(c, u.width, u.height, u.cursor);
        }

        // Draw modal dialog if active
        if let Some(dlg) = &self.dialog {
            dlg.draw(c, u.width, u.height, u.cursor);
        }
    }
}

fn draw_top_bar(app: &MdApp, u: &Ui, c: &mut Canvas, ch: &Chrome) {
    c.rect(Rect(0, BAR_H - 1, u.width, 1), BAR_BORDER);

    // Open button + filename
    let hov_open = app.dialog.is_none() && ch.open.has(u.cursor.0, u.cursor.1);
    if hov_open {
        c.rounded(ch.open, 7, BTN_HOVER);
    }
    icons::draw_icon(c, "open", ch.open, 17, if hov_open { 0xffffff } else { ICON_IDLE });
    let title = app.title_text();
    c.text_box(ch.name, &title, Face::SansSemi, 13.0, 0xeeeeee, -1, true);

    // Mode segmented pill (hidden for .txt)
    if !app.doc.plain() {
        c.rounded(ch.modes_pill, 8, PILL_BG);
        for ((r, m), kind) in ch
            .modes
            .iter()
            .zip([Mode::Read, Mode::Edit, Mode::Split])
            .zip(["read", "edit", "split"])
        {
            let selected = app.mode == m;
            let hov = app.dialog.is_none() && r.has(u.cursor.0, u.cursor.1);
            if selected {
                c.rounded(*r, 7, SELECTED_BG);
            } else if hov {
                c.rounded(*r, 7, BTN_HOVER);
            }
            let fg = if selected {
                SELECTED_FG
            } else if hov {
                0xffffff
            } else {
                ICON_IDLE
            };
            icons::draw_icon(c, kind, *r, 17, fg);
        }
    }

    // Zoom pill
    c.rounded(ch.zoom_pill, 8, PILL_BG);
    let draw_zbtn = |c: &mut Canvas, r: Rect, label: &str, px: f32, enabled: bool, bold: bool| {
        let hov = enabled && app.dialog.is_none() && r.has(u.cursor.0, u.cursor.1);
        if hov {
            c.rounded(r, 7, BTN_HOVER);
        }
        let fg = if !enabled {
            ICON_DISABLED
        } else if hov || bold {
            0xeeeeee
        } else {
            ICON_IDLE
        };
        let face = if bold { Face::SansSemi } else { Face::Sans };
        c.text_box(r, label, face, px, fg, 0, false);
    };
    draw_zbtn(c, ch.zoom_less, "−", 15.0, app.zoom > 60, false);
    let pct = format!("{}%", app.zoom);
    draw_zbtn(c, ch.zoom_reset, &pct, 12.0, true, true);
    draw_zbtn(c, ch.zoom_more, "+", 15.0, app.zoom < 200, false);

    // Right action buttons
    let right_btns = [
        (ch.find, "find", true),
        (ch.save, "save", app.dirty),
        (ch.min, "min", true),
        (ch.max, "max", true),
        (ch.close, "close", true),
    ];
    for (r, kind, enabled) in right_btns {
        let hov = enabled && app.dialog.is_none() && r.has(u.cursor.0, u.cursor.1);
        if hov {
            c.rounded(r, 7, BTN_HOVER);
        }
        let fg = if !enabled {
            ICON_DISABLED
        } else if hov {
            0xffffff
        } else {
            ICON_IDLE
        };
        icons::draw_icon(c, kind, r, 17, fg);
    }
}

fn draw_find_bar(app: &MdApp, u: &Ui, c: &mut Canvas, ch: &Chrome) {
    c.rect(Rect(0, BAR_H, u.width, FIND_H), BG);
    c.rect(Rect(0, BAR_H + FIND_H - 1, u.width, 1), 0x292929);

    let focused = app.find_focus == FocusTarget::FindInput && app.dialog.is_none();
    c.rounded_border(
        ch.f_input,
        7,
        0x202022,
        if focused { 0x757575 } else { 0x383838 },
    );
    let inner = Rect(ch.f_input.0 + 10, ch.f_input.1, ch.f_input.2 - 20, ch.f_input.3);
    if app.find_query.is_empty() {
        c.text_box(inner, "Buscar en el documento", Face::Sans, 13.5, 0x777777, -1, false);
    } else {
        c.text_box(inner, &app.find_query, Face::Sans, 13.5, 0xeeeeee, -1, false);
    }
    if focused {
        let tw = c.font.measure(&app.find_query, Face::Sans, 13.5, c.k);
        let cx = (inner.0 as f32 + tw).min(inner.right() as f32 - 2.0).round() as i32;
        c.rect(Rect(cx, ch.f_input.1 + 6, 1, ch.f_input.3 - 12), 0xffffff);
    }

    let n = app.hit_count();
    let count_str = if app.find_query.is_empty() {
        String::new()
    } else if n == 0 {
        "Sin resultados".into()
    } else {
        format!("{} de {}", app.find_index + 1, n)
    };
    c.text_box(ch.f_count, &count_str, Face::Sans, 13.0, 0xbbbbbb, 1, false);

    for (r, kind, enabled) in [
        (ch.f_prev, "prev", n > 1),
        (ch.f_next, "next", n > 1),
        (ch.f_close, "close", true),
    ] {
        let hov = enabled && app.dialog.is_none() && r.has(u.cursor.0, u.cursor.1);
        if hov {
            c.rounded(r, 7, BTN_HOVER);
        }
        let fg = if !enabled {
            ICON_DISABLED
        } else if hov {
            0xffffff
        } else {
            ICON_IDLE
        };
        icons::draw_icon(c, kind, r, 17, fg);
    }
}

fn draw_welcome(u: &Ui, c: &mut Canvas, ch: &Chrome, body: Rect) {
    let cy = body.1 + body.3 / 2;
    icons::draw_icon(c, "mark", Rect((u.width - 62) / 2, cy - 92, 62, 62), 62, 0xeeeeee);
    c.text_box(
        Rect(20, cy - 22, u.width - 40, 32),
        "Abrir un documento",
        Face::SansBold,
        23.0,
        0xeeeeee,
        0,
        false,
    );
    c.text_box(
        Rect(20, cy + 16, u.width - 40, 24),
        "Arrastra un archivo .md o .txt aquí o pulsa Ctrl+O.",
        Face::Sans,
        15.0,
        0xaaaaaa,
        0,
        false,
    );
    let hov = ch.pick.has(u.cursor.0, u.cursor.1);
    c.rounded(ch.pick, 7, if hov { 0xffffff } else { SELECTED_BG });
    c.text_box(ch.pick, "Abrir archivo", Face::SansSemi, 14.0, SELECTED_FG, 0, false);
}

struct ScrollbarGeom {
    hot: Rect,
    track: Rect,
    thumb_y: i32,
    thumb_h: i32,
}

fn scrollbar_geom(pane: Rect, scroll_y: f32, total_h: f32) -> Option<ScrollbarGeom> {
    if total_h <= pane.3 as f32 + 2.0 || pane.3 < 32 {
        return None;
    }
    let ratio = (pane.3 as f32 / total_h).clamp(0.05, 1.0);
    let thumb_h = (pane.3 as f32 * ratio).max(32.0).round() as i32;
    let max_s = (total_h - pane.3 as f32).max(1.0);
    let frac = (scroll_y / max_s).clamp(0.0, 1.0);
    let thumb_y = pane.1 + ((pane.3 - thumb_h) as f32 * frac).round() as i32;
    let hot = Rect(pane.right() - 18, pane.1, 18, pane.3);
    let track = Rect(pane.right() - 14, pane.1, 14, pane.3);
    Some(ScrollbarGeom {
        hot,
        track,
        thumb_y,
        thumb_h,
    })
}

fn draw_scrollbar(
    c: &mut Canvas,
    pane: Rect,
    scroll_y: f32,
    total_h: f32,
    cursor: (i32, i32),
    dragging: bool,
) {
    let Some(g) = scrollbar_geom(pane, scroll_y, total_h) else {
        return;
    };
    let expanded = dragging || g.hot.has(cursor.0, cursor.1);
    if expanded {
        // Subtle Adwaita expanded overlay track + wider bright thumb
        c.rect_alpha(g.track, 0x26262a, 180);
        let thumb_r = Rect(pane.right() - 11, g.thumb_y + 3, 7, (g.thumb_h - 6).max(20));
        let col = if dragging {
            0xd4d4d8
        } else if thumb_r.has(cursor.0, cursor.1) {
            0xb8b8be
        } else {
            0x96969c
        };
        c.rounded(thumb_r, 3, col);
    } else {
        // Thin resting overlay thumb
        let thumb_r = Rect(pane.right() - 7, g.thumb_y + 3, 3, (g.thumb_h - 6).max(20));
        c.rounded(thumb_r, 1, 0x56565c);
    }
}

fn main() {
    let start = Instant::now();
    let mut args = std::env::args_os().skip(1);
    let mut bench = false;
    let mut preview: Option<(u64, String)> = None;
    let mut init_mode: Option<Mode> = None;
    let mut init_find: Option<String> = None;
    let mut init_zoom: Option<i32> = None;
    let mut path: Option<PathBuf> = None;
    let mut anchor: Option<String> = None;

    while let Some(arg) = args.next() {
        let s = arg.to_string_lossy();
        match s.as_ref() {
            "--bench" => bench = true,
            "--preview" => {
                let ms = args
                    .next()
                    .and_then(|v| v.to_string_lossy().parse::<u64>().ok())
                    .unwrap_or(50);
                if let Some(out) = args.next() {
                    preview = Some((ms, out.to_string_lossy().into_owned()));
                }
            }
            "--mode" => {
                if let Some(m) = args.next() {
                    init_mode = match m.to_string_lossy().as_ref() {
                        "read" => Some(Mode::Read),
                        "edit" => Some(Mode::Edit),
                        "split" => Some(Mode::Split),
                        _ => None,
                    };
                }
            }
            "--find" => {
                init_find = args.next().map(|v| v.to_string_lossy().into_owned());
            }
            "--zoom" => {
                init_zoom = args
                    .next()
                    .and_then(|v| v.to_string_lossy().parse::<i32>().ok());
            }
            _ => {
                if path.is_none() {
                    path = Some(PathBuf::from(arg));
                } else if anchor.is_none() {
                    anchor = Some(s.into_owned());
                }
            }
        }
    }

    let mut app = MdApp::new();
    if let Some(p) = path {
        app.load_file(&p);
    }
    if let Some(m) = init_mode {
        app.set_mode(m);
    }
    if let Some(z) = init_zoom {
        app.zoom = z.clamp(60, 200);
        app.layout_dirty = true;
    }
    if let Some(q) = init_find {
        app.find_open = true;
        app.find_query = q;
        app.find_focus = FocusTarget::FindInput;
    }
    app.pending_anchor = anchor;

    let title = app.title_text();
    let opt = Options {
        title: &title,
        id: "md",
        size: (880, 650),
        min: (480, 360),
        bench: bench.then_some(start),
        preview: preview.map(|(ms, p)| (start + Duration::from_millis(ms), p)),
    };
    if let Err(e) = md_wayland::run(app, opt) {
        eprintln!("MD: {e}");
        std::process::exit(1);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn column_width_parity() {
        let mut old = 0;
        for w in 1..=4096 {
            let (left, right) = reading_margins(w);
            let col = w - left - right;
            assert!((0..=1).contains(&(col - old)));
            assert!((left - right).abs() <= 1);
            assert!(col <= 840);
            if w >= 977 {
                assert_eq!(col, 840);
            }
            old = col;
        }
        assert_eq!(reading_margins(880), (61, 62));
        assert_eq!(reading_margins(440), (30, 31));
    }

    #[test]
    fn save_and_detect_conflicts() {
        let path = std::env::temp_dir().join(format!("md-zero-{}.md", std::process::id()));
        fs::write(&path, "\u{feff}# Hola\r\n").unwrap();
        let (mut doc, source) = Document::load(&path).unwrap();
        assert_eq!(source, "# Hola\n");
        doc.write(&path, "# Adiós\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}# Adiós\r\n");
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&path, "cambio externo").unwrap();
        assert!(doc.write(&path, "otro texto").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "cambio externo");
        let _ = fs::remove_file(path);
    }

    #[test]
    fn markdown_autolinks_and_tables() {
        let doc = markdown::parse(
            "Café [1] (https://github.com/Maxdesigna7x/MD). www.example.org y `https://example.net`\n\n| A | B |\n| --- | ---: |\n| café | **sí** |",
        );
        assert_eq!(doc.items.len(), 2);
        if let markdown::DocItem::Paragraph { runs, .. } = &doc.items[0] {
            let links: Vec<_> = runs.iter().filter_map(|r| r.style.link.as_deref()).collect();
            assert_eq!(
                links,
                vec!["https://github.com/Maxdesigna7x/MD", "https://www.example.org"]
            );
        } else {
            panic!("expected paragraph");
        }
    }

    #[test]
    fn editor_undo_redo_and_search() {
        let mut ed = Editor::default();
        ed.set_text("Hola mundo\nCafé y té");
        ed.cursor = 4;
        ed.anchor = 4;
        assert!(ed.insert_str(" querido"));
        assert_eq!(ed.text, "Hola querido mundo\nCafé y té");
        assert!(ed.undo());
        assert_eq!(ed.text, "Hola mundo\nCafé y té");
        assert!(ed.redo());
        assert_eq!(ed.text, "Hola querido mundo\nCafé y té");
        let hits = ed.search("CAFÉ");
        assert_eq!(hits.len(), 1);
    }

    #[test]
    fn double_click_selects_word_in_both_editors() {
        let mut font = md_wayland::paint::FontAtlas::new();
        let width = font.advance('M', Face::Mono, 15.0, 1).max(4.0);
        let mut ui = Ui {
            width: 900,
            height: 600,
            scale: 1,
            cursor: (0, 0),
            cursor_kind: CursorKind::Default,
            mods: 0,
            max: false,
            quit: false,
            redraw: false,
            action: Action::None,
            min: (320, 240),
            focus: true,
        };
        for mode in [Mode::Edit, Mode::Split] {
            let mut app = MdApp::new();
            app.mode = mode;
            app.editor.set_text("**canción**, otra");
            let pane = app.panes(&ui).0.unwrap();
            app.editor.ensure_layout(&mut font, pane.2, 100, 1);
            // Right half of the last letter, where a single click lands after it.
            ui.cursor = (pane.0 + 36 + (8.8 * width) as i32, pane.1 + 30);
            ui.mods = 0;
            let click = |app: &mut MdApp, ui: &mut Ui| {
                app.input(ui, Input::Button(272, true));
                app.input(ui, Input::Motion);
                app.input(ui, Input::Button(272, false));
            };
            click(&mut app, &mut ui);
            assert_eq!(app.editor.cursor, 9);
            assert_eq!(app.editor.selection_range(), None);
            app.last_editor_click.as_mut().unwrap().0 -= Duration::from_secs(1);
            click(&mut app, &mut ui);
            assert_eq!(app.editor.selection_range(), None);
            ui.cursor.0 -= 1;
            click(&mut app, &mut ui);
            assert_eq!(app.editor.selected_text().as_deref(), Some("canción"));
            assert!(!app.dirty);
            click(&mut app, &mut ui);
            assert_eq!(app.editor.selection_range(), None);
            ui.mods = 1;
            click(&mut app, &mut ui);
            assert_eq!(app.editor.selection_range(), None);
        }
    }
}
