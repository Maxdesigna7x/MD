//! Self-contained dark modal dialogs (File Open / Save As, Unsaved Confirm, Error).
//! Zero GTK / external portal dependencies.
use md_wayland::paint::{Canvas, Face, Rect};
use std::{
    fs,
    path::{Path, PathBuf},
};

const MODAL_BG: u32 = 0x202022;
const MODAL_BORDER: u32 = 0x3a3a3e;
const INPUT_BG: u32 = 0x18181a;
const BTN_BG: u32 = 0x2c2c2f;
const BTN_HOVER: u32 = 0x3a3a3f;
const PRIMARY_BG: u32 = 0xe2e2e2;
const PRIMARY_HOVER: u32 = 0xffffff;
const PRIMARY_FG: u32 = 0x141414;
const ROW_SEL: u32 = 0x333338;
const TEXT_FG: u32 = 0xeeeeee;
const DIM_FG: u32 = 0xa5a5a5;

#[derive(Clone)]
pub struct FileEntry {
    pub name: String,
    pub path: PathBuf,
    pub is_dir: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub enum ConfirmTarget {
    Close,
    Open(bool), // true = pending dropped/chosen path
}

pub enum Dialog {
    Error(String),
    Confirm {
        target: ConfirmTarget,
        pending_path: Option<PathBuf>,
    },
    FilePicker {
        save: bool,
        dir: PathBuf,
        entries: Vec<FileEntry>,
        selected: usize,
        scroll: usize,
        filename: String,
        after_save_close: bool,
        after_save_open: Option<PathBuf>,
    },
}

pub enum DialogOutcome {
    None,
    CloseModal,
    OpenPath(PathBuf),
    SavePath {
        path: PathBuf,
        after_close: bool,
        after_open: Option<PathBuf>,
    },
    ConfirmDiscard {
        target: ConfirmTarget,
        pending_path: Option<PathBuf>,
    },
    ConfirmSave {
        target: ConfirmTarget,
        pending_path: Option<PathBuf>,
    },
}

impl Dialog {
    pub fn file_picker(
        save: bool,
        start_dir: PathBuf,
        default_name: String,
        after_save_close: bool,
        after_save_open: Option<PathBuf>,
    ) -> Self {
        let dir = if start_dir.is_dir() {
            start_dir
        } else {
            std::env::current_dir().unwrap_or_else(|_| PathBuf::from("/"))
        };
        let entries = read_entries(&dir);
        Dialog::FilePicker {
            save,
            dir,
            entries,
            selected: 0,
            scroll: 0,
            filename: default_name,
            after_save_close,
            after_save_open,
        }
    }

    pub fn draw(&self, c: &mut Canvas, win_w: i32, win_h: i32, cursor: (i32, i32)) {
        c.rect_alpha(Rect(0, 0, win_w, win_h), 0x000000, 145);
        match self {
            Dialog::Error(msg) => {
                let r = modal_rect(win_w, win_h, 420, 160);
                c.rounded_border(r, 12, MODAL_BG, MODAL_BORDER);
                c.text_box(Rect(r.0 + 20, r.1 + 18, r.2 - 40, 26), "MD", Face::SansBold, 16.0, TEXT_FG, -1, false);
                c.text_box(Rect(r.0 + 20, r.1 + 52, r.2 - 40, 44), msg, Face::Sans, 14.0, DIM_FG, -1, false);
                let ok = Rect(r.right() - 104, r.bottom() - 48, 84, 30);
                let hov = ok.has(cursor.0, cursor.1);
                c.rounded(ok, 7, if hov { PRIMARY_HOVER } else { PRIMARY_BG });
                c.text_box(ok, "Cerrar", Face::SansSemi, 13.0, PRIMARY_FG, 0, false);
            }
            Dialog::Confirm { .. } => {
                let r = modal_rect(win_w, win_h, 440, 172);
                c.rounded_border(r, 12, MODAL_BG, MODAL_BORDER);
                c.text_box(
                    Rect(r.0 + 22, r.1 + 20, r.2 - 44, 26),
                    "¿Guardar los cambios?",
                    Face::SansBold,
                    16.0,
                    TEXT_FG,
                    -1,
                    false,
                );
                c.text_box(
                    Rect(r.0 + 22, r.1 + 54, r.2 - 44, 44),
                    "Si los descartas, se perderán las ediciones sin guardar.",
                    Face::Sans,
                    13.5,
                    DIM_FG,
                    -1,
                    false,
                );
                let (b_cancel, b_discard, b_save) = confirm_buttons(r);
                for (btn, label, primary) in [
                    (b_cancel, "Cancelar", false),
                    (b_discard, "Descartar", false),
                    (b_save, "Guardar", true),
                ] {
                    let hov = btn.has(cursor.0, cursor.1);
                    let bg = if primary {
                        if hov { PRIMARY_HOVER } else { PRIMARY_BG }
                    } else if hov {
                        BTN_HOVER
                    } else {
                        BTN_BG
                    };
                    let fg = if primary { PRIMARY_FG } else { TEXT_FG };
                    c.rounded(btn, 7, bg);
                    c.text_box(btn, label, Face::SansSemi, 13.0, fg, 0, false);
                }
            }
            Dialog::FilePicker {
                save,
                dir,
                entries,
                selected,
                scroll,
                filename,
                ..
            } => {
                let r = picker_rect(win_w, win_h);
                c.rounded_border(r, 12, MODAL_BG, MODAL_BORDER);
                let title = if *save { "Guardar como" } else { "Abrir documento" };
                c.text_box(Rect(r.0 + 20, r.1 + 14, r.2 - 40, 24), title, Face::SansBold, 15.0, TEXT_FG, -1, false);
                let dir_str = dir.to_string_lossy();
                c.text_box(Rect(r.0 + 20, r.1 + 40, r.2 - 40, 20), &dir_str, Face::Mono, 12.0, DIM_FG, -1, true);

                let list_r = picker_list_rect(r, *save);
                c.rounded_border(list_r, 8, INPUT_BG, 0x303035);
                let row_h = 28;
                let visible = (list_r.3 / row_h).max(1) as usize;
                let prev = c.push_clip(list_r.inset(1));
                for (vi, idx) in (*scroll..(*scroll + visible).min(entries.len())).enumerate() {
                    let entry = &entries[idx];
                    let row_r = Rect(list_r.0 + 2, list_r.1 + 2 + vi as i32 * row_h, list_r.2 - 4, row_h);
                    if idx == *selected || row_r.has(cursor.0, cursor.1) {
                        c.rounded(row_r, 5, if idx == *selected { ROW_SEL } else { 0x26262a });
                    }
                    let prefix = if entry.is_dir { "▸ " } else { "  " };
                    let label = format!("{prefix}{}", entry.name);
                    let fg = if entry.is_dir { 0x71bdff } else { TEXT_FG };
                    c.text_box(Rect(row_r.0 + 8, row_r.1, row_r.2 - 16, row_r.3), &label, Face::Sans, 13.5, fg, -1, false);
                }
                c.pop_clip(prev);

                if *save {
                    let inp_r = Rect(r.0 + 20, list_r.bottom() + 10, r.2 - 40, 32);
                    c.rounded_border(inp_r, 7, INPUT_BG, 0x757575);
                    c.text_box(Rect(inp_r.0 + 10, inp_r.1, inp_r.2 - 20, inp_r.3), filename, Face::Sans, 13.5, TEXT_FG, -1, false);
                }

                let (b_cancel, b_ok) = picker_buttons(r);
                let ok_label = if *save { "Guardar" } else { "Abrir" };
                for (btn, label, primary) in [(b_cancel, "Cancelar", false), (b_ok, ok_label, true)] {
                    let hov = btn.has(cursor.0, cursor.1);
                    let bg = if primary {
                        if hov { PRIMARY_HOVER } else { PRIMARY_BG }
                    } else if hov {
                        BTN_HOVER
                    } else {
                        BTN_BG
                    };
                    c.rounded(btn, 7, bg);
                    c.text_box(btn, label, Face::SansSemi, 13.0, if primary { PRIMARY_FG } else { TEXT_FG }, 0, false);
                }
            }
        }
    }

    pub fn click(&mut self, win_w: i32, win_h: i32, x: i32, y: i32) -> DialogOutcome {
        match self {
            Dialog::Error(_) => {
                let r = modal_rect(win_w, win_h, 420, 160);
                let ok = Rect(r.right() - 104, r.bottom() - 48, 84, 30);
                if ok.has(x, y) || !r.has(x, y) {
                    return DialogOutcome::CloseModal;
                }
            }
            Dialog::Confirm { target, pending_path } => {
                let r = modal_rect(win_w, win_h, 440, 172);
                let (b_cancel, b_discard, b_save) = confirm_buttons(r);
                if b_cancel.has(x, y) {
                    return DialogOutcome::CloseModal;
                }
                if b_discard.has(x, y) {
                    return DialogOutcome::ConfirmDiscard {
                        target: *target,
                        pending_path: pending_path.clone(),
                    };
                }
                if b_save.has(x, y) {
                    return DialogOutcome::ConfirmSave {
                        target: *target,
                        pending_path: pending_path.clone(),
                    };
                }
            }
            Dialog::FilePicker {
                save,
                dir,
                entries,
                selected,
                scroll,
                filename,
                after_save_close,
                after_save_open,
            } => {
                let r = picker_rect(win_w, win_h);
                let (b_cancel, b_ok) = picker_buttons(r);
                if b_cancel.has(x, y) {
                    return DialogOutcome::CloseModal;
                }
                if b_ok.has(x, y) {
                    return activate_picker(
                        *save,
                        dir,
                        entries,
                        *selected,
                        filename,
                        *after_save_close,
                        after_save_open.clone(),
                    );
                }
                let list_r = picker_list_rect(r, *save);
                if list_r.has(x, y) {
                    let row_h = 28;
                    let idx = *scroll + ((y - list_r.1 - 2).max(0) / row_h) as usize;
                    if idx < entries.len() {
                        if entries[idx].is_dir {
                            let next_dir = entries[idx].path.clone();
                            *dir = next_dir;
                            *entries = read_entries(dir);
                            *selected = 0;
                            *scroll = 0;
                        } else if *selected == idx && !*save {
                            return DialogOutcome::OpenPath(entries[idx].path.clone());
                        } else {
                            *selected = idx;
                            if *save {
                                *filename = entries[idx].name.clone();
                            }
                        }
                    }
                }
            }
        }
        DialogOutcome::None
    }

    pub fn wheel(&mut self, dy: f64) {
        if let Dialog::FilePicker { entries, scroll, .. } = self {
            if dy > 0.0 {
                *scroll = (*scroll + 2).min(entries.len().saturating_sub(1));
            } else if dy < 0.0 {
                *scroll = scroll.saturating_sub(2);
            }
        }
    }

    pub fn key(&mut self, key: u32, text: &str) -> DialogOutcome {
        // Esc = 1, Enter = 28 / 96, Backspace = 14, Up = 103, Down = 108
        if key == 1 {
            return DialogOutcome::CloseModal;
        }
        match self {
            Dialog::Error(_) => {
                if key == 28 || key == 96 {
                    return DialogOutcome::CloseModal;
                }
            }
            Dialog::Confirm { target, pending_path } => {
                if key == 28 || key == 96 {
                    return DialogOutcome::ConfirmSave {
                        target: *target,
                        pending_path: pending_path.clone(),
                    };
                }
            }
            Dialog::FilePicker {
                save,
                dir,
                entries,
                selected,
                scroll,
                filename,
                after_save_close,
                after_save_open,
            } => match key {
                103 => {
                    *selected = selected.saturating_sub(1);
                    if *selected < *scroll {
                        *scroll = *selected;
                    }
                    if *save {
                        if let Some(e) = entries.get(*selected) {
                            if !e.is_dir {
                                *filename = e.name.clone();
                            }
                        }
                    }
                }
                108 => {
                    if *selected + 1 < entries.len() {
                        *selected += 1;
                    }
                    if *selected >= *scroll + 9 {
                        *scroll = *selected - 8;
                    }
                    if *save {
                        if let Some(e) = entries.get(*selected) {
                            if !e.is_dir {
                                *filename = e.name.clone();
                            }
                        }
                    }
                }
                14 if *save => {
                    filename.pop();
                }
                28 | 96 => {
                    return activate_picker(
                        *save,
                        dir,
                        entries,
                        *selected,
                        filename,
                        *after_save_close,
                        after_save_open.clone(),
                    );
                }
                _ if *save && !text.is_empty() => {
                    for ch in text.chars() {
                        if !ch.is_control() && ch != '/' {
                            filename.push(ch);
                        }
                    }
                }
                _ => {}
            },
        }
        DialogOutcome::None
    }
}

fn activate_picker(
    save: bool,
    dir: &mut PathBuf,
    entries: &mut Vec<FileEntry>,
    selected: usize,
    filename: &str,
    after_save_close: bool,
    after_save_open: Option<PathBuf>,
) -> DialogOutcome {
    if save {
        let name = filename.trim();
        if !name.is_empty() {
            return DialogOutcome::SavePath {
                path: dir.join(name),
                after_close: after_save_close,
                after_open: after_save_open,
            };
        }
    }
    if let Some(entry) = entries.get(selected) {
        if entry.is_dir {
            *dir = entry.path.clone();
            *entries = read_entries(dir);
            return DialogOutcome::None;
        }
        if !save {
            return DialogOutcome::OpenPath(entry.path.clone());
        }
    }
    DialogOutcome::None
}

fn read_entries(dir: &Path) -> Vec<FileEntry> {
    let mut out = Vec::new();
    if let Some(parent) = dir.parent() {
        out.push(FileEntry {
            name: "..".into(),
            path: parent.to_path_buf(),
            is_dir: true,
        });
    }
    let mut dirs = Vec::new();
    let mut files = Vec::new();
    if let Ok(rd) = fs::read_dir(dir) {
        for item in rd.flatten() {
            let path = item.path();
            let name = item.file_name().to_string_lossy().into_owned();
            if name.starts_with('.') {
                continue;
            }
            if path.is_dir() {
                dirs.push(FileEntry { name, path, is_dir: true });
            } else if path.is_file() {
                files.push(FileEntry { name, path, is_dir: false });
            }
        }
    }
    dirs.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    files.sort_by(|a, b| a.name.to_lowercase().cmp(&b.name.to_lowercase()));
    out.extend(dirs);
    out.extend(files);
    out
}

fn modal_rect(win_w: i32, win_h: i32, w: i32, h: i32) -> Rect {
    let mw = w.min(win_w - 32);
    let mh = h.min(win_h - 32);
    Rect((win_w - mw) / 2, (win_h - mh) / 2, mw, mh)
}

fn picker_rect(win_w: i32, win_h: i32) -> Rect {
    modal_rect(win_w, win_h, 520, 420)
}

fn picker_list_rect(r: Rect, save: bool) -> Rect {
    let bottom_pad = if save { 102 } else { 60 };
    Rect(r.0 + 20, r.1 + 66, r.2 - 40, (r.3 - 66 - bottom_pad).max(80))
}

fn picker_buttons(r: Rect) -> (Rect, Rect) {
    let ok = Rect(r.right() - 104, r.bottom() - 46, 84, 30);
    let cancel = Rect(ok.0 - 94, r.bottom() - 46, 84, 30);
    (cancel, ok)
}

fn confirm_buttons(r: Rect) -> (Rect, Rect, Rect) {
    let save = Rect(r.right() - 104, r.bottom() - 48, 84, 30);
    let discard = Rect(save.0 - 104, r.bottom() - 48, 94, 30);
    let cancel = Rect(discard.0 - 94, r.bottom() - 48, 84, 30);
    (cancel, discard, save)
}
