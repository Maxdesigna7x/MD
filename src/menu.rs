//! Adwaita-dark right-click context menu matching GTK4's native menus in MD.
use md_wayland::paint::{Canvas, Face, Rect};

const MENU_BG: u32 = 0x262629;
const MENU_BORDER: u32 = 0x3e3e43;
const MENU_HOVER: u32 = 0x39393e;
const MENU_SEP: u32 = 0x38383d;
const MENU_FG: u32 = 0xeeeeee;
const MENU_DIM: u32 = 0x6a6a70;
const MENU_HINT: u32 = 0x98989f;

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum MenuAction {
    Undo,
    Redo,
    Cut,
    Copy,
    Paste,
    Delete,
    SelectAll,
    OpenLink(String),
    CopyLink(String),
    Minimize,
    Maximize,
    Close,
}

#[derive(Clone)]
pub enum MenuItem {
    Action {
        label: &'static str,
        shortcut: &'static str,
        enabled: bool,
        action: MenuAction,
    },
    Separator,
}

pub struct ContextMenu {
    pub x: i32,
    pub y: i32,
    pub items: Vec<MenuItem>,
    pub target_find: bool,
    pub target_reader: bool,
}

impl ContextMenu {
    pub fn new(
        x: i32,
        y: i32,
        items: Vec<MenuItem>,
        target_find: bool,
        target_reader: bool,
    ) -> Self {
        Self {
            x,
            y,
            items,
            target_find,
            target_reader,
        }
    }

    pub fn bounds(&self, win_w: i32, win_h: i32) -> Rect {
        let w = 228;
        let mut h = 12; // top + bottom padding
        for it in &self.items {
            h += match it {
                MenuItem::Action { .. } => 30,
                MenuItem::Separator => 9,
            };
        }
        let x = self.x.min((win_w - w - 8).max(8)).max(8);
        let y = self.y.min((win_h - h - 8).max(8)).max(8);
        Rect(x, y, w, h)
    }

    pub fn draw(&self, c: &mut Canvas, win_w: i32, win_h: i32, cursor: (i32, i32)) {
        let r = self.bounds(win_w, win_h);
        // Subtle drop shadow
        c.rect_alpha(Rect(r.0 + 2, r.1 + 4, r.2, r.3), 0x000000, 90);
        c.rounded_border(r, 10, MENU_BG, MENU_BORDER);

        let mut iy = r.1 + 6;
        for it in &self.items {
            match it {
                MenuItem::Separator => {
                    c.rect(Rect(r.0 + 8, iy + 4, r.2 - 16, 1), MENU_SEP);
                    iy += 9;
                }
                MenuItem::Action {
                    label,
                    shortcut,
                    enabled,
                    ..
                } => {
                    let row = Rect(r.0 + 6, iy, r.2 - 12, 30);
                    let hov = *enabled && row.has(cursor.0, cursor.1);
                    if hov {
                        c.rounded(row, 6, MENU_HOVER);
                    }
                    let fg = if *enabled { MENU_FG } else { MENU_DIM };
                    c.text_box(
                        Rect(row.0 + 10, row.1, row.2 - 20, row.3),
                        label,
                        Face::Sans,
                        13.0,
                        fg,
                        -1,
                        false,
                    );
                    if !shortcut.is_empty() {
                        let hfg = if *enabled { MENU_HINT } else { MENU_DIM };
                        c.text_box(
                            Rect(row.0 + 10, row.1, row.2 - 20, row.3),
                            shortcut,
                            Face::Sans,
                            11.5,
                            hfg,
                            1,
                            false,
                        );
                    }
                    iy += 30;
                }
            }
        }
    }

    pub fn click(&self, win_w: i32, win_h: i32, mx: i32, my: i32) -> Option<MenuAction> {
        let r = self.bounds(win_w, win_h);
        if !r.has(mx, my) {
            return None;
        }
        let mut iy = r.1 + 6;
        for it in &self.items {
            match it {
                MenuItem::Separator => iy += 9,
                MenuItem::Action {
                    enabled, action, ..
                } => {
                    let row = Rect(r.0 + 6, iy, r.2 - 12, 30);
                    if *enabled && row.has(mx, my) {
                        return Some(action.clone());
                    }
                    iy += 30;
                }
            }
        }
        None
    }
}
