mod blocks;
mod find;
mod icons;
mod images;
mod reflow;
mod render;
mod scroll;
mod zoom;
use gtk4::{
    self as gtk, Orientation::Horizontal, ResponseType as Response, gdk, gio, glib, prelude::*,
};
use icons::button;
use std::{
    cell::{Cell, RefCell},
    path::{Path, PathBuf},
    rc::Rc,
    time::{Duration, Instant},
};

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    Read,
    Edit,
    Split,
}
use Mode::*;

#[derive(Default)]
struct Document {
    path: Option<PathBuf>,
    etag: Option<glib::GString>,
    crlf: bool,
    bom: bool,
}
impl Document {
    fn plain(&self) -> bool {
        self.path
            .as_deref()
            .and_then(Path::extension)
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
    }

    fn load(path: &Path) -> Result<(Self, String), String> {
        if !path.is_file() {
            return Err("Selecciona un archivo local.".into());
        }
        let (bytes, etag) = gio::File::for_path(path)
            .load_contents(gio::Cancellable::NONE)
            .map_err(|e| e.to_string())?;
        let raw = std::str::from_utf8(&bytes).map_err(|_| "El archivo debe estar en UTF-8.")?;
        if raw.contains('\0') {
            return Err("El archivo contiene datos binarios.".into());
        }
        let text = raw.strip_prefix('\u{feff}').unwrap_or(raw);
        let crlf = text.contains("\r\n")
            && text.lines().count()
                == text.matches("\r\n").count() + usize::from(!text.ends_with('\n'));
        Ok((
            Self {
                path: Some(path.into()),
                etag,
                crlf,
                bom: raw.len() != text.len(),
            },
            if crlf {
                text.replace("\r\n", "\n")
            } else {
                text.into()
            },
        ))
    }
    fn write(&mut self, path: &Path, text: &str) -> Result<(), String> {
        let mut out = if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text.to_owned()
        };
        if self.bom {
            out.insert(0, '\u{feff}')
        }
        let etag = if self.path.as_deref() == Some(path) {
            self.etag.as_deref()
        } else {
            None
        };
        let result = gio::File::for_path(path).replace_contents(
            out.as_bytes(),
            etag,
            false,
            gio::FileCreateFlags::NONE,
            gio::Cancellable::NONE,
        );
        self.etag = result.map_err(|e| {
            if e.matches(gio::IOErrorEnum::WrongEtag) {
                "El archivo cambió en otra aplicación. Usa Ctrl+Mayús+S para guardar una copia."
                    .into()
            } else {
                e.to_string()
            }
        })?;
        self.path = Some(path.into());
        Ok(())
    }
}
// Round the total padding once. With equal margins an odd window width
// would make the reading column oscillate by one pixel on every step.
fn reading_margins(width: i32) -> (i32, i32) {
    let padding = (width - 840).max(width * 14 / 100).max(28).min(width);
    (padding / 2, padding - padding / 2)
}
struct App {
    preview_dirty: Cell<bool>,
    read_flow: Rc<reflow::Reflow>,
    edit_flow: Rc<reflow::Reflow>,
    zoom: zoom::Zoom,
    column_width: Cell<i32>,
    sync: scroll::Sync,
    find: find::Find,
    weak: std::rc::Weak<App>,
    panels: RefCell<Vec<blocks::Slot>>,
    panels_queued: Cell<bool>,
    illustrations: RefCell<Vec<(i32, String)>>,
    win: gtk::Window,
    name: gtk::Label,
    doc: RefCell<Document>,
    editor: gtk::TextView,
    reader: gtk::TextView,
    left: gtk::ScrolledWindow,
    right: gtk::ScrolledWindow,
    welcome: gtk::Box,
    panes: gtk::Paned,
    modes: gtk::Box,
    buttons: [gtk::Button; 3],
    save_btn: gtk::Button,
    mode: Cell<Mode>,
    dirty: Cell<bool>,
    pending: RefCell<Option<glib::SourceId>>,
    links: RefCell<render::Links>,
    images: images::Images,
    loop_: glib::MainLoop,
    closing: Cell<bool>,
}
impl App {
    fn title(&self) {
        let d = self.doc.borrow();
        let file = d
            .path
            .as_deref()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            .unwrap_or(if self.dirty.get() {
                "Sin título.md"
            } else {
                "MD"
            });
        let label = format!("{}{}", if self.dirty.get() { "●  " } else { "" }, file);
        self.name.set_text(&label);
        self.win.set_title(Some(&label));
        self.save_btn.set_sensitive(self.dirty.get());
    }
    fn source(&self) -> glib::GString {
        let b = self.editor.buffer();
        b.text(&b.start_iter(), &b.end_iter(), true)
    }
    fn refresh(&self) {
        if let Some(id) = self.pending.borrow_mut().take() {
            id.remove()
        }
        self.queue_sync();
        let adj = self.right.vadjustment();
        let pos = adj.value();
        let (links, images, panels) = if self.doc.borrow().plain() {
            // Release the previous Markdown preview without duplicating the TXT buffer.
            self.reader.buffer().set_text("");
            self.sync.anchors.borrow_mut().clear();
            (Vec::new(), Vec::new(), Vec::new())
        } else {
            render::render(&self.reader, &self.source(), &self.weak)
        };
        self.preview_dirty.set(false);
        self.read_flow.heavy.set(
            self.reader.buffer().char_count() > 32_000
                || panels.len() > 8
                || panels.iter().map(|p| p.cells).sum::<usize>() > 48
                || !images.is_empty(),
        );
        self.links.replace(links);
        self.panels.replace(panels);
        self.illustrations.replace(images);
        self.column_width.set(0);
        let w = self.right.hadjustment().page_size() as i32;
        self.layout(if w > 0 { w } else { 880 });
        adj.set_value(pos);
        self.search(false);
    }
    fn layout(&self, width: i32) {
        if width <= 0 {
            return;
        }
        let (left, right) = reading_margins(width);
        self.reader.set_left_margin(left);
        self.reader.set_right_margin(right);
        let column = (width - left - right).max(48);
        // Moving the column does not require remeasuring tables or decoding images.
        if self.column_width.replace(column) == column {
            return;
        }
        self.resize_panels();
        self.images.show(
            &self.reader.buffer(),
            self.doc.borrow().path.as_deref(),
            self.illustrations.borrow().clone(),
            column - 2,
        );
    }
    fn link_at(&self, x: f64, y: f64) -> Option<usize> {
        let (x, y) =
            self.reader
                .window_to_buffer_coords(gtk::TextWindowType::Widget, x as i32, y as i32);
        // Hit-test the character itself, including the right half of the final glyph.
        let (iter, _) = self.reader.iter_at_position(x, y)?;
        let pos = iter.offset();
        let links = self.links.borrow();
        let i = links.partition_point(|(_, end, _)| *end <= pos);
        links
            .get(i)
            .filter(|(start, _, _)| *start <= pos)
            .map(|_| i)
    }
    fn hover(&self, position: Option<(f64, f64)>) {
        let link = position.and_then(|(x, y)| self.link_at(x, y)).is_some();
        let name = if link { "pointer" } else { "text" };
        if self.reader.cursor().and_then(|c| c.name()).as_deref() != Some(name) {
            self.reader.set_cursor_from_name(Some(name));
        }
    }
    fn follow(&self, url: &str) {
        use std::ffi::OsStr;
        let spawn = |args: &[&OsStr]| {
            if let Err(e) = gio::Subprocess::newv(args, gio::SubprocessFlags::NONE) {
                self.error(&e.to_string())
            }
        };
        if url.starts_with("https://") || url.starts_with("http://") {
            if let Some(browser) = gio::AppInfo::default_for_uri_scheme("https") {
                let exe = browser.executable();
                let name = exe.file_name().unwrap_or_default().to_string_lossy();
                let flag = match name.as_ref() {
                    "google-chrome-stable"
                    | "google-chrome"
                    | "chromium"
                    | "brave-browser"
                    | "chromium-browser" => "--new-window",
                    "firefox" | "firefox-esr" => "-new-window",
                    _ => "",
                };
                if !flag.is_empty() {
                    spawn(&[exe.as_os_str(), flag.as_ref(), url.as_ref()]);
                    return;
                }
            }
            if let Err(e) = gio::AppInfo::launch_default_for_uri(url, gio::AppLaunchContext::NONE) {
                self.error(&e.to_string())
            }
            return;
        }
        let doc = self.doc.borrow();
        let Some(current) = doc.path.as_deref() else {
            return;
        };
        let Some(raw) =
            glib::uri_unescape_string(url.split(['#', '?']).next().unwrap_or(""), None::<&str>)
        else {
            return;
        };
        let file = if raw.is_empty() {
            current.to_owned()
        } else if raw.starts_with("file://") {
            let Some(path) = gio::File::for_uri(&raw).path() else {
                return;
            };
            path
        } else {
            current
                .parent()
                .unwrap_or(Path::new("."))
                .join(raw.as_str())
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
                spawn(&[exe.as_os_str(), file.as_os_str(), anchor.as_ref()])
            }
        }
    }
    fn jump(&self, anchor: &str) {
        let Some(anchor) = glib::uri_unescape_string(anchor, None::<&str>) else {
            return;
        };
        let buf = self.reader.buffer();
        let mut it = buf.start_iter();
        loop {
            if it
                .tags()
                .iter()
                .any(|t| matches!(t.name().as_deref(), Some("h1" | "h2" | "h3")))
            {
                let mut end = it;
                end.forward_to_line_end();
                let title = buf.text(&it, &end, true);
                let slug: String = title
                    .to_lowercase()
                    .chars()
                    .filter(|c| c.is_alphanumeric() || matches!(c, ' ' | '-' | '_'))
                    .map(|c| if c == ' ' { '-' } else { c })
                    .collect();
                if slug == anchor.to_lowercase() {
                    self.reader.scroll_to_iter(&mut it, 0., true, 0., 0.);
                    return;
                }
            }
            if !it.forward_line() {
                break;
            }
        }
    }
    fn mode(&self, m: Mode) {
        let plain = self.doc.borrow().plain();
        self.modes.set_visible(!plain);
        self.modes.set_sensitive(!plain);
        let m = if plain { Edit } else { m };
        let prev = self.mode.replace(m);
        let empty =
            self.doc.borrow().path.is_none() && self.editor.buffer().char_count() == 0 && m == Read;
        if prev != m {
            self.read_flow.reset();
            self.edit_flow.reset();
        }
        self.welcome.set_visible(empty);
        self.panes.set_visible(!empty);
        self.left.set_visible(m != Read);
        self.right.set_visible(m != Edit);
        for (b, kind) in self.buttons.iter().zip([Read, Edit, Split]) {
            if kind == m {
                b.add_css_class("selected")
            } else {
                b.remove_css_class("selected")
            }
            b.child().unwrap().queue_draw();
        }

        if m == Split && prev != Split {
            self.enter_split(prev);
            self.panes.set_position(self.win.width().max(600) / 2)
        }
        if m != Edit && self.preview_dirty.get() {
            self.refresh();
        } else {
            if let Some(id) = self.pending.take() {
                id.remove()
            }

            self.search(false)
        }
        if m != Read {
            self.editor.grab_focus();
        } else if !empty {
            self.reader.grab_focus();
        }
    }
    fn error(&self, msg: &str) {
        let d = gtk::MessageDialog::builder()
            .transient_for(&self.win)
            .modal(true)
            .text("MD")
            .secondary_text(msg)
            .buttons(gtk::ButtonsType::Close)
            .build();
        d.connect_response(|d, _| d.close());
        d.present();
    }
    async fn choose(&self, save: bool) -> Option<PathBuf> {
        let dlg = gtk::FileChooserNative::new(
            Some(if save {
                "Guardar como"
            } else {
                "Abrir documento"
            }),
            Some(&self.win),
            if save {
                gtk::FileChooserAction::Save
            } else {
                gtk::FileChooserAction::Open
            },
            Some(if save { "Guardar" } else { "Abrir" }),
            Some("Cancelar"),
        );
        dlg.set_modal(true);
        if save {
            let doc = self.doc.borrow();
            let name = doc
                .path
                .as_deref()
                .and_then(Path::file_name)
                .and_then(|n| n.to_str())
                .unwrap_or(if doc.plain() {
                    "Documento.txt"
                } else {
                    "Documento.md"
                });
            dlg.set_current_name(name)
        }
        if dlg.run_future().await != Response::Accept {
            return None;
        }
        let path = dlg.file().and_then(|f| f.path());
        if path.is_none() {
            self.error("Selecciona un archivo local.")
        }
        path
    }
    async fn save(&self, copy: bool) -> bool {
        let mut path = self.doc.borrow().path.clone();
        if copy || path.is_none() {
            path = self.choose(true).await
        }
        let Some(path) = path else { return false };
        let was_plain = self.doc.borrow().plain();
        let result = self.doc.borrow_mut().write(&path, &self.source());
        if let Err(msg) = result {
            self.error(&msg);
            return false;
        }
        self.dirty.set(false);
        self.title();
        if was_plain != self.doc.borrow().plain() {
            self.mode(Edit);
            self.refresh();
        }
        true
    }
    async fn confirm(&self) -> bool {
        if !self.dirty.get() {
            return true;
        }
        let dlg = gtk::MessageDialog::builder()
            .transient_for(&self.win)
            .modal(true)
            .text("¿Guardar los cambios?")
            .secondary_text("Si los descartas, se perderán las ediciones sin guardar.")
            .build();
        dlg.add_buttons(&[
            ("Cancelar", Response::Cancel),
            ("Descartar", Response::No),
            ("Guardar", Response::Yes),
        ]);
        dlg.set_default_response(Response::Yes);
        let r = dlg.run_future().await;
        dlg.close();
        match r {
            Response::No => true,
            Response::Yes => self.save(false).await,
            _ => false,
        }
    }
    fn load(&self, path: &Path) {
        match Document::load(path) {
            Ok((d, text)) => {
                self.read_flow.reset();
                self.edit_flow.reset();
                self.doc.replace(d);
                let buf = self.editor.buffer();
                buf.set_enable_undo(false);
                buf.set_text(&text);
                buf.set_enable_undo(true);
                buf.place_cursor(&buf.start_iter());
                self.dirty.set(false);
                self.title();
                let initial = if self.doc.borrow().plain() {
                    Edit
                } else {
                    Read
                };
                self.mode.set(initial);
                self.refresh();
                self.mode(initial);
                for pane in [&self.left, &self.right] {
                    pane.vadjustment().set_value(0.)
                }
            }
            Err(msg) => self.error(&msg),
        }
    }
    fn open(self: &Rc<Self>, path: Option<PathBuf>) {
        let app = self.clone();
        glib::spawn_future_local(async move {
            let path = match path {
                Some(p) => p,
                None => {
                    let Some(p) = app.choose(false).await else {
                        return;
                    };
                    p
                }
            };
            if app.confirm().await {
                app.load(&path)
            }
        });
    }
    fn save_async(self: &Rc<Self>, copy: bool) {
        let a = self.clone();
        glib::spawn_future_local(async move {
            a.save(copy).await;
        });
    }
}

fn pane(edit: bool) -> (gtk::ScrolledWindow, gtk::TextView) {
    let v = gtk::TextView::builder()
        .editable(edit)
        .cursor_visible(edit)
        .wrap_mode(gtk::WrapMode::WordChar)
        .left_margin(36)
        .right_margin(36)
        .top_margin(if edit { 25 } else { 32 })
        .bottom_margin(56)
        .pixels_inside_wrap(5)
        .pixels_below_lines(if edit { 4 } else { 10 })
        .build();
    v.add_css_class(if edit { "editor" } else { "reader" });
    v.buffer().set_enable_undo(edit);
    if !edit {
        render::styles(&v.buffer())
    }
    (
        gtk::ScrolledWindow::builder()
            .child(&v)
            .hexpand(true)
            .vexpand(true)
            .hscrollbar_policy(gtk::PolicyType::External)
            .build(),
        v,
    )
}
fn build() -> Rc<App> {
    let win = gtk::Window::builder()
        .default_width(880)
        .default_height(650)
        .title("MD")
        .build();
    let bar = gtk::CenterBox::new();
    bar.add_css_class("bar");
    let start = gtk::Box::new(Horizontal, 2);
    let open = button("open", "Abrir archivo (Ctrl+O)");
    start.append(&open);
    let name = gtk::Label::builder()
        .label("MD")
        .max_width_chars(24)
        .ellipsize(gtk::pango::EllipsizeMode::Middle)
        .build();
    name.add_css_class("name");
    start.append(&name);
    bar.set_start_widget(Some(&start));
    let modes = gtk::Box::new(Horizontal, 2);
    modes.add_css_class("modes");
    let buttons = [
        button("read", "Lectura (Ctrl+1)"),
        button("edit", "Escritura (Ctrl+2)"),
        button("split", "Vista dividida (Ctrl+3)"),
    ];
    for b in &buttons {
        modes.append(b)
    }
    bar.set_center_widget(Some(&modes));
    let end = gtk::Box::new(Horizontal, 3);
    let zoom = zoom::Zoom::new();
    end.append(&zoom.bar);
    let find_btn = button("find", "Buscar (Ctrl+F)");
    let save_btn = button("save", "Guardar (Ctrl+S)");
    let min = button("min", "Minimizar");
    let max = button("max", "Maximizar o restaurar");
    let close = button("close", "Cerrar (Esc)");
    for b in [&find_btn, &save_btn, &min, &max, &close] {
        end.append(b)
    }
    bar.set_end_widget(Some(&end));
    let handle = gtk::WindowHandle::new();
    handle.set_child(Some(&bar));
    win.set_titlebar(Some(&handle));
    let body = gtk::Box::new(gtk::Orientation::Vertical, 0);
    win.set_child(Some(&body));
    let find = find::Find::new();
    body.append(&find.bar);
    let welcome = gtk::Box::new(gtk::Orientation::Vertical, 12);
    welcome.set_valign(gtk::Align::Center);
    welcome.set_vexpand(true);
    welcome.set_halign(gtk::Align::Center);
    welcome.append(&icons::icon("mark", 62));
    let heading = gtk::Label::new(Some("Abrir un documento"));
    heading.add_css_class("welcome");
    let caption = gtk::Label::new(Some("Arrastra un archivo .md o .txt aquí o pulsa Ctrl+O."));
    caption.add_css_class("caption");
    let pick = gtk::Button::with_label("Abrir archivo");
    pick.add_css_class("primary");
    pick.set_halign(gtk::Align::Center);
    pick.set_margin_top(14);
    for label in [&heading, &caption] {
        welcome.append(label)
    }
    welcome.append(&pick);
    body.append(&welcome);
    let (left, editor) = pane(true);
    let (right, reader) = pane(false);
    let panes = gtk::Paned::new(Horizontal);
    let read_flow = Rc::new(reflow::Reflow::default());
    let edit_flow = Rc::new(reflow::Reflow::default());
    panes.set_start_child(Some(&edit_flow.wrap(&left)));
    panes.set_end_child(Some(&read_flow.wrap(&right)));
    body.append(&panes);
    let app = Rc::new_cyclic(|weak| App {
        zoom,
        find,
        preview_dirty: Cell::new(false),
        read_flow,
        edit_flow,
        column_width: Cell::new(0),
        sync: Default::default(),
        weak: weak.clone(),
        panels: Default::default(),
        panels_queued: Cell::new(false),
        illustrations: Default::default(),
        win,
        doc: Default::default(),
        name,
        panes,
        welcome,
        left,
        right,
        reader,
        editor,
        modes,
        buttons,
        save_btn,
        mode: Cell::new(Read),
        dirty: Cell::new(false),
        pending: Default::default(),
        links: Default::default(),
        images: Default::default(),
        closing: Cell::new(false),
        loop_: glib::MainLoop::new(None, false),
    });
    let bind = |b: &gtk::Button, f: fn(&Rc<App>)| {
        let a = app.clone();
        b.connect_clicked(move |_| f(&a));
    };
    bind(&app.zoom.less, |a| a.zoom_by(-10));
    bind(&app.zoom.more, |a| a.zoom_by(10));
    bind(&app.zoom.reset, |a| a.zoom_by(0));
    let weak = app.weak.clone();
    app.right.vadjustment().connect_value_changed(move |_| {
        if let Some(a) = weak.upgrade() {
            a.queue_panels()
        }
    });
    let weak = app.weak.clone();
    app.right.vadjustment().connect_changed(move |_| {
        if let Some(a) = weak.upgrade() {
            a.queue_panels()
        }
    });
    app.connect_scroll();
    app.find.connect(&app);
    bind(&find_btn, |a| {
        if a.find.visible() {
            a.hide_find()
        } else {
            a.show_find()
        }
    });
    bind(&open, |a| a.open(None));
    bind(&pick, |a| a.open(None));
    bind(&app.save_btn, |a| a.save_async(false));
    bind(&min, |a| a.win.minimize());
    bind(&max, |a| {
        if a.win.is_maximized() {
            a.win.unmaximize()
        } else {
            a.win.maximize()
        }
    });
    bind(&close, |a| a.win.close());
    for (b, m) in app.buttons.iter().zip([Read, Edit, Split]) {
        let a = app.clone();
        b.connect_clicked(move |_| a.mode(m));
    }
    let a = app.clone();
    app.editor.buffer().connect_changed(move |buf| {
        a.preview_dirty.set(true);
        a.edit_flow.heavy.set(buf.char_count() > 32_000);
        if !a.dirty.replace(true) {
            a.title()
        }
        if a.mode.get() == Edit {
            a.search(false)
        }
        if a.mode.get() == Split {
            if let Some(id) = a.pending.borrow_mut().take() {
                id.remove()
            }
            let other = a.clone();
            a.pending.replace(Some(glib::timeout_add_local_once(
                Duration::from_millis(if a.read_flow.heavy.get() { 220 } else { 85 }),
                move || {
                    other.pending.take();
                    other.follow_edit();
                    other.refresh()
                },
            )));
        }
    });
    let a = app.clone();
    app.win.connect_close_request(move |_| {
        if !a.dirty.get() {
            a.loop_.quit();
            return glib::Propagation::Proceed;
        }
        if !a.closing.replace(true) {
            let a = a.clone();
            glib::spawn_future_local(async move {
                if a.confirm().await {
                    a.loop_.quit()
                }
                a.closing.set(false);
            });
        }
        glib::Propagation::Stop
    });
    let keys = gtk::EventControllerKey::new();
    keys.set_propagation_phase(gtk::PropagationPhase::Capture);
    let a = app.clone();
    keys.connect_key_pressed(move |_, key, _, mods| {
        use gdk::Key as K;
        if key == K::Escape {
            if a.find.visible() {
                a.hide_find()
            } else {
                a.win.close()
            }
        } else if a.find.visible()
            && (key == K::F3
                || (matches!(key, K::Return | K::KP_Enter)
                    && gtk4::prelude::GtkWindowExt::focus(&a.win)
                        .is_some_and(|w| w.is_ancestor(&a.find.input) || w == a.find.input)))
        {
            a.step(if mods.contains(gdk::ModifierType::SHIFT_MASK) {
                -1
            } else {
                1
            })
        } else if mods.contains(gdk::ModifierType::CONTROL_MASK) {
            match key {
                K::plus | K::equal | K::KP_Add => a.zoom_by(10),
                K::minus | K::KP_Subtract => a.zoom_by(-10),
                K::_0 | K::KP_0 => a.zoom_by(0),
                K::_1 => a.mode(Read),
                K::_2 => a.mode(Edit),
                K::_3 => a.mode(Split),
                K::f | K::F => a.show_find(),
                K::o => a.open(None),
                K::s | K::S => a.save_async(mods.contains(gdk::ModifierType::SHIFT_MASK)),
                K::w | K::q => a.win.close(),
                _ => return glib::Propagation::Proceed,
            }
        } else {
            return glib::Propagation::Proceed;
        }
        glib::Propagation::Stop
    });
    app.win.add_controller(keys);
    let drop = gtk::DropTarget::new(gio::File::static_type(), gdk::DragAction::COPY);
    let a = app.clone();
    drop.connect_drop(move |_, v, _, _| {
        if let Some(path) = v.get::<gio::File>().ok().and_then(|f| f.path()) {
            a.open(Some(path));
            true
        } else {
            false
        }
    });
    app.win.add_controller(drop);
    let click = gtk::GestureClick::new();
    click.set_button(1);
    let a = app.clone();
    click.connect_released(move |_, n, x, y| {
        if n != 1 || a.reader.buffer().has_selection() {
            return;
        }
        if let Some(i) = a.link_at(x, y) {
            a.follow(&a.links.borrow()[i].2);
        }
    });
    // Embedded table labels handle their own native GTK links.
    let motion = gtk::EventControllerMotion::new();
    let position = Rc::new(Cell::new(None));
    let pointer = position.clone();
    let weak = app.weak.clone();
    motion.connect_motion(move |_, x, y| {
        pointer.set(Some((x, y)));
        if let Some(a) = weak.upgrade() {
            a.hover(pointer.get())
        }
    });
    let pointer = position.clone();
    let weak = app.weak.clone();
    motion.connect_leave(move |_| {
        pointer.set(None);
        if let Some(a) = weak.upgrade() {
            a.hover(None)
        }
    });
    app.reader.add_controller(motion);
    let weak = app.weak.clone();
    app.right.vadjustment().connect_value_changed(move |_| {
        if let Some(pos) = position.get()
            && let Some(a) = weak.upgrade()
        {
            a.hover(Some(pos));
        }
    });
    let weak = Rc::downgrade(&app);
    app.right
        .hadjustment()
        .connect_page_size_notify(move |adj| {
            if let Some(a) = weak.upgrade() {
                a.layout(adj.page_size() as i32)
            }
        });
    app.reader.add_controller(click);
    app.title();
    app.mode(Read);
    app
}
fn main() {
    let t = Instant::now();
    let mut args = std::env::args_os().skip(1).peekable();
    let bench = args.next_if(|v| v == "--bench").is_some();
    let path = args.next().map(PathBuf::from);
    // SAFETY: no threads or GTK calls have started yet.
    if std::env::var_os("GSK_RENDERER").is_none() {
        unsafe { std::env::set_var("GSK_RENDERER", "cairo") }
    }
    glib::set_prgname(Some("md"));
    glib::set_application_name("MD");
    gtk::init().expect("Se requiere una sesión gráfica");
    let css = gtk::CssProvider::new();
    css.load_from_data(include_str!("style.css"));
    gtk::style_context_add_provider_for_display(
        &gdk::Display::default().unwrap(),
        &css,
        gtk::STYLE_PROVIDER_PRIORITY_APPLICATION,
    );
    let app = build();
    if let Some(path) = path {
        app.load(&path)
    }
    if bench {
        let a = app.clone();
        app.win.connect_realize(move |w| {
            let a = a.clone();
            w.frame_clock().unwrap().connect_after_paint(move |_| {
                println!("{:.2}", t.elapsed().as_secs_f64() * 1000.);
                let a = a.clone();
                glib::idle_add_local_full(glib::Priority::HIGH, move || {
                    a.win.close();
                    glib::ControlFlow::Break
                });
            });
        });
    }
    app.win.present();
    if let Some(anchor) = args
        .next()
        .and_then(|s| s.into_string().ok())
        .filter(|s| !s.is_empty())
    {
        let a = app.clone();
        glib::idle_add_local_once(move || a.jump(&anchor));
    }
    app.loop_.run();
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    fn check_resize(a: &App) {
        let text = (0..100)
            .map(|i| format!("Párrafo {i}. Los renglones conservan su posición al cambiar el tamaño de la ventana. "))
            .collect::<String>();
        a.editor.buffer().set_text(&text);
        a.mode(Read);
        let mut previous = None;
        for width in [998, 999, 1000, 1001, 1080, 997, 998] {
            a.right.allocate(width, 600, -1, None);
            let v = &a.reader;
            let mut line = v.buffer().start_iter();
            let mut breaks = Vec::new();
            while v.forward_display_line(&mut line) {
                breaks.push(line.offset())
            }
            let column = v.width() - v.left_margin() - v.right_margin();
            assert_eq!(v.width(), width);
            assert_eq!(column, 840);
            assert!(breaks.len() > 20);
            if let Some(ref old) = previous {
                assert!(old == &breaks, "changed wrap at {width}");
            }
            previous = Some(breaks);
        }
    }
    #[test]
    fn column_width() {
        let mut old = 0;
        for w in 1..=4096 {
            let (left, right) = reading_margins(w);
            let col = w - left - right;
            assert!((0..=1).contains(&(col - old)));
            assert!((left - right).abs() <= 1);
            assert!(col <= 840);
            if w >= 977 {
                assert_eq!(col, 840)
            }
            old = col;
        }
        assert_eq!(reading_margins(880), (61, 62));
        assert_eq!(reading_margins(440), (30, 31));
    }
    #[test]
    fn save_and_detect_conflicts() {
        let path = std::env::temp_dir().join(format!("md-{}.md", glib::uuid_string_random()));
        fs::write(&path, "\u{feff}# Hola\r\n").unwrap();
        let (mut doc, source) = Document::load(&path).unwrap();
        assert_eq!(source, "# Hola\n");
        doc.write(&path, "# Adiós\n").unwrap();
        assert_eq!(fs::read_to_string(&path).unwrap(), "\u{feff}# Adiós\r\n");
        std::thread::sleep(Duration::from_millis(20));
        fs::write(&path, "cambio externo").unwrap();
        assert!(doc.write(&path, "otro texto").is_err());
        assert_eq!(fs::read_to_string(&path).unwrap(), "cambio externo");
        fs::remove_file(path).unwrap();
    }
    #[test]
    #[ignore = "requiere sesión gráfica"]
    fn window() {
        gtk::init().unwrap();
        gtk::Settings::default()
            .unwrap()
            .set_gtk_enable_animations(false);
        let a = build();
        let path = std::env::temp_dir().join(format!("md-{}.md", glib::uuid_string_random()));
        fs::write(&path, "# Inicio").unwrap();
        a.load(&path);
        assert!(a.right.property::<bool>("visible") && !a.left.property::<bool>("visible"));
        a.buttons[1].emit_clicked();
        assert!(!a.right.property::<bool>("visible") && a.left.property::<bool>("visible"));
        a.editor.buffer().set_text("**Cambio**");
        assert!(a.dirty.get());
        a.buttons[2].emit_clicked();
        assert!(a.right.property::<bool>("visible") && a.left.property::<bool>("visible"));
        a.editor.buffer().set_text("## En vivo");
        let ctx = glib::MainContext::default();
        ctx.block_on(glib::timeout_future(Duration::from_millis(500)));
        let b = a.reader.buffer();
        assert_eq!(b.text(&b.start_iter(), &b.end_iter(), true), "En vivo\n");
        assert!(ctx.block_on(a.save(false)));
        assert_eq!(fs::read_to_string(&path).unwrap(), "## En vivo");
        a.load(&path);
        assert!(a.mode.get() == Read && !a.dirty.get());
        fs::remove_file(&path).unwrap();
        let example = Path::new(env!("CARGO_MANIFEST_DIR")).join("Ejemplo.md");
        a.load(&example);
        a.mode(Split);
        a.editor
            .buffer()
            .set_text("|A|B|\n|---|---|\n|X|Y|\n\n~~~rust\nfn main() {}\n~~~");
        a.refresh();
        assert_eq!(a.panels.borrow().len(), 2);
        assert!(a.reader.buffer().start_iter().child_anchor().is_some());
        a.editor.buffer().set_text("![Vista](lectura.png)");
        ctx.block_on(glib::timeout_future(Duration::from_millis(500)));
        assert!(a.reader.buffer().start_iter().paintable().is_some());
        a.editor
            .buffer()
            .set_text("Café\n\n|Tema|\n|---|\n|café|\n\n~~~python\nprint(\"café\")\n~~~");
        a.refresh();
        find::check(&a);
        a.mode(Split);
        scroll::check(&a);
        a.editor.buffer().set_text(
            "Antes [café](Ejemplo.md) después\n\n| Sitio |\n| --- |\n| [Ver](Ejemplo.md) |",
        );
        a.refresh();
        a.win.present();
        ctx.block_on(glib::timeout_future(Duration::from_millis(180)));
        let point = |offset| {
            let r = a
                .reader
                .iter_location(&a.reader.buffer().iter_at_offset(offset));
            let (x, y) = a.reader.buffer_to_window_coords(
                gtk::TextWindowType::Widget,
                r.x() + r.width() * 3 / 4,
                r.y() + r.height() / 2,
            );
            (x as f64, y as f64)
        };
        for (offset, name) in [(6, "pointer"), (9, "pointer"), (10, "text"), (2, "text")] {
            a.hover(Some(point(offset)));
            assert_eq!(a.reader.cursor().unwrap().name().as_deref(), Some(name));
        }
        assert!(
            a.panels.borrow()[0].get(&a).labels[1]
                .label()
                .contains("href=")
        );
        let source = a.source();
        let before = a.dirty.get();
        a.zoom.more.emit_clicked();
        assert_eq!(a.zoom.percent.get(), 110);
        a.zoom_by(120);
        assert_eq!(a.zoom.percent.get(), 200);
        a.zoom.less.emit_clicked();
        assert_eq!(a.zoom.percent.get(), 190);
        a.zoom.reset.emit_clicked();
        assert_eq!(a.zoom.percent.get(), 100);
        assert_eq!(a.source(), source);
        assert_eq!(a.dirty.get(), before);
        check_resize(&a);
        reflow::check(&a);
        let txt = path.with_extension("TXT");
        let literal =
            "# Título  \n\n  **café**\t[x](foo)\n![foto](lectura.png)\n| a |\n|---|\n| b |";
        fs::write(&txt, format!("\u{feff}{}", literal.replace('\n', "\r\n"))).unwrap();
        a.load(&txt);
        assert_eq!(a.source(), literal);
        assert!(a.mode.get() == Edit && !a.modes.is_visible() && !a.modes.is_sensitive());
        assert!(a.left.is_visible() && !a.right.is_visible());
        assert_eq!(b.char_count(), 0);
        for request in [Read, Split] {
            a.mode(request);
            assert!(a.mode.get() == Edit && a.left.is_visible() && !a.right.is_visible());
        }
        assert!(a.links.borrow().is_empty() && a.panels.borrow().is_empty());
        assert!(a.illustrations.borrow().is_empty());
        a.editor.buffer().set_text("**literal**\n\n  final  ");
        assert!(a.pending.borrow().is_none());
        assert!(ctx.block_on(a.save(false)));
        assert_eq!(
            fs::read_to_string(&txt).unwrap(),
            "\u{feff}**literal**\r\n\r\n  final  "
        );
        fs::remove_file(txt).unwrap();
        fs::write(&path, "**literal**").unwrap();
        a.load(&path);
        assert!(a.mode.get() == Read && a.modes.is_visible() && a.modes.is_sensitive());
        a.mode(Split);
        assert!(a.left.is_visible() && a.right.is_visible());
        assert_eq!(b.text(&b.start_iter(), &b.end_iter(), true), "literal\n");
        fs::remove_file(path).unwrap();
        a.win.set_visible(false);
    }
}
