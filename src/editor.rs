//! Pure-Rust wrapped monospace text editor with selection, undo/redo, search highlight,
//! and O(log N) virtualized rendering.
use crate::layout::{BG, FOUND_BG, FOUND_FG, TEXT_FG, find_case_insensitive};
use md_wayland::paint::{Canvas, Face, FontAtlas, Rect};

const SEL_BG: u32 = 0x494949;
const SEL_FG: u32 = 0xffffff;
const CARET_FG: u32 = 0xffffff;

#[derive(Clone)]
struct VisualLine {
    char_start: usize,
    char_end: usize, // exclusive
    y: f32,
    h: f32,
    baseline: f32,
}

#[derive(Clone)]
struct UndoEntry {
    text: String,
    cursor: usize,
}

pub struct Editor {
    pub text: String,
    chars_cache: Vec<char>,
    chars_ready: bool,
    pub cursor: usize,          // char index
    pub anchor: usize,          // selection anchor char index
    pub scroll_y: f32,
    pub total_height: f32,
    pub version: u64,
    lines: Vec<VisualLine>,
    layout_key: (i32, i32, i32, u64), // (pane_w, zoom, scale, version)
    char_w: f32,
    undo: Vec<UndoEntry>,
    redo: Vec<UndoEntry>,
    pub dragging: bool,
}

impl Default for Editor {
    fn default() -> Self {
        Self {
            text: String::new(),
            chars_cache: Vec::new(),
            chars_ready: true,
            cursor: 0,
            anchor: 0,
            scroll_y: 0.0,
            total_height: 0.0,
            version: 0,
            lines: Vec::new(),
            layout_key: (0, 0, 0, u64::MAX),
            char_w: 9.0,
            undo: Vec::new(),
            redo: Vec::new(),
            dragging: false,
        }
    }
}

impl Editor {
    pub fn set_text(&mut self, s: &str) {
        self.text.clear();
        self.text.push_str(s);
        self.chars_cache.clear();
        self.chars_cache.shrink_to_fit();
        self.chars_ready = self.text.is_empty();
        self.cursor = 0;
        self.anchor = 0;
        self.scroll_y = 0.0;
        self.undo.clear();
        self.redo.clear();
        self.version = self.version.wrapping_add(1);
    }

    fn ensure_chars(&mut self) {
        if !self.chars_ready {
            self.chars_cache = self.text.chars().collect();
            self.chars_ready = true;
        }
    }

    pub fn char_count(&self) -> usize {
        if self.chars_ready {
            self.chars_cache.len()
        } else {
            self.text.chars().count()
        }
    }

    pub fn can_undo(&self) -> bool {
        !self.undo.is_empty()
    }

    pub fn can_redo(&self) -> bool {
        !self.redo.is_empty()
    }

    fn push_undo(&mut self) {
        if self.undo.len() >= 128 {
            self.undo.remove(0);
        }
        self.undo.push(UndoEntry {
            text: self.text.clone(),
            cursor: self.cursor,
        });
        self.redo.clear();
    }

    fn rebuild_text(&mut self) {
        self.text = self.chars_cache.iter().collect();
        self.version = self.version.wrapping_add(1);
    }

    pub fn selection_range(&self) -> Option<(usize, usize)> {
        if self.cursor == self.anchor {
            None
        } else {
            Some((self.cursor.min(self.anchor), self.cursor.max(self.anchor)))
        }
    }

    pub fn selected_text(&self) -> Option<String> {
        let (a, b) = self.selection_range()?;
        Some(self.chars_cache[a..b].iter().collect())
    }

    fn delete_selection_internal(&mut self) -> bool {
        if let Some((a, b)) = self.selection_range() {
            self.chars_cache.drain(a..b);
            self.cursor = a;
            self.anchor = a;
            true
        } else {
            false
        }
    }

    pub fn insert_str(&mut self, s: &str) -> bool {
        if s.is_empty() {
            return false;
        }
        self.ensure_chars();
        self.push_undo();
        self.delete_selection_internal();
        let norm = s.replace("\r\n", "\n").replace('\r', "\n");
        let added: Vec<char> = norm.chars().collect();
        let n = added.len();
        self.chars_cache.splice(self.cursor..self.cursor, added);
        self.cursor += n;
        self.anchor = self.cursor;
        self.rebuild_text();
        true
    }

    pub fn backspace(&mut self) -> bool {
        self.ensure_chars();
        if self.selection_range().is_some() {
            self.push_undo();
            self.delete_selection_internal();
            self.rebuild_text();
            return true;
        }
        if self.cursor > 0 {
            self.push_undo();
            self.cursor -= 1;
            self.chars_cache.remove(self.cursor);
            self.anchor = self.cursor;
            self.rebuild_text();
            return true;
        }
        false
    }

    pub fn delete(&mut self) -> bool {
        self.ensure_chars();
        if self.selection_range().is_some() {
            self.push_undo();
            self.delete_selection_internal();
            self.rebuild_text();
            return true;
        }
        if self.cursor < self.chars_cache.len() {
            self.push_undo();
            self.chars_cache.remove(self.cursor);
            self.anchor = self.cursor;
            self.rebuild_text();
            return true;
        }
        false
    }

    pub fn undo(&mut self) -> bool {
        let Some(entry) = self.undo.pop() else {
            return false;
        };
        self.redo.push(UndoEntry {
            text: self.text.clone(),
            cursor: self.cursor,
        });
        self.text = entry.text;
        self.chars_cache = self.text.chars().collect();
        self.chars_ready = true;
        self.cursor = entry.cursor.min(self.chars_cache.len());
        self.anchor = self.cursor;
        self.version = self.version.wrapping_add(1);
        true
    }

    pub fn redo(&mut self) -> bool {
        let Some(entry) = self.redo.pop() else {
            return false;
        };
        self.undo.push(UndoEntry {
            text: self.text.clone(),
            cursor: self.cursor,
        });
        self.text = entry.text;
        self.chars_cache = self.text.chars().collect();
        self.chars_ready = true;
        self.cursor = entry.cursor.min(self.chars_cache.len());
        self.anchor = self.cursor;
        self.version = self.version.wrapping_add(1);
        true
    }

    pub fn select_all(&mut self) {
        self.ensure_chars();
        self.anchor = 0;
        self.cursor = self.chars_cache.len();
    }

    pub fn move_left(&mut self, shift: bool, word: bool) {
        self.ensure_chars();
        if !shift && self.selection_range().is_some() {
            self.cursor = self.cursor.min(self.anchor);
            self.anchor = self.cursor;
            return;
        }
        if word {
            while self.cursor > 0 && self.chars_cache[self.cursor - 1].is_whitespace() {
                self.cursor -= 1;
            }
            while self.cursor > 0 && !self.chars_cache[self.cursor - 1].is_whitespace() {
                self.cursor -= 1;
            }
        } else if self.cursor > 0 {
            self.cursor -= 1;
        }
        if !shift {
            self.anchor = self.cursor;
        }
    }

    pub fn move_right(&mut self, shift: bool, word: bool) {
        self.ensure_chars();
        if !shift && self.selection_range().is_some() {
            self.cursor = self.cursor.max(self.anchor);
            self.anchor = self.cursor;
            return;
        }
        let n = self.chars_cache.len();
        if word {
            while self.cursor < n && !self.chars_cache[self.cursor].is_whitespace() {
                self.cursor += 1;
            }
            while self.cursor < n && self.chars_cache[self.cursor].is_whitespace() {
                self.cursor += 1;
            }
        } else if self.cursor < n {
            self.cursor += 1;
        }
        if !shift {
            self.anchor = self.cursor;
        }
    }

    pub fn move_home(&mut self, shift: bool, ctrl: bool) {
        self.ensure_chars();
        if ctrl {
            self.cursor = 0;
        } else {
            while self.cursor > 0 && self.chars_cache[self.cursor - 1] != '\n' {
                self.cursor -= 1;
            }
        }
        if !shift {
            self.anchor = self.cursor;
        }
    }

    pub fn move_end(&mut self, shift: bool, ctrl: bool) {
        self.ensure_chars();
        let n = self.chars_cache.len();
        if ctrl {
            self.cursor = n;
        } else {
            while self.cursor < n && self.chars_cache[self.cursor] != '\n' {
                self.cursor += 1;
            }
        }
        if !shift {
            self.anchor = self.cursor;
        }
    }

    pub fn move_vertical(&mut self, delta: isize, shift: bool) {
        if self.lines.is_empty() {
            return;
        }
        let li = self.visual_line_of(self.cursor);
        let col = self.cursor.saturating_sub(self.lines[li].char_start);
        let next_li = (li as isize + delta).clamp(0, self.lines.len() as isize - 1) as usize;
        let target = &self.lines[next_li];
        let max_col = target.char_end.saturating_sub(target.char_start);
        self.cursor = target.char_start + col.min(max_col);
        if !shift {
            self.anchor = self.cursor;
        }
    }

    fn visual_line_of(&self, ch: usize) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let idx = self.lines.partition_point(|l| l.char_end < ch);
        if idx < self.lines.len() {
            // If ch == char_end and next line starts at ch, prefer next line if not at newline
            if idx + 1 < self.lines.len() && self.lines[idx + 1].char_start == ch {
                idx + 1
            } else {
                idx
            }
        } else {
            self.lines.len() - 1
        }
    }

    pub fn ensure_layout(&mut self, font: &mut FontAtlas, pane_w: i32, zoom: i32, scale: i32) {
        self.ensure_chars();
        let key = (pane_w, zoom, scale, self.version);
        if self.layout_key == key {
            return;
        }
        // Preserve viewport anchor character when resizing or zooming the same text
        let prev_anchor = if self.layout_key.3 == self.version
            && !self.lines.is_empty()
            && self.scroll_y > 0.5
        {
            let idx = self
                .lines
                .partition_point(|l| l.y + l.h < self.scroll_y)
                .min(self.lines.len() - 1);
            let l = &self.lines[idx];
            Some((l.char_start, (self.scroll_y - l.y).max(0.0)))
        } else {
            None
        };
        self.layout_key = key;
        self.lines.clear();

        let px = 15.0 * (zoom as f32 / 100.0);
        let char_w = font.advance('M', Face::Mono, px, scale).max(4.0);
        self.char_w = char_w;
        let line_h = font.line_height(Face::Mono, px).ceil();
        let baseline_off = (font.ascent_ratio(Face::Mono) * px).ceil();
        let avail_w = (pane_w - 72).max(48) as f32; // left 36 + right 36
        let max_cols = (avail_w / char_w).floor().max(8.0) as usize;

        let mut y = 25.0f32; // top_margin
        let n = self.chars_cache.len();
        let mut i = 0usize;

        loop {
            let para_start = i;
            while i < n && self.chars_cache[i] != '\n' {
                i += 1;
            }
            let para_end = i;

            if para_start == para_end {
                self.lines.push(VisualLine {
                    char_start: para_start,
                    char_end: para_end,
                    y,
                    h: line_h,
                    baseline: y + baseline_off,
                });
                y += line_h + 4.0;
            } else {
                let mut pos = para_start;
                while pos < para_end {
                    let rem = para_end - pos;
                    let take = if rem <= max_cols {
                        rem
                    } else {
                        // Word wrap: look back for space
                        let mut br = max_cols;
                        while br > 1 && !self.chars_cache[pos + br - 1].is_whitespace() {
                            br -= 1;
                        }
                        if br <= 1 { max_cols } else { br }
                    };
                    let end = pos + take;
                    self.lines.push(VisualLine {
                        char_start: pos,
                        char_end: end,
                        y,
                        h: line_h,
                        baseline: y + baseline_off,
                    });
                    pos = end;
                    y += line_h + if pos < para_end { 5.0 } else { 4.0 };
                }
            }

            if i < n && self.chars_cache[i] == '\n' {
                i += 1;
                continue;
            }
            break;
        }
        self.total_height = y + 56.0; // bottom_margin
        if let Some((top_char, sub_y)) = prev_anchor {
            self.scroll_y = (self.y_for_char(top_char) + sub_y).max(0.0);
        }
    }

    pub fn ensure_cursor_visible(&mut self, pane_h: i32) {
        if self.lines.is_empty() || pane_h <= 0 {
            return;
        }
        let li = self.visual_line_of(self.cursor);
        let l = &self.lines[li];
        let margin = 24.0;
        if l.y < self.scroll_y + margin {
            self.scroll_y = (l.y - margin).max(0.0);
        } else if l.y + l.h > self.scroll_y + pane_h as f32 - margin {
            self.scroll_y = (l.y + l.h - pane_h as f32 + margin).max(0.0);
        }
        self.clamp_scroll(pane_h);
    }

    pub fn clamp_scroll(&mut self, pane_h: i32) {
        let max_s = (self.total_height - pane_h as f32).max(0.0);
        self.scroll_y = self.scroll_y.clamp(0.0, max_s);
    }

    fn hit_line(&self, pane: Rect, mx: i32, my: i32) -> Option<(&VisualLine, f32)> {
        let doc_y = (my - pane.1) as f32 + self.scroll_y;
        let idx = self.lines.partition_point(|l| l.y + l.h < doc_y);
        let line = self.lines.get(idx).or_else(|| self.lines.last())?;
        Some((line, (mx - pane.0 - 36) as f32 / self.char_w))
    }

    pub fn hit_test(&self, pane: Rect, mx: i32, my: i32) -> usize {
        let Some((line, col)) = self.hit_line(pane, mx, my) else {
            return 0;
        };
        line.char_start + (col.round() as usize).min(line.char_end - line.char_start)
    }

    pub fn select_word_at(&mut self, pane: Rect, mx: i32, my: i32) -> bool {
        let Some((line, col)) = self.hit_line(pane, mx, my) else {
            return false;
        };
        let y = (my - pane.1) as f32 + self.scroll_y;
        if col < 0.0 || y < line.y || y >= line.y + line.h {
            return false;
        }
        // Hit the character cell, not the nearest insertion point.
        let pos = line.char_start + col.floor() as usize;
        let chars = &self.chars_cache;
        let word = |c: char| c.is_alphanumeric() || unicode_ident::is_xid_continue(c);
        if pos >= line.char_end || !chars.get(pos).copied().is_some_and(word) {
            return false;
        }
        let mut start = pos;
        let mut end = pos + 1;
        while start > 0 && word(chars[start - 1]) {
            start -= 1;
        }
        while end < chars.len() && word(chars[end]) {
            end += 1;
        }
        self.anchor = start;
        self.cursor = end;
        true
    }

    pub fn y_for_char(&self, ch: usize) -> f32 {
        if self.lines.is_empty() {
            return 0.0;
        }
        let li = self.visual_line_of(ch.min(self.chars_cache.len()));
        self.lines[li].y
    }

    pub fn char_at_y(&self, y: f32) -> usize {
        if self.lines.is_empty() {
            return 0;
        }
        let idx = self
            .lines
            .partition_point(|l| l.y + l.h < y)
            .min(self.lines.len() - 1);
        self.lines[idx].char_start
    }

    pub fn search(&self, query: &str) -> Vec<(usize, usize)> {
        let mut hits = Vec::new();
        if query.is_empty() {
            return hits;
        }
        let q_lower = query.to_lowercase();
        let q_chars = q_lower.chars().count();
        find_case_insensitive(&self.text, &q_lower, q_chars, |a, b| {
            hits.push((a, b));
        });
        hits
    }

    pub fn draw(
        &self,
        c: &mut Canvas,
        pane: Rect,
        zoom: i32,
        focused: bool,
        active_hit: Option<(usize, usize)>,
    ) {
        let prev = c.push_clip(pane);
        c.rect(pane, BG);
        let px = 15.0 * (zoom as f32 / 100.0);
        let left_x = pane.0 as f32 + 36.0;
        let sel = self.selection_range();

        let first = self
            .lines
            .partition_point(|l| l.y + l.h < self.scroll_y - 4.0);

        for (li, line) in self.lines.iter().enumerate().skip(first) {
            let sy = pane.1 as f32 + line.y - self.scroll_y;
            if sy > pane.bottom() as f32 + 4.0 {
                break;
            }
            let base_y = pane.1 as f32 + line.baseline - self.scroll_y;

            // Selection background
            if let Some((sa, sb)) = sel {
                let oa = sa.max(line.char_start);
                let ob = sb.min(line.char_end);
                if oa < ob {
                    let x0 = left_x + (oa - line.char_start) as f32 * self.char_w;
                    let w = (ob - oa) as f32 * self.char_w;
                    c.rect(
                        Rect(x0.round() as i32, sy.round() as i32, w.ceil() as i32, line.h.round() as i32),
                        SEL_BG,
                    );
                }
            }

            // Search highlight
            if let Some((ha, hb)) = active_hit {
                let oa = ha.max(line.char_start);
                let ob = hb.min(line.char_end);
                if oa < ob {
                    let x0 = left_x + (oa - line.char_start) as f32 * self.char_w;
                    let w = (ob - oa) as f32 * self.char_w;
                    c.rect(
                        Rect(x0.round() as i32, sy.round() as i32, w.ceil() as i32, line.h.round() as i32),
                        FOUND_BG,
                    );
                }
            }

            // Draw text line
            let slice: String = self.chars_cache[line.char_start..line.char_end].iter().collect();
            if !slice.is_empty() {
                c.draw_text_at(left_x, base_y, &slice, Face::Mono, px, TEXT_FG);
                // Overdraw selected/found characters in white for crisp contrast
                if let Some((sa, sb)) = sel {
                    let oa = sa.max(line.char_start);
                    let ob = sb.min(line.char_end);
                    if oa < ob {
                        let sub: String = self.chars_cache[oa..ob].iter().collect();
                        let x0 = left_x + (oa - line.char_start) as f32 * self.char_w;
                        c.draw_text_at(x0, base_y, &sub, Face::Mono, px, SEL_FG);
                    }
                }
                if let Some((ha, hb)) = active_hit {
                    let oa = ha.max(line.char_start);
                    let ob = hb.min(line.char_end);
                    if oa < ob {
                        let sub: String = self.chars_cache[oa..ob].iter().collect();
                        let x0 = left_x + (oa - line.char_start) as f32 * self.char_w;
                        c.draw_text_at(x0, base_y, &sub, Face::Mono, px, FOUND_FG);
                    }
                }
            }

            // Draw caret
            if focused && li == self.visual_line_of(self.cursor) {
                let col = self.cursor.saturating_sub(line.char_start);
                let cx = (left_x + col as f32 * self.char_w).round() as i32;
                c.rect(Rect(cx, sy.round() as i32, 2, line.h.round() as i32), CARET_FG);
            }
        }
        c.pop_clip(prev);
    }
}
