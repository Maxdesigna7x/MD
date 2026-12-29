//! Direct Wayland SHM + xdg-shell engine for MD-Zero.
//! Derived from zero-engine (GPL-3.0-or-later), extended with cursor shapes,
//! dynamic window titles, drag-and-drop URIs, close interception, and dual font families.
pub mod paint;
use memmap2::MmapMut;
use paint::{Canvas, FontAtlas};
use std::{
    fs::File,
    io::{self, Read, Write},
    os::{
        fd::{AsFd, AsRawFd, FromRawFd},
        unix::net::UnixStream,
    },
    path::PathBuf,
    time::{Duration, Instant},
};
use wayland_client::protocol::{
    wl_data_device as dd, wl_data_device_manager as ddm, wl_data_offer as offer,
    wl_data_source as ds,
};
use wayland_client::{
    Connection, Dispatch, Proxy, QueueHandle, WEnum, delegate_noop,
    protocol::{
        wl_buffer, wl_callback, wl_compositor, wl_keyboard, wl_pointer, wl_registry, wl_seat,
        wl_shm, wl_shm_pool, wl_surface,
    },
};
use wayland_protocols::{
    wp::cursor_shape::v1::client::{
        wp_cursor_shape_device_v1 as cursor, wp_cursor_shape_manager_v1 as manager,
    },
    xdg::shell::client::{xdg_surface, xdg_toplevel, xdg_wm_base},
};

type Q = QueueHandle<Window>;
type Result<T> = std::result::Result<T, Box<dyn std::error::Error>>;
type Edge = xdg_toplevel::ResizeEdge;
type Shape = cursor::Shape;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum CursorKind {
    #[default]
    Default,
    Text,
    Pointer,
    EwResize,
}

struct Slot {
    pixels: MmapMut,
    handle: wl_buffer::WlBuffer,
    in_use: bool,
    generation: u64,
}
impl Slot {
    fn new(shm: &wl_shm::WlShm, q: &Q, w: i32, h: i32) -> io::Result<Self> {
        let bytes = w
            .checked_mul(h)
            .and_then(|n| n.checked_mul(4))
            .filter(|n| *n > 0 && *n < 512 * 1024 * 1024)
            .ok_or_else(|| io::Error::other("Superficie demasiado grande"))?;
        // SAFETY: memfd_create returns a new descriptor owned only by this File.
        let raw = unsafe { libc::memfd_create(c"md-zero".as_ptr(), libc::MFD_CLOEXEC) };
        if raw < 0 {
            return Err(io::Error::last_os_error());
        }
        let file = unsafe { File::from_raw_fd(raw) };
        file.set_len(bytes as u64)?;
        let pixels = unsafe { MmapMut::map_mut(&file)? };
        let pool = shm.create_pool(file.as_fd(), bytes, q, ());
        let handle = pool.create_buffer(0, w, h, w * 4, wl_shm::Format::Argb8888, q, ());
        pool.destroy();
        Ok(Self {
            pixels,
            handle,
            in_use: false,
            generation: 0,
        })
    }
    fn snapshot(&self, path: &str, w: i32, h: i32) -> io::Result<()> {
        let mut f = io::BufWriter::new(File::create(path)?);
        write!(f, "P6\n{w} {h}\n255\n")?;
        for p in self.pixels.as_chunks::<4>().0 {
            f.write_all(&[p[2], p[1], p[0]])?;
        }
        f.flush()
    }
}
impl Drop for Slot {
    fn drop(&mut self) {
        self.handle.destroy();
    }
}

pub enum Input {
    Motion,
    Button(u32, bool),
    Wheel(f64, f64), // dx, dy in Wayland surface units
    Key(u32, String),
    Paste(String),
    Drop(PathBuf),
    Focus(bool),
    CloseRequest,
}

#[derive(Default)]
pub enum Action {
    #[default]
    None,
    Move,
    Max,
    Min,
    Copy(String),
    Paste,
    Title(String),
}

pub struct Ui {
    pub width: i32,
    pub height: i32,
    pub scale: i32,
    pub cursor: (i32, i32),
    pub cursor_kind: CursorKind,
    pub mods: u32,
    pub max: bool,
    pub quit: bool,
    pub redraw: bool,
    pub action: Action,
    pub min: (i32, i32),
    pub focus: bool,
}
impl Ui {
    pub fn dirty(&mut self) {
        self.redraw = true;
    }
    pub fn ctrl(&self) -> bool {
        self.mods & 4 != 0
    }
    pub fn shift(&self) -> bool {
        self.mods & 1 != 0
    }
    pub fn alt(&self) -> bool {
        self.mods & 8 != 0
    }
}

pub trait App {
    fn input(&mut self, u: &mut Ui, event: Input);
    fn draw(&mut self, u: &Ui, canvas: &mut Canvas);
    fn tick(&mut self, u: &mut Ui, now: Instant, fds: &mut Vec<libc::pollfd>) -> Instant;
}

pub struct Options<'a> {
    pub title: &'a str,
    pub id: &'a str,
    pub size: (i32, i32),
    pub min: (i32, i32),
    pub bench: Option<Instant>,
    pub preview: Option<(Instant, String)>,
}

struct Window {
    app: Ui,
    model: Box<dyn App>,
    font: FontAtlas,
    slots: Vec<Slot>,
    retired: Vec<Slot>,
    wm: Option<xdg_wm_base::XdgWmBase>,
    surface: Option<wl_surface::WlSurface>,
    shm: Option<wl_shm::WlShm>,
    top: Option<xdg_toplevel::XdgToplevel>,
    seat: Option<wl_seat::WlSeat>,
    pointer: Option<wl_pointer::WlPointer>,
    keyboard: Option<wl_keyboard::WlKeyboard>,
    manager: Option<manager::WpCursorShapeManagerV1>,
    shape: Option<cursor::WpCursorShapeDeviceV1>,
    serial: u32,
    last_shape: Option<Shape>,
    last_move: Option<Instant>,
    scale: i32,
    max: bool,
    ready: bool,
    waiting: bool,
    suspended: bool,
    event_serial: u32,
    repeat: Option<(u32, Instant)>,
    delay: u64,
    interval: u64,
    group: u32,
    clipboard: Clipboard,
    #[cfg(feature = "keyboard")]
    keys: Keys,
}

impl Window {
    fn retire_buffers(&mut self) {
        self.retired
            .extend(self.slots.drain(..).filter(|slot| slot.in_use));
    }
    fn resize(&mut self, w: i32, h: i32, scale: i32) {
        if (self.app.width, self.app.height, self.scale) != (w, h, scale) {
            self.app.width = w;
            self.app.height = h;
            self.app.scale = scale;
            self.scale = scale;
            self.retire_buffers();
            self.app.dirty();
        }
    }
    fn edge(&self) -> Edge {
        let (x, y) = self.app.cursor;
        if self.max || x < 0 || y < 0 {
            return Edge::None;
        }
        let (l, r, t, b) = (
            x < 4,
            x >= self.app.width - 4,
            y < 4,
            y >= self.app.height - 4,
        );
        match (l, r, t, b) {
            (true, _, true, _) => Edge::TopLeft,
            (true, _, _, true) => Edge::BottomLeft,
            (_, true, true, _) => Edge::TopRight,
            (_, true, _, true) => Edge::BottomRight,
            (true, _, _, _) => Edge::Left,
            (_, true, _, _) => Edge::Right,
            (_, _, true, _) => Edge::Top,
            (_, _, _, true) => Edge::Bottom,
            _ => Edge::None,
        }
    }
    fn update_cursor(&mut self) {
        let Some(dev) = &self.shape else { return };
        let shape = match self.edge() {
            Edge::Left | Edge::Right => Shape::EwResize,
            Edge::Top | Edge::Bottom => Shape::NsResize,
            Edge::TopLeft | Edge::BottomRight => Shape::NwseResize,
            Edge::TopRight | Edge::BottomLeft => Shape::NeswResize,
            _ => match self.app.cursor_kind {
                CursorKind::Default => Shape::Default,
                CursorKind::Text => Shape::Text,
                CursorKind::Pointer => Shape::Pointer,
                CursorKind::EwResize => Shape::EwResize,
            },
        };
        if self.serial != 0 && self.last_shape != Some(shape) {
            dev.set_shape(self.serial, shape);
            self.last_shape = Some(shape);
        }
    }
    fn event(&mut self, e: Input) {
        self.model.input(&mut self.app, e);
    }
    fn move_to(&mut self, x: i32, y: i32) {
        self.app.cursor = (x, y);
        self.event(Input::Motion);
    }
    fn action(&mut self, q: &Q) {
        let Some(top) = self.top.as_ref() else { return };
        match std::mem::take(&mut self.app.action) {
            Action::Move => {
                if self
                    .last_move
                    .is_some_and(|t| t.elapsed() < Duration::from_millis(330))
                {
                    if self.max {
                        top.unset_maximized();
                    } else {
                        top.set_maximized();
                    }
                    self.last_move = None;
                } else if let Some(seat) = &self.seat {
                    top._move(seat, self.event_serial);
                    self.last_move = Some(Instant::now());
                }
            }
            Action::Max => {
                if self.max {
                    top.unset_maximized();
                } else {
                    top.set_maximized();
                }
            }
            Action::Min => top.set_minimized(),
            Action::Copy(s) => self.clipboard.copy(q, self.event_serial, s),
            Action::Paste => self.clipboard.paste(),
            Action::Title(t) => top.set_title(t),
            Action::None => {}
        }
    }
    fn render(&mut self, q: &Q, preview: Option<&str>) -> Result<bool> {
        if !self.ready
            || self.waiting
            || self.suspended
            || !self.app.redraw
            || (self.slots.len() + self.retired.len() >= 2 && self.slots.iter().all(|s| s.in_use))
        {
            return Ok(false);
        }
        let s = self.surface.as_ref().unwrap();
        let (w, h) = (self.app.width * self.scale, self.app.height * self.scale);
        let idx = if let Some(i) = self.slots.iter().position(|b| !b.in_use) {
            i
        } else {
            self.slots
                .push(Slot::new(self.shm.as_ref().unwrap(), q, w, h)?);
            self.slots.len() - 1
        };
        let slot = &mut self.slots[idx];

        let (head, p, tail) = unsafe { slot.pixels.align_to_mut::<u32>() };
        assert!(head.is_empty() && tail.is_empty());
        let mut canvas = Canvas::new(p, self.app.width, self.app.height, self.scale, &mut self.font);
        self.model.draw(&self.app, &mut canvas);
        if !self.app.max {
            let border = if self.app.focus { 0x353538 } else { 0x2a2a2d };
            canvas.mask_window_corners(12, border);
        }
        slot.generation += 1;
        if let Some(path) = preview {
            slot.snapshot(path, w, h)?;
        }
        s.damage_buffer(0, 0, w, h);
        s.set_buffer_scale(self.scale);
        s.attach(Some(&slot.handle), 0, 0);
        s.frame(q, ());
        s.commit();
        self.waiting = true;
        slot.in_use = true;
        self.app.redraw = false;
        Ok(true)
    }
}

delegate_noop!(Window:ignore wl_compositor::WlCompositor);
delegate_noop!(Window:ignore wl_shm::WlShm);
delegate_noop!(Window:ignore wl_shm_pool::WlShmPool);
delegate_noop!(Window:ignore manager::WpCursorShapeManagerV1);
delegate_noop!(Window:ignore cursor::WpCursorShapeDeviceV1);

impl Dispatch<wl_registry::WlRegistry, ()> for Window {
    fn event(
        w: &mut Self,
        r: &wl_registry::WlRegistry,
        e: wl_registry::Event,
        _: &(),
        _: &Connection,
        q: &Q,
    ) {
        if let wl_registry::Event::Global {
            name,
            interface,
            version: v,
        } = e
        {
            match interface.as_str() {
                "wl_compositor" if v >= 4 => {
                    let comp = r.bind::<wl_compositor::WlCompositor, _, _>(name, v.min(6), q, ());
                    w.surface = Some(comp.create_surface(q, ()));
                }
                "wl_data_device_manager" if v >= 3 => {
                    w.clipboard.manager = Some(r.bind(name, 3, q, ()));
                }
                "wl_shm" => w.shm = Some(r.bind(name, 1, q, ())),
                "xdg_wm_base" => w.wm = Some(r.bind(name, v.min(6), q, ())),
                "wl_seat" if w.seat.is_none() => w.seat = Some(r.bind(name, v.min(7), q, ())),
                "wp_cursor_shape_manager_v1" => w.manager = Some(r.bind(name, 1, q, ())),
                _ => (),
            }
        }
    }
}

impl Dispatch<wl_surface::WlSurface, ()> for Window {
    fn event(
        w: &mut Self,
        _: &wl_surface::WlSurface,
        e: wl_surface::Event,
        _: &(),
        _: &Connection,
        _: &Q,
    ) {
        if let wl_surface::Event::PreferredBufferScale { factor } = e {
            w.resize(w.app.width, w.app.height, factor.clamp(1, 4));
        }
    }
}

impl Dispatch<wl_buffer::WlBuffer, ()> for Window {
    fn event(
        w: &mut Self,
        b: &wl_buffer::WlBuffer,
        _: wl_buffer::Event,
        _: &(),
        _: &Connection,
        _: &Q,
    ) {
        if let Some(s) = w.slots.iter_mut().find(|s| s.handle == *b) {
            s.in_use = false;
        } else {
            w.retired.retain(|slot| slot.handle != *b);
        }
    }
}

impl Dispatch<wl_callback::WlCallback, ()> for Window {
    fn event(
        w: &mut Self,
        _: &wl_callback::WlCallback,
        _: wl_callback::Event,
        _: &(),
        _: &Connection,
        _: &Q,
    ) {
        w.waiting = false;
    }
}

impl Dispatch<xdg_wm_base::XdgWmBase, ()> for Window {
    fn event(
        _: &mut Self,
        b: &xdg_wm_base::XdgWmBase,
        e: xdg_wm_base::Event,
        _: &(),
        _: &Connection,
        _: &Q,
    ) {
        if let xdg_wm_base::Event::Ping { serial } = e {
            b.pong(serial);
        }
    }
}

impl Dispatch<xdg_surface::XdgSurface, ()> for Window {
    fn event(
        w: &mut Self,
        x: &xdg_surface::XdgSurface,
        e: xdg_surface::Event,
        _: &(),
        _: &Connection,
        _: &Q,
    ) {
        if let xdg_surface::Event::Configure { serial } = e {
            x.ack_configure(serial);
            w.ready = true;
            w.app.dirty();
        }
    }
}

impl Dispatch<xdg_toplevel::XdgToplevel, ()> for Window {
    fn event(
        w: &mut Self,
        _: &xdg_toplevel::XdgToplevel,
        e: xdg_toplevel::Event,
        _: &(),
        _: &Connection,
        _: &Q,
    ) {
        match e {
            xdg_toplevel::Event::Close => w.event(Input::CloseRequest),
            xdg_toplevel::Event::Configure {
                width,
                height,
                states,
            } => {
                let has = |s: xdg_toplevel::State| {
                    states
                        .as_chunks::<4>()
                        .0
                        .iter()
                        .copied()
                        .any(|b| b == (s as u32).to_ne_bytes())
                };
                w.max = has(xdg_toplevel::State::Maximized);
                w.app.max = w.max;
                w.app.dirty();
                w.suspended = has(xdg_toplevel::State::Suspended);
                if width > 0 && height > 0 {
                    w.resize(
                        width.clamp(w.app.min.0, 8192),
                        height.clamp(w.app.min.1, 8192),
                        w.scale,
                    );
                }
            }
            xdg_toplevel::Event::ConfigureBounds { width, height }
                if !w.ready && width > 0 && height > 0 =>
            {
                w.resize(
                    width.clamp(w.app.min.0, w.app.width),
                    height.clamp(w.app.min.1, w.app.height),
                    w.scale,
                );
            }
            _ => (),
        }
    }
}

impl Dispatch<wl_seat::WlSeat, ()> for Window {
    fn event(w: &mut Self, s: &wl_seat::WlSeat, e: wl_seat::Event, _: &(), _: &Connection, q: &Q) {
        if let wl_seat::Event::Capabilities {
            capabilities: WEnum::Value(caps),
        } = e
        {
            if caps.contains(wl_seat::Capability::Pointer) {
                if w.pointer.is_none() {
                    let p = s.get_pointer(q, ());
                    w.shape = w.manager.as_ref().map(|m| m.get_pointer(&p, q, ()));
                    w.pointer = Some(p);
                }
            } else if let Some(p) = w.pointer.take() {
                if let Some(d) = w.shape.take() {
                    d.destroy();
                }
                if p.version() >= 3 {
                    p.release();
                }
            }
            if caps.contains(wl_seat::Capability::Keyboard) {
                if w.keyboard.is_none() {
                    w.keyboard = Some(s.get_keyboard(q, ()));
                }
            } else if let Some(k) = w.keyboard.take() {
                if k.version() >= 3 {
                    k.release();
                }
            }
        }
    }
}

impl Dispatch<wl_pointer::WlPointer, ()> for Window {
    fn event(
        w: &mut Self,
        _: &wl_pointer::WlPointer,
        e: wl_pointer::Event,
        _: &(),
        _: &Connection,
        _: &Q,
    ) {
        use wl_pointer::Event::*;
        match e {
            Enter {
                serial,
                surface_x,
                surface_y,
                ..
            } => {
                w.serial = serial;
                w.last_shape = None;
                w.move_to(surface_x as i32, surface_y as i32);
            }
            Motion {
                surface_x,
                surface_y,
                ..
            } => w.move_to(surface_x as i32, surface_y as i32),
            Leave { .. } => {
                w.serial = 0;
                w.move_to(-1, -1);
            }
            Button {
                serial,
                button,
                state: WEnum::Value(wl_pointer::ButtonState::Pressed),
                ..
            } => {
                w.event_serial = serial;
                if button == 272 && w.edge() != Edge::None {
                    if let (Some(top), Some(seat)) = (&w.top, &w.seat) {
                        top.resize(seat, serial, w.edge());
                    }
                } else {
                    w.event(Input::Button(button, true));
                }
            }
            Button { button, .. } => w.event(Input::Button(button, false)),
            Axis {
                axis: WEnum::Value(wl_pointer::Axis::VerticalScroll),
                value,
                ..
            } if value != 0.0 => w.event(Input::Wheel(0.0, value)),
            Axis {
                axis: WEnum::Value(wl_pointer::Axis::HorizontalScroll),
                value,
                ..
            } if value != 0.0 => w.event(Input::Wheel(value, 0.0)),
            _ => (),
        }
        w.update_cursor();
    }
}

#[derive(Default)]
struct OfferMeta {
    text_mime: Option<String>,
    uri_mime: bool,
}
type OfferData = std::sync::Mutex<OfferMeta>;

#[derive(Default)]
struct Clipboard {
    manager: Option<ddm::WlDataDeviceManager>,
    device: Option<dd::WlDataDevice>,
    offer: Option<offer::WlDataOffer>,
    dnd_offer: Option<offer::WlDataOffer>,
    reader: Option<(UnixStream, bool)>, // (stream, is_dnd)
    buf: Vec<u8>,
}

const MIME: &str = "text/plain;charset=utf-8";
const URI_MIME: &str = "text/uri-list";

impl Clipboard {
    fn copy(&mut self, q: &Q, serial: u32, text: String) {
        if let (Some(m), Some(d)) = (&self.manager, &self.device) {
            let s = m.create_data_source(q, text);
            s.offer(MIME.into());
            s.offer("text/plain".into());
            d.set_selection(Some(&s), serial);
        }
    }
    fn paste(&mut self) {
        if let Some(o) = &self.offer {
            let Some(mime) = o
                .data::<OfferData>()
                .and_then(|d| d.lock().ok()?.text_mime.clone())
            else {
                return;
            };
            if let Ok((r, w)) = UnixStream::pair() {
                if r.set_nonblocking(true).is_err() {
                    return;
                }
                o.receive(mime, w.as_fd());
                self.reader = Some((r, false));
                self.buf.clear();
            }
        }
    }
    fn receive_drop(&mut self) {
        if let Some(o) = self.dnd_offer.take() {
            let has_uri = o
                .data::<OfferData>()
                .and_then(|d| d.lock().ok().map(|m| m.uri_mime))
                .unwrap_or(false);
            if has_uri {
                if let Ok((r, w)) = UnixStream::pair() {
                    if r.set_nonblocking(true).is_ok() {
                        o.receive(URI_MIME.into(), w.as_fd());
                        o.finish();
                        self.reader = Some((r, true));
                        self.buf.clear();
                    }
                }
            }
            o.destroy();
        }
    }
    fn poll(&mut self, fds: &mut Vec<libc::pollfd>) -> Option<(String, bool)> {
        let (r, is_dnd) = self.reader.as_mut()?;
        let is_dnd = *is_dnd;
        let mut bytes = [0; 8192];
        loop {
            match r.read(&mut bytes) {
                Ok(0) => {
                    self.reader = None;
                    return Some((String::from_utf8_lossy(&self.buf).into_owned(), is_dnd));
                }
                Ok(n) if self.buf.len() + n <= 16 * 1024 * 1024 => {
                    self.buf.extend_from_slice(&bytes[..n]);
                }
                Err(e) if e.kind() == io::ErrorKind::WouldBlock => {
                    fds.push(libc::pollfd {
                        fd: r.as_raw_fd(),
                        events: libc::POLLIN,
                        revents: 0,
                    });
                    return None;
                }
                _ => {
                    self.reader = None;
                    return None;
                }
            }
        }
    }
}

fn parse_first_file_uri(list: &str) -> Option<PathBuf> {
    for line in list.lines() {
        let line = line.trim();
        if line.is_empty() || line.starts_with('#') {
            continue;
        }
        if let Some(rest) = line.strip_prefix("file://") {
            let path_part = rest.strip_prefix("localhost").unwrap_or(rest);
            return Some(PathBuf::from(percent_decode(path_part)));
        }
    }
    None
}

pub fn percent_decode(s: &str) -> String {
    let bytes = s.as_bytes();
    let mut out = Vec::with_capacity(bytes.len());
    let mut i = 0;
    while i < bytes.len() {
        if bytes[i] == b'%' && i + 2 < bytes.len() {
            if let Ok(v) = u8::from_str_radix(&s[i + 1..i + 3], 16) {
                out.push(v);
                i += 3;
                continue;
            }
        }
        out.push(bytes[i]);
        i += 1;
    }
    String::from_utf8_lossy(&out).into_owned()
}

delegate_noop!(Window:ignore ddm::WlDataDeviceManager);
impl Dispatch<ds::WlDataSource, String> for Window {
    fn event(
        _: &mut Self,
        s: &ds::WlDataSource,
        e: ds::Event,
        data: &String,
        _: &Connection,
        _: &Q,
    ) {
        match e {
            ds::Event::Send { fd, .. } => {
                let body = data.clone();
                std::thread::spawn(move || {
                    let _ = File::from(fd).write_all(body.as_bytes());
                });
            }
            ds::Event::Cancelled => s.destroy(),
            _ => (),
        }
    }
}

impl Dispatch<offer::WlDataOffer, OfferData> for Window {
    fn event(
        _: &mut Self,
        _: &offer::WlDataOffer,
        e: offer::Event,
        data: &OfferData,
        _: &Connection,
        _: &Q,
    ) {
        if let offer::Event::Offer { mime_type } = e {
            if let Ok(mut m) = data.lock() {
                if mime_type == MIME || (m.text_mime.is_none() && mime_type == "text/plain") {
                    m.text_mime = Some(mime_type);
                } else if mime_type == URI_MIME {
                    m.uri_mime = true;
                }
            }
        }
    }
}

impl Dispatch<dd::WlDataDevice, ()> for Window {
    fn event(w: &mut Self, _: &dd::WlDataDevice, e: dd::Event, _: &(), _: &Connection, _: &Q) {
        match e {
            dd::Event::Selection { id } => {
                if let Some(old) = w.clipboard.offer.take() {
                    old.destroy();
                }
                w.clipboard.offer = id;
            }
            dd::Event::Enter { serial, id, .. } => {
                if let Some(old) = w.clipboard.dnd_offer.take() {
                    old.destroy();
                }
                if let Some(o) = id {
                    o.accept(serial, Some(URI_MIME.into()));
                    o.set_actions(
                        ddm::DndAction::Copy,
                        ddm::DndAction::Copy,
                    );
                    w.clipboard.dnd_offer = Some(o);
                }
            }
            dd::Event::Leave => {
                if let Some(old) = w.clipboard.dnd_offer.take() {
                    old.destroy();
                }
            }
            dd::Event::Drop => {
                w.clipboard.receive_drop();
            }
            _ => (),
        }
    }
    wayland_client::event_created_child!(Window, dd::WlDataDevice, [0 => (offer::WlDataOffer, OfferData::default())]);
}

#[cfg(feature = "keyboard")]
use kbvm::{
    lookup::LookupTable,
    xkb::{
        Context,
        compose::{ComposeTable, FeedResult, State},
    },
};
#[cfg(feature = "keyboard")]
#[derive(Default)]
struct Keys {
    bytes: Vec<u8>,
    table: Option<LookupTable>,
    compose: Option<(ComposeTable, State)>,
}

impl Window {
    #[cfg_attr(not(feature = "keyboard"), allow(unused_mut))]
    fn press(&mut self, key: u32, repeat: bool) {
        let mut text = String::new();
        let mut repeats = !matches!(key, 29 | 42 | 54 | 56 | 97 | 100 | 125 | 126);
        #[cfg(feature = "keyboard")]
        {
            use kbvm::{GroupIndex, Keycode, ModifierMask};
            let keys = &mut self.keys;
            if keys.table.is_none() && !keys.bytes.is_empty() {
                let ctx = Context::default();
                if let Ok(map) = ctx.keymap_from_bytes(Vec::new(), None, &keys.bytes) {
                    keys.table = Some(map.to_builder().build_lookup_table());
                }
                keys.bytes = Vec::new();
            }
            if let Some(t) = &keys.table {
                let k = Keycode::from_evdev(key);
                repeats = t.repeats(k);
                for p in t.lookup(GroupIndex(self.group), ModifierMask(self.app.mods), k) {
                    let sym = p.keysym();
                    if keys.compose.is_none()
                        && (sym.0 == 0xff20 || (0xfe50..=0xfe93).contains(&sym.0))
                    {
                        keys.compose = Context::default()
                            .compose_table_builder()
                            .build(Vec::new())
                            .map(|t| {
                                let state = t.create_state();
                                (t, state)
                            });
                    }
                    if let Some((t, state)) = &mut keys.compose {
                        match t.feed(state, sym) {
                            Some(FeedResult::Pending | FeedResult::Aborted) => return,
                            Some(FeedResult::Composed {
                                string: Some(s), ..
                            }) => {
                                text.push_str(s);
                                continue;
                            }
                            _ => (),
                        }
                    }
                    if let Some(ch) = p.char() {
                        text.push(ch);
                    }
                }
            }
        }
        self.event(Input::Key(key, text));
        if !repeat && repeats && self.interval != 0 {
            self.repeat = Some((key, Instant::now() + Duration::from_millis(self.delay)));
        }
    }
}

impl Dispatch<wl_keyboard::WlKeyboard, ()> for Window {
    fn event(
        w: &mut Self,
        _: &wl_keyboard::WlKeyboard,
        e: wl_keyboard::Event,
        _: &(),
        _: &Connection,
        _: &Q,
    ) {
        use wl_keyboard::Event::*;
        match e {
            #[cfg(feature = "keyboard")]
            Keymap { fd, size, .. } => {
                use std::os::unix::fs::FileExt;
                let mut bytes = vec![0; size.min(8 << 20) as usize];
                if size <= 8 << 20 && File::from(fd).read_exact_at(&mut bytes, 0).is_ok() {
                    if bytes.last() == Some(&0) {
                        bytes.pop();
                    }
                    w.keys = Keys {
                        bytes,
                        ..Keys::default()
                    };
                }
            }
            Modifiers {
                mods_depressed,
                mods_latched,
                mods_locked,
                group,
                ..
            } => {
                w.app.mods = mods_depressed | mods_latched | mods_locked;
                w.group = group;
            }
            RepeatInfo { rate, delay } => {
                w.delay = delay.max(1) as u64;
                w.interval = if rate <= 0 {
                    0
                } else {
                    (1000 / rate).max(1) as u64
                };
            }
            Key {
                serial,
                key,
                state: WEnum::Value(wl_keyboard::KeyState::Pressed),
                ..
            } => {
                w.event_serial = serial;
                w.press(key, false);
            }
            Key { key, .. } if w.repeat.is_some_and(|x| x.0 == key) => w.repeat = None,
            Enter { .. } => {
                w.app.focus = true;
                w.event(Input::Focus(true));
            }
            Leave { .. } => {
                w.app.focus = false;
                w.repeat = None;
                w.app.mods = 0;
                w.event(Input::Focus(false));
            }
            _ => (),
        }
    }
}

use wayland_client::backend::WaylandError;
fn ready<T>(
    result: std::result::Result<T, WaylandError>,
) -> std::result::Result<Option<T>, WaylandError> {
    match result {
        Ok(value) => Ok(Some(value)),
        Err(WaylandError::Io(e)) if e.kind() == io::ErrorKind::WouldBlock => Ok(None),
        Err(e) => Err(e),
    }
}

pub fn run(model: impl App + 'static, opt: Options) -> Result<()> {
    let conn = Connection::connect_to_env()?;
    let mut queue = conn.new_event_queue::<Window>();
    let q = queue.handle();
    conn.display().get_registry(&q, ());
    conn.flush()?;
    let app = Ui {
        width: opt.size.0,
        height: opt.size.1,
        scale: 1,
        min: opt.min,
        cursor: (-1, -1),
        cursor_kind: CursorKind::Default,
        mods: 0,
        max: false,
        quit: false,
        redraw: true,
        action: Action::None,
        focus: false,
    };
    let mut w = Window {
        app,
        model: Box::new(model),
        font: FontAtlas::new(),
        slots: vec![],
        retired: vec![],
        wm: None,
        surface: None,
        shm: None,
        top: None,
        seat: None,
        pointer: None,
        keyboard: None,
        manager: None,
        shape: None,
        serial: 0,
        last_shape: None,
        last_move: None,
        scale: 1,
        max: false,
        ready: false,
        waiting: false,
        suspended: false,
        event_serial: 0,
        repeat: None,
        delay: 400,
        interval: 35,
        group: 0,
        clipboard: Clipboard::default(),
        #[cfg(feature = "keyboard")]
        keys: Keys::default(),
    };
    queue.roundtrip(&mut w)?;
    if let (Some(m), Some(s)) = (&w.clipboard.manager, &w.seat) {
        w.clipboard.device = Some(m.get_data_device(s, &q, ()));
    }
    let surf = w.surface.as_ref().ok_or("Falta wl_compositor")?;
    if w.shm.is_none() {
        return Err("Falta wl_shm".into());
    }
    let xdg =
        w.wm.as_ref()
            .ok_or("Falta xdg-shell")?
            .get_xdg_surface(surf, &q, ());
    let top = xdg.get_toplevel(&q, ());
    top.set_title(opt.title.into());
    top.set_app_id(opt.id.into());
    top.set_min_size(opt.min.0, opt.min.1);
    w.top = Some(top);
    surf.commit();
    let mut fds = Vec::with_capacity(8);
    let mut dims = opt.size;
    let mut finishing = false;
    loop {
        queue.dispatch_pending(&mut w)?;
        if w.app.quit {
            break;
        }
        fds.clear();
        let now = Instant::now();
        if let Some((s, is_dnd)) = w.clipboard.poll(&mut fds) {
            if is_dnd {
                if let Some(path) = parse_first_file_uri(&s) {
                    w.event(Input::Drop(path));
                }
            } else {
                w.event(Input::Paste(s));
            }
        }
        if let Some((key, t)) = w.repeat
            && now >= t
        {
            w.press(key, true);
            w.repeat = Some((key, now + Duration::from_millis(w.interval)));
        }
        w.action(&q);
        let mut until = w.model.tick(&mut w.app, now, &mut fds);
        if w.app.quit {
            break;
        }
        if let Some((_, t)) = w.repeat {
            until = until.min(t);
        }
        if dims != (w.app.width, w.app.height) {
            dims = (w.app.width, w.app.height);
            w.retire_buffers();
            w.app.dirty();
        }
        let mut preview = None;
        if let Some((time, p)) = &opt.preview {
            if now >= *time {
                w.app.dirty();
                preview = Some(p.as_str());
            } else {
                until = until.min(*time);
            }
        }
        if !finishing && w.render(&q, preview)? {
            finishing = opt.bench.is_some() || preview.is_some();
        }
        let blocked = ready(conn.flush())?.is_none();
        if finishing && !blocked {
            if let Some(start) = opt.bench {
                println!("{:.4}", start.elapsed().as_secs_f64() * 1000.0);
            }
            break;
        }
        let Some(guard) = conn.prepare_read() else {
            continue;
        };
        fds.push(libc::pollfd {
            fd: guard.connection_fd().as_raw_fd(),
            events: libc::POLLIN | if blocked { libc::POLLOUT } else { 0 },
            revents: 0,
        });
        let ms = (until
            .saturating_duration_since(Instant::now())
            .as_secs_f64()
            * 1000.0)
            .ceil()
            .clamp(0.0, 60_000.0) as i32;
        if unsafe { libc::poll(fds.as_mut_ptr(), fds.len() as _, ms) } < 0 {
            let err = io::Error::last_os_error();
            if err.kind() == io::ErrorKind::Interrupted {
                continue;
            }
            return Err(err.into());
        }
        let events = fds.last().unwrap().revents;
        if events & libc::POLLNVAL != 0 {
            return Err(io::Error::from_raw_os_error(libc::EBADF).into());
        }
        let closed = events & (libc::POLLHUP | libc::POLLERR) != 0;
        if (events & libc::POLLIN != 0 || closed) && ready(guard.read())?.is_none() && closed {
            return Err(io::Error::from(io::ErrorKind::BrokenPipe).into());
        }
    }
    Ok(())
}
