//! Layout and virtualized rendering for the Reader pane.
//! Uses a single contiguous text arena (`text_buf`), indexed link table, and
//! same-style segment coalescing for minimal memory footprint even on multi-MB documents.
use crate::highlight;
use crate::markdown::{DocItem, ParaKind, ParsedDoc, RunStyle, TextRun};
use md_wayland::paint::{Canvas, Face, FontAtlas, Rect};
use pulldown_cmark::Alignment;
use std::collections::HashMap;
use std::path::Path;

pub const BG: u32 = 0x181818;
pub const TEXT_FG: u32 = 0xdedede;
pub const HEADING_FG: u32 = 0xfafafa;
pub const BOLD_FG: u32 = 0xffffff;
pub const QUOTE_FG: u32 = 0xb9b9b9;
pub const MUTED_FG: u32 = 0xa5a5a5;
pub const LINK_FG: u32 = 0x71bdff;
pub const INLINE_CODE_BG: u32 = 0x202022;
pub const SNIPPET_BG: u32 = 0x1e1e20;
pub const TABLE_BORDER: u32 = 0x353537;
pub const TABLE_HEAD_BG: u32 = 0x222224;
pub const TABLE_ODD_BG: u32 = 0x171718;
pub const TABLE_EVEN_BG: u32 = 0x1d1d1f;
pub const FOUND_BG: u32 = 0x805018;
pub const FOUND_FG: u32 = 0xffffff;
pub const READER_SEL_BG: u32 = 0x494949;
pub const READER_SEL_FG: u32 = 0xffffff;

const NO_LINK: u32 = u32::MAX;
const FLAG_UNDERLINE: u8 = 1;
const FLAG_STRIKE: u8 = 2;

pub fn reading_margins(width: i32) -> (i32, i32) {
    let padding = (width - 840).max(width * 14 / 100).max(28).min(width);
    (padding / 2, padding - padding / 2)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct ReaderPos {
    pub item_index: usize,
    pub cell_index: usize,
    pub char_offset: usize,
}

#[derive(Clone)]
pub struct DecodedImage {
    pub w: u32,
    pub h: u32,
    pub rgba: Vec<u8>,
}

/// Zero-allocation visual text segment referencing `ReaderLayout::text_buf`.
#[derive(Clone, Copy)]
pub struct LaidSegment {
    pub x: f32,
    pub w: f32,
    pub byte_start: u32,
    pub byte_end: u32,
    pub face: Face,
    pub px: f32,
    pub color: u32,
    pub bg: u32, // 0 = no background
    pub flags: u8,
    pub link_id: u32,
    pub char_start: u32,
    pub char_end: u32,
}

impl LaidSegment {
    #[inline]
    fn can_merge_with(&self, other: &Self) -> bool {
        self.byte_end == other.byte_start
            && self.char_end == other.char_start
            && self.face == other.face
            && (self.px - other.px).abs() < 0.01
            && self.color == other.color
            && self.bg == other.bg
            && self.flags == other.flags
            && self.link_id == other.link_id
    }
}

#[derive(Clone)]
pub struct LaidLine {
    pub y: f32,
    pub h: f32,
    pub baseline: f32,
    pub segments: Vec<LaidSegment>,
}

#[derive(Clone)]
pub struct LaidCell {
    pub x: f32,
    pub w: f32,
    pub align: Alignment,
    pub lines: Vec<LaidLine>,
    pub text_start: u32,
    pub text_end: u32,
}

#[derive(Clone)]
pub struct LaidRow {
    pub y: f32,
    pub h: f32,
    pub cells: Vec<LaidCell>,
}

#[derive(Clone)]
pub enum LaidContent {
    Lines {
        lines: Vec<LaidLine>,
        text_start: u32,
        text_end: u32,
    },
    Code {
        lines: Vec<LaidLine>,
        text_start: u32,
        text_end: u32,
        pad_x: f32,
        pad_y: f32,
    },
    Table {
        rows: Vec<LaidRow>,
        total_w: f32,
    },
    Image {
        url: String,
        alt: String,
        disp_w: i32,
        disp_h: i32,
        loaded: bool,
    },
}

#[derive(Clone)]
pub struct LaidItem {
    pub item_index: usize,
    pub y: f32,
    pub h: f32,
    pub content: LaidContent,
}

#[derive(Clone, Debug)]
pub struct ReaderHit {
    pub item_index: usize,
    pub cell_index: Option<usize>,
    pub char_start: usize,
    pub char_end: usize,
    pub y: f32,
}

#[derive(Default)]
pub struct ReaderLayout {
    pub text_buf: String,
    pub links: Vec<String>,
    pub items: Vec<LaidItem>,
    pub total_height: f32,
    pub col_width: i32,
    pub zoom_percent: i32,
    pub scale: i32,
}

fn push_seg(segs: &mut Vec<LaidSegment>, seg: LaidSegment) {
    if seg.byte_start == seg.byte_end {
        return;
    }
    if let Some(last) = segs.last_mut() {
        if last.can_merge_with(&seg) {
            last.byte_end = seg.byte_end;
            last.char_end = seg.char_end;
            last.w += seg.w;
            return;
        }
    }
    segs.push(seg);
}

fn run_face_and_color(style: &RunStyle, is_heading: bool, is_table_head: bool) -> (Face, u32) {
    let bold = style.bold || is_heading || is_table_head;
    let face = if style.code {
        if bold {
            Face::MonoBold
        } else if style.italic {
            Face::MonoItalic
        } else {
            Face::Mono
        }
    } else if bold && style.italic {
        Face::SansBoldItalic
    } else if bold {
        Face::SansBold
    } else if style.italic {
        Face::SansItalic
    } else {
        Face::Sans
    };

    let color = if style.link.is_some() {
        LINK_FG
    } else if is_heading {
        HEADING_FG
    } else if is_table_head || style.bold {
        BOLD_FG
    } else if style.quote {
        QUOTE_FG
    } else if style.muted {
        MUTED_FG
    } else {
        TEXT_FG
    };
    (face, color)
}

#[allow(clippy::too_many_arguments)]
fn wrap_runs(
    text_buf: &mut String,
    links: &mut Vec<String>,
    font: &mut FontAtlas,
    runs: &[TextRun],
    max_w: f32,
    base_px: f32,
    line_extra: f32,
    is_heading: bool,
    is_table_head: bool,
    scale: i32,
) -> (Vec<LaidLine>, u32, u32) {
    let text_start = text_buf.len() as u32;
    let mut lines: Vec<LaidLine> = Vec::new();
    let mut cur_segs: Vec<LaidSegment> = Vec::new();
    let mut cur_x = 0.0f32;
    let mut y = 0.0f32;
    let mut char_offset = 0u32;

    let base_face = if is_heading || is_table_head {
        Face::SansBold
    } else {
        Face::Sans
    };
    let line_h = font.line_height(base_face, base_px).ceil();
    let baseline_off = (font.ascent_ratio(base_face) * base_px).ceil();

    let flush_line = |lines: &mut Vec<LaidLine>,
                      cur_segs: &mut Vec<LaidSegment>,
                      cur_x: &mut f32,
                      y: &mut f32| {
        lines.push(LaidLine {
            y: *y,
            h: line_h,
            baseline: *y + baseline_off,
            segments: std::mem::take(cur_segs),
        });
        *y += line_h + line_extra;
        *cur_x = 0.0;
    };

    for run in runs {
        let (face, color) = run_face_and_color(&run.style, is_heading, is_table_head);
        let px = if run.style.code { base_px * 0.9 } else { base_px };
        let bg = if run.style.code { INLINE_CODE_BG } else { 0 };
        let mut flags = 0u8;
        let link_id = if let Some(url) = &run.style.link {
            flags |= FLAG_UNDERLINE;
            let id = links.len() as u32;
            links.push(url.clone());
            id
        } else {
            NO_LINK
        };
        if run.style.strike {
            flags |= FLAG_STRIKE;
        }

        for (line_idx, raw_part) in run.text.split('\n').enumerate() {
            if line_idx > 0 {
                text_buf.push('\n');
                char_offset += 1;
                flush_line(&mut lines, &mut cur_segs, &mut cur_x, &mut y);
            }
            let mut rest = raw_part;
            while !rest.is_empty() {
                let is_ws = rest.chars().next().unwrap().is_whitespace();
                let split_at = rest
                    .char_indices()
                    .find(|&(_, ch)| ch.is_whitespace() != is_ws)
                    .map(|(i, _)| i)
                    .unwrap_or(rest.len());
                let token = &rest[..split_at];
                rest = &rest[split_at..];

                let token_w = font.measure(token, face, px, scale);
                let token_chars = token.chars().count() as u32;

                if cur_x > 0.0 && cur_x + token_w > max_w && !is_ws {
                    flush_line(&mut lines, &mut cur_segs, &mut cur_x, &mut y);
                }

                if token_w > max_w && max_w > 12.0 {
                    let mut chunk_b_start = text_buf.len() as u32;
                    let mut chunk_c_start = char_offset;
                    let mut chunk_w = 0.0f32;
                    for ch in token.chars() {
                        let cw = font.advance(ch, face, px, scale);
                        if cur_x + chunk_w + cw > max_w
                            && (text_buf.len() as u32 > chunk_b_start || cur_x > 0.0)
                        {
                            let b_end = text_buf.len() as u32;
                            if b_end > chunk_b_start {
                                push_seg(
                                    &mut cur_segs,
                                    LaidSegment {
                                        x: cur_x,
                                        w: chunk_w,
                                        byte_start: chunk_b_start,
                                        byte_end: b_end,
                                        face,
                                        px,
                                        color,
                                        bg,
                                        flags,
                                        link_id,
                                        char_start: chunk_c_start,
                                        char_end: char_offset,
                                    },
                                );
                                chunk_b_start = b_end;
                                chunk_c_start = char_offset;
                                chunk_w = 0.0;
                            }
                            flush_line(&mut lines, &mut cur_segs, &mut cur_x, &mut y);
                        }
                        text_buf.push(ch);
                        chunk_w += cw;
                        char_offset += 1;
                    }
                    let b_end = text_buf.len() as u32;
                    if b_end > chunk_b_start {
                        push_seg(
                            &mut cur_segs,
                            LaidSegment {
                                x: cur_x,
                                w: chunk_w,
                                byte_start: chunk_b_start,
                                byte_end: b_end,
                                face,
                                px,
                                color,
                                bg,
                                flags,
                                link_id,
                                char_start: chunk_c_start,
                                char_end: char_offset,
                            },
                        );
                        cur_x += chunk_w;
                    }
                } else {
                    if cur_x == 0.0 && is_ws && !lines.is_empty() {
                        text_buf.push_str(token);
                        char_offset += token_chars;
                        continue;
                    }
                    let b_start = text_buf.len() as u32;
                    let c_start = char_offset;
                    text_buf.push_str(token);
                    let b_end = text_buf.len() as u32;
                    char_offset += token_chars;
                    push_seg(
                        &mut cur_segs,
                        LaidSegment {
                            x: cur_x,
                            w: token_w,
                            byte_start: b_start,
                            byte_end: b_end,
                            face,
                            px,
                            color,
                            bg,
                            flags,
                            link_id,
                            char_start: c_start,
                            char_end: char_offset,
                        },
                    );
                    cur_x += token_w;
                }
            }
        }
    }

    if !cur_segs.is_empty() || lines.is_empty() {
        flush_line(&mut lines, &mut cur_segs, &mut cur_x, &mut y);
    }

    let text_end = text_buf.len() as u32;
    (lines, text_start, text_end)
}

impl ReaderLayout {
    pub fn rebuild(
        &mut self,
        doc: &ParsedDoc,
        font: &mut FontAtlas,
        col_width: i32,
        zoom_percent: i32,
        scale: i32,
        images: &HashMap<String, DecodedImage>,
    ) {
        self.items.clear();
        self.text_buf.clear();
        self.links.clear();
        self.col_width = col_width;
        self.zoom_percent = zoom_percent;
        self.scale = scale;

        let z = zoom_percent as f32 / 100.0;
        let max_w = (col_width - 2).max(48) as f32;
        let mut y = 32.0f32;

        for (item_index, item) in doc.items.iter().enumerate() {
            match item {
                DocItem::Paragraph { kind, runs, .. } => {
                    let (px, above, below, is_heading) = match kind {
                        ParaKind::Heading(1) => (25.0 * 1.333 * z, 4.0, 12.0, true),
                        ParaKind::Heading(2) => (18.0 * 1.333 * z, 16.0, 12.0, true),
                        ParaKind::Heading(_) => (14.0 * 1.333 * z, 10.0, 12.0, true),
                        ParaKind::ListItem { .. } => (17.0 * z, 0.0, 6.0, false),
                        ParaKind::Rule => (17.0 * z, 6.0, 12.0, false),
                        _ => (17.0 * z, 0.0, 10.0, false),
                    };
                    y += above;
                    let (lines, text_start, text_end) = wrap_runs(
                        &mut self.text_buf,
                        &mut self.links,
                        font,
                        runs,
                        max_w,
                        px,
                        5.0,
                        is_heading,
                        false,
                        scale,
                    );
                    let h = lines.last().map(|l| l.y + l.h).unwrap_or(0.0);
                    self.items.push(LaidItem {
                        item_index,
                        y,
                        h,
                        content: LaidContent::Lines {
                            lines,
                            text_start,
                            text_end,
                        },
                    });
                    y += h + below;
                }
                DocItem::CodeBlock { text, spans, .. } => {
                    let px = 15.0 * z;
                    let pad_x = 16.0;
                    let pad_y = 14.0;
                    let inner_w = (max_w - pad_x * 2.0).max(40.0);
                    let line_h = font.line_height(Face::Mono, px).ceil();
                    let baseline_off = (font.ascent_ratio(Face::Mono) * px).ceil();

                    let text_start = self.text_buf.len() as u32;
                    self.text_buf.push_str(text);
                    let text_end = self.text_buf.len() as u32;

                    let mut laid_lines: Vec<LaidLine> = Vec::new();
                    let mut ly = 0.0f32;
                    let mut byte_off = 0usize;
                    let mut char_off = 0u32;

                    for raw_line in text.split('\n') {
                        let line_start_byte = byte_off;
                        let mut segs: Vec<LaidSegment> = Vec::new();
                        let mut cx = 0.0f32;

                        let mut cur_b_start = text_start + line_start_byte as u32;
                        let mut cur_b_end = cur_b_start;
                        let mut cur_color = 0xe2e2e2u32;
                        let mut cur_w = 0.0f32;
                        let mut seg_char_start = char_off;

                        for (rel_b, ch) in raw_line.char_indices() {
                            let col = highlight::color_at(spans, line_start_byte + rel_b);
                            let cw = font.advance(ch, Face::Mono, px, scale);
                            let ch_len = ch.len_utf8() as u32;

                            if cx + cur_w + cw > inner_w && (cur_b_end > cur_b_start || cx > 0.0) {
                                if cur_b_end > cur_b_start {
                                    push_seg(
                                        &mut segs,
                                        LaidSegment {
                                            x: cx,
                                            w: cur_w,
                                            byte_start: cur_b_start,
                                            byte_end: cur_b_end,
                                            face: Face::Mono,
                                            px,
                                            color: cur_color,
                                            bg: 0,
                                            flags: 0,
                                            link_id: NO_LINK,
                                            char_start: seg_char_start,
                                            char_end: char_off,
                                        },
                                    );
                                    cur_b_start = cur_b_end;
                                    seg_char_start = char_off;
                                    cur_w = 0.0;
                                }
                                laid_lines.push(LaidLine {
                                    y: ly,
                                    h: line_h,
                                    baseline: ly + baseline_off,
                                    segments: std::mem::take(&mut segs),
                                });
                                ly += line_h + 4.0;
                                cx = 0.0;
                            }

                            if col != cur_color && cur_b_end > cur_b_start {
                                push_seg(
                                    &mut segs,
                                    LaidSegment {
                                        x: cx,
                                        w: cur_w,
                                        byte_start: cur_b_start,
                                        byte_end: cur_b_end,
                                        face: Face::Mono,
                                        px,
                                        color: cur_color,
                                        bg: 0,
                                        flags: 0,
                                        link_id: NO_LINK,
                                        char_start: seg_char_start,
                                        char_end: char_off,
                                    },
                                );
                                cx += cur_w;
                                cur_b_start = cur_b_end;
                                seg_char_start = char_off;
                                cur_w = 0.0;
                            }
                            cur_color = col;
                            cur_b_end += ch_len;
                            cur_w += cw;
                            char_off += 1;
                        }
                        if cur_b_end > cur_b_start {
                            push_seg(
                                &mut segs,
                                LaidSegment {
                                    x: cx,
                                    w: cur_w,
                                    byte_start: cur_b_start,
                                    byte_end: cur_b_end,
                                    face: Face::Mono,
                                    px,
                                    color: cur_color,
                                    bg: 0,
                                    flags: 0,
                                    link_id: NO_LINK,
                                    char_start: seg_char_start,
                                    char_end: char_off,
                                },
                            );
                        }
                        laid_lines.push(LaidLine {
                            y: ly,
                            h: line_h,
                            baseline: ly + baseline_off,
                            segments: segs,
                        });
                        ly += line_h + 4.0;
                        byte_off += raw_line.len() + 1;
                        char_off += 1;
                    }
                    let content_h = (ly - 4.0).max(line_h);
                    let total_h = content_h + pad_y * 2.0;
                    self.items.push(LaidItem {
                        item_index,
                        y,
                        h: total_h,
                        content: LaidContent::Code {
                            lines: laid_lines,
                            text_start,
                            text_end,
                            pad_x,
                            pad_y,
                        },
                    });
                    y += total_h + 12.0;
                }
                DocItem::Table { align, rows, .. } => {
                    let cols = align.len().max(1);
                    let cell_px = 16.0 * z;
                    let cell_pad_x = 12.0;
                    let cell_pad_y = 8.0;
                    let col_w = (((max_w - 2.0 - (cols as f32 - 1.0)) / cols as f32)
                        - cell_pad_x * 2.0)
                        .max(80.0);
                    let cell_outer_w = col_w + cell_pad_x * 2.0;
                    let total_w = 2.0 + cols as f32 * cell_outer_w + (cols as f32 - 1.0);

                    let mut laid_rows: Vec<LaidRow> = Vec::with_capacity(rows.len());
                    let mut ry = 1.0f32;
                    for (r_idx, row) in rows.iter().enumerate() {
                        let is_head = r_idx == 0;
                        let mut laid_cells = Vec::with_capacity(cols);
                        let mut max_cell_h = 0.0f32;
                        let mut cx = 1.0f32;
                        for c_idx in 0..cols {
                            let runs = row.get(c_idx).map(|v| v.as_slice()).unwrap_or(&[]);
                            let (lines, text_start, text_end) = wrap_runs(
                                &mut self.text_buf,
                                &mut self.links,
                                font,
                                runs,
                                col_w,
                                cell_px,
                                4.0,
                                false,
                                is_head,
                                scale,
                            );
                            let lh = lines.last().map(|l| l.y + l.h).unwrap_or(cell_px);
                            let ch = lh + cell_pad_y * 2.0;
                            max_cell_h = max_cell_h.max(ch);
                            let cell_align =
                                match align.get(c_idx).copied().unwrap_or(Alignment::None) {
                                    Alignment::None if is_head => Alignment::Center,
                                    other => other,
                                };
                            laid_cells.push(LaidCell {
                                x: cx,
                                w: cell_outer_w,
                                align: cell_align,
                                lines,
                                text_start,
                                text_end,
                            });
                            cx += cell_outer_w + 1.0;
                        }
                        laid_rows.push(LaidRow {
                            y: ry,
                            h: max_cell_h,
                            cells: laid_cells,
                        });
                        ry += max_cell_h + 1.0;
                    }
                    let total_h = ry;
                    self.items.push(LaidItem {
                        item_index,
                        y,
                        h: total_h,
                        content: LaidContent::Table {
                            rows: laid_rows,
                            total_w,
                        },
                    });
                    y += total_h + 12.0;
                }
                DocItem::Image { alt, url, .. } => {
                    if let Some(img) = images.get(url) {
                        let max_iw = max_w as i32;
                        let max_ih = 520;
                        let scale_w = (max_iw as f32 / img.w.max(1) as f32).min(1.0);
                        let scale_h = (max_ih as f32 / img.h.max(1) as f32).min(1.0);
                        let s = scale_w.min(scale_h);
                        let dw = (img.w as f32 * s).round().max(1.0) as i32;
                        let dh = (img.h as f32 * s).round().max(1.0) as i32;
                        self.items.push(LaidItem {
                            item_index,
                            y,
                            h: dh as f32,
                            content: LaidContent::Image {
                                url: url.clone(),
                                alt: alt.clone(),
                                disp_w: dw,
                                disp_h: dh,
                                loaded: true,
                            },
                        });
                        y += dh as f32 + 12.0;
                    } else {
                        let px = 17.0 * z;
                        let lh = font.line_height(Face::Sans, px).ceil();
                        self.items.push(LaidItem {
                            item_index,
                            y,
                            h: lh,
                            content: LaidContent::Image {
                                url: url.clone(),
                                alt: alt.clone(),
                                disp_w: 0,
                                disp_h: lh as i32,
                                loaded: false,
                            },
                        });
                        y += lh + 10.0;
                    }
                }
            }
        }

        self.total_height = y + 56.0;
    }

    pub fn draw(
        &self,
        c: &mut Canvas,
        pane: Rect,
        scroll_y: f32,
        images: &HashMap<String, DecodedImage>,
        active_hit: Option<&ReaderHit>,
        selection: Option<(ReaderPos, ReaderPos)>,
    ) {
        let prev = c.push_clip(pane);
        c.rect(pane, BG);
        let (left_m, _) = reading_margins(pane.2);
        let col_x = pane.0 + left_m;
        let sel_norm = selection.map(|(a, b)| if a <= b { (a, b) } else { (b, a) });
        let buf = self.text_buf.as_str();

        let first = self
            .items
            .partition_point(|it| it.y + it.h < scroll_y - 4.0);

        for item in &self.items[first..] {
            let sy = pane.1 as f32 + item.y - scroll_y;
            if sy > pane.bottom() as f32 + 4.0 {
                break;
            }
            let hit_for_item = active_hit.filter(|h| h.item_index == item.item_index);
            match &item.content {
                LaidContent::Lines { lines, .. } => {
                    let sel_range = sel_range_for(sel_norm, item.item_index, 0);
                    draw_lines(
                        c,
                        buf,
                        col_x as f32,
                        sy,
                        lines,
                        hit_for_item.map(|h| (h.char_start, h.char_end)),
                        sel_range,
                    );
                }
                LaidContent::Code { lines, pad_x, pad_y, .. } => {
                    let box_r = Rect(
                        col_x,
                        sy.round() as i32,
                        (self.col_width - 2).max(48),
                        item.h.round() as i32,
                    );
                    c.rounded(box_r, 7, SNIPPET_BG);
                    let sel_range = sel_range_for(sel_norm, item.item_index, 0);
                    draw_lines(
                        c,
                        buf,
                        col_x as f32 + *pad_x,
                        sy + *pad_y,
                        lines,
                        hit_for_item.map(|h| (h.char_start, h.char_end)),
                        sel_range,
                    );
                }
                LaidContent::Table { rows, total_w } => {
                    let tbl_r = Rect(
                        col_x,
                        sy.round() as i32,
                        total_w.round() as i32,
                        item.h.round() as i32,
                    );
                    c.rect(tbl_r, TABLE_BORDER);
                    let cols = rows.first().map(|r| r.cells.len()).unwrap_or(1);
                    for (r_idx, row) in rows.iter().enumerate() {
                        let row_bg = if r_idx == 0 {
                            TABLE_HEAD_BG
                        } else if r_idx % 2 == 1 {
                            TABLE_ODD_BG
                        } else {
                            TABLE_EVEN_BG
                        };
                        let ry = sy + row.y;
                        for (c_idx, cell) in row.cells.iter().enumerate() {
                            let cell_r = Rect(
                                (col_x as f32 + cell.x).round() as i32,
                                ry.round() as i32,
                                cell.w.round() as i32,
                                row.h.round() as i32,
                            );
                            c.rect(cell_r, row_bg);
                            let content_h = cell.lines.last().map(|l| l.y + l.h).unwrap_or(0.0);
                            let cy_off = ((row.h - content_h) * 0.5).max(8.0);
                            let flat_cell = r_idx * cols + c_idx;
                            let cell_hit = hit_for_item.and_then(|h| {
                                if h.cell_index == Some(flat_cell) {
                                    Some((h.char_start, h.char_end))
                                } else {
                                    None
                                }
                            });
                            let cell_sel = sel_range_for(sel_norm, item.item_index, flat_cell);
                            let inner_w = cell.w - 24.0;
                            for line in &cell.lines {
                                let line_w: f32 = line.segments.iter().map(|s| s.w).sum();
                                let ax = match cell.align {
                                    Alignment::Center => ((inner_w - line_w) * 0.5).max(0.0),
                                    Alignment::Right => (inner_w - line_w).max(0.0),
                                    _ => 0.0,
                                };
                                draw_single_line(
                                    c,
                                    buf,
                                    col_x as f32 + cell.x + 12.0 + ax,
                                    ry + cy_off,
                                    line,
                                    cell_hit,
                                    cell_sel,
                                );
                            }
                        }
                    }
                }
                LaidContent::Image {
                    url,
                    alt,
                    disp_w,
                    disp_h,
                    loaded,
                } => {
                    if *loaded {
                        if let Some(img) = images.get(url) {
                            c.blit_rgba(
                                col_x,
                                sy.round() as i32,
                                *disp_w,
                                *disp_h,
                                img.w,
                                img.h,
                                &img.rgba,
                            );
                        }
                    } else {
                        let label = format!("▧  {alt}");
                        let px = 17.0 * (self.zoom_percent as f32 / 100.0);
                        let baseline = sy + c.font.ascent_ratio(Face::Sans) * px;
                        c.draw_text_at(col_x as f32, baseline, &label, Face::Sans, px, MUTED_FG);
                    }
                }
            }
        }
        c.pop_clip(prev);
    }

    pub fn link_at(&self, pane: Rect, scroll_y: f32, mx: i32, my: i32) -> Option<String> {
        if !pane.has(mx, my) {
            return None;
        }
        let (left_m, _) = reading_margins(pane.2);
        let col_x = pane.0 + left_m;
        let doc_y = (my - pane.1) as f32 + scroll_y;
        let local_x = (mx - col_x) as f32;

        let idx = self.items.partition_point(|it| it.y + it.h < doc_y);
        let item = self.items.get(idx)?;
        if doc_y < item.y || doc_y > item.y + item.h {
            return None;
        }
        let iy = doc_y - item.y;
        match &item.content {
            LaidContent::Lines { lines, .. } => find_link_in_lines(&self.links, lines, local_x, iy),
            LaidContent::Table { rows, .. } => {
                for row in rows {
                    if iy >= row.y && iy <= row.y + row.h {
                        for cell in &row.cells {
                            if local_x >= cell.x && local_x <= cell.x + cell.w {
                                let content_h = cell.lines.last().map(|l| l.y + l.h).unwrap_or(0.0);
                                let cy_off = ((row.h - content_h) * 0.5).max(8.0);
                                let inner_w = cell.w - 24.0;
                                for line in &cell.lines {
                                    let ly = iy - row.y - cy_off;
                                    if ly >= line.y && ly <= line.y + line.h {
                                        let line_w: f32 = line.segments.iter().map(|s| s.w).sum();
                                        let ax = match cell.align {
                                            Alignment::Center => ((inner_w - line_w) * 0.5).max(0.0),
                                            Alignment::Right => (inner_w - line_w).max(0.0),
                                            _ => 0.0,
                                        };
                                        let lx = local_x - cell.x - 12.0 - ax;
                                        for seg in &line.segments {
                                            if lx >= seg.x && lx <= seg.x + seg.w && seg.link_id != NO_LINK {
                                                return self.links.get(seg.link_id as usize).cloned();
                                            }
                                        }
                                    }
                                }
                            }
                        }
                    }
                }
                None
            }
            _ => None,
        }
    }

    pub fn hit_test_pos(&self, pane: Rect, scroll_y: f32, mx: i32, my: i32) -> Option<ReaderPos> {
        if self.items.is_empty() {
            return None;
        }
        let (left_m, _) = reading_margins(pane.2);
        let col_x = pane.0 + left_m;
        let doc_y = (my - pane.1) as f32 + scroll_y;
        let local_x = (mx - col_x) as f32;

        let idx = self
            .items
            .partition_point(|it| it.y + it.h < doc_y)
            .min(self.items.len() - 1);
        let item = &self.items[idx];
        let iy = (doc_y - item.y).max(0.0);
        match &item.content {
            LaidContent::Lines { lines, .. } => {
                let ch = char_in_lines(lines, local_x, iy);
                Some(ReaderPos {
                    item_index: item.item_index,
                    cell_index: 0,
                    char_offset: ch,
                })
            }
            LaidContent::Code { lines, pad_x, pad_y, .. } => {
                let ch = char_in_lines(lines, local_x - *pad_x, (iy - *pad_y).max(0.0));
                Some(ReaderPos {
                    item_index: item.item_index,
                    cell_index: 0,
                    char_offset: ch,
                })
            }
            LaidContent::Table { rows, .. } => {
                let cols = rows.first().map(|r| r.cells.len()).unwrap_or(1);
                let r_idx = rows
                    .iter()
                    .position(|r| iy <= r.y + r.h)
                    .unwrap_or(rows.len().saturating_sub(1));
                let row = rows.get(r_idx)?;
                let c_idx = row
                    .cells
                    .iter()
                    .position(|cell| local_x <= cell.x + cell.w)
                    .unwrap_or(row.cells.len().saturating_sub(1));
                let cell = row.cells.get(c_idx)?;
                let content_h = cell.lines.last().map(|l| l.y + l.h).unwrap_or(0.0);
                let cy_off = ((row.h - content_h) * 0.5).max(8.0);
                let ch = char_in_lines(
                    &cell.lines,
                    local_x - cell.x - 12.0,
                    (iy - row.y - cy_off).max(0.0),
                );
                Some(ReaderPos {
                    item_index: item.item_index,
                    cell_index: r_idx * cols + c_idx,
                    char_offset: ch,
                })
            }
            LaidContent::Image { .. } => Some(ReaderPos {
                item_index: item.item_index,
                cell_index: 0,
                char_offset: 0,
            }),
        }
    }

    pub fn full_selection(&self) -> Option<(ReaderPos, ReaderPos)> {
        let first = self.items.first()?;
        let last = self.items.last()?;
        let (last_cell, last_char) = match &last.content {
            LaidContent::Lines { text_start, text_end, .. }
            | LaidContent::Code { text_start, text_end, .. } => {
                (0, self.text_buf[*text_start as usize..*text_end as usize].chars().count())
            }
            LaidContent::Table { rows, .. } => {
                let cols = rows.first().map(|r| r.cells.len()).unwrap_or(1);
                let total_cells = rows.len() * cols;
                let last_c = rows
                    .last()
                    .and_then(|r| r.cells.last())
                    .map(|c| {
                        self.text_buf[c.text_start as usize..c.text_end as usize]
                            .chars()
                            .count()
                    })
                    .unwrap_or(0);
                (total_cells.saturating_sub(1), last_c)
            }
            LaidContent::Image { .. } => (0, 0),
        };
        Some((
            ReaderPos {
                item_index: first.item_index,
                cell_index: 0,
                char_offset: 0,
            },
            ReaderPos {
                item_index: last.item_index,
                cell_index: last_cell,
                char_offset: last_char,
            },
        ))
    }

    pub fn extract_selected_text(&self, a: ReaderPos, b: ReaderPos) -> String {
        let (lo, hi) = if a <= b { (a, b) } else { (b, a) };
        if lo == hi {
            return String::new();
        }
        let mut parts: Vec<String> = Vec::new();
        for item in &self.items {
            if item.item_index < lo.item_index || item.item_index > hi.item_index {
                continue;
            }
            match &item.content {
                LaidContent::Lines { text_start, text_end, .. }
                | LaidContent::Code { text_start, text_end, .. } => {
                    if let Some((sa, sb)) = sel_range_for(Some((lo, hi)), item.item_index, 0) {
                        let s = slice_chars(
                            &self.text_buf[*text_start as usize..*text_end as usize],
                            sa,
                            sb,
                        );
                        if !s.is_empty() {
                            parts.push(s);
                        }
                    }
                }
                LaidContent::Table { rows, .. } => {
                    let cols = rows.first().map(|r| r.cells.len()).unwrap_or(1);
                    for (r_idx, row) in rows.iter().enumerate() {
                        let mut row_parts = Vec::new();
                        for (c_idx, cell) in row.cells.iter().enumerate() {
                            let flat = r_idx * cols + c_idx;
                            if let Some((sa, sb)) = sel_range_for(Some((lo, hi)), item.item_index, flat) {
                                let s = slice_chars(
                                    &self.text_buf[cell.text_start as usize..cell.text_end as usize],
                                    sa,
                                    sb,
                                );
                                if !s.is_empty() {
                                    row_parts.push(s);
                                }
                            }
                        }
                        if !row_parts.is_empty() {
                            parts.push(row_parts.join("\t"));
                        }
                    }
                }
                LaidContent::Image { .. } => {}
            }
        }
        parts.join("\n")
    }

    pub fn search(&self, query: &str) -> Vec<ReaderHit> {
        let mut hits = Vec::new();
        if query.is_empty() {
            return hits;
        }
        let q_lower = query.to_lowercase();
        let q_chars = q_lower.chars().count();
        for item in &self.items {
            match &item.content {
                LaidContent::Lines { lines, text_start, text_end } => {
                    let plain = &self.text_buf[*text_start as usize..*text_end as usize];
                    find_case_insensitive(plain, &q_lower, q_chars, |a, b| {
                        let ly = lines
                            .iter()
                            .find(|l| l.segments.iter().any(|s| s.char_end as usize > a))
                            .map(|l| l.y)
                            .unwrap_or(0.0);
                        hits.push(ReaderHit {
                            item_index: item.item_index,
                            cell_index: None,
                            char_start: a,
                            char_end: b,
                            y: item.y + ly,
                        });
                    });
                }
                LaidContent::Code { lines, text_start, text_end, pad_y, .. } => {
                    let plain = &self.text_buf[*text_start as usize..*text_end as usize];
                    find_case_insensitive(plain, &q_lower, q_chars, |a, b| {
                        let ly = lines
                            .iter()
                            .find(|l| l.segments.iter().any(|s| s.char_end as usize > a))
                            .map(|l| l.y)
                            .unwrap_or(0.0);
                        hits.push(ReaderHit {
                            item_index: item.item_index,
                            cell_index: None,
                            char_start: a,
                            char_end: b,
                            y: item.y + pad_y + ly,
                        });
                    });
                }
                LaidContent::Table { rows, .. } => {
                    let cols = rows.first().map(|r| r.cells.len()).unwrap_or(1);
                    for (r_idx, row) in rows.iter().enumerate() {
                        for (c_idx, cell) in row.cells.iter().enumerate() {
                            let plain = &self.text_buf[cell.text_start as usize..cell.text_end as usize];
                            find_case_insensitive(plain, &q_lower, q_chars, |a, b| {
                                hits.push(ReaderHit {
                                    item_index: item.item_index,
                                    cell_index: Some(r_idx * cols + c_idx),
                                    char_start: a,
                                    char_end: b,
                                    y: item.y + row.y,
                                });
                            });
                        }
                    }
                }
                LaidContent::Image { .. } => {}
            }
        }
        hits
    }

    pub fn item_y(&self, item_index: usize) -> f32 {
        self.items
            .get(item_index)
            .map(|it| it.y)
            .unwrap_or(self.total_height)
    }

    pub fn item_at_y(&self, y: f32) -> usize {
        let idx = self.items.partition_point(|it| it.y + it.h < y);
        idx.min(self.items.len().saturating_sub(1))
    }
}

fn find_link_in_lines(links: &[String], lines: &[LaidLine], lx: f32, ly: f32) -> Option<String> {
    for line in lines {
        if ly >= line.y && ly <= line.y + line.h {
            for seg in &line.segments {
                if lx >= seg.x && lx <= seg.x + seg.w && seg.link_id != NO_LINK {
                    return links.get(seg.link_id as usize).cloned();
                }
            }
        }
    }
    None
}

fn sel_range_for(
    sel: Option<(ReaderPos, ReaderPos)>,
    item_index: usize,
    cell_index: usize,
) -> Option<(usize, usize)> {
    let (lo, hi) = sel?;
    let cur = (item_index, cell_index);
    let lo_key = (lo.item_index, lo.cell_index);
    let hi_key = (hi.item_index, hi.cell_index);
    if cur < lo_key || cur > hi_key {
        return None;
    }
    let start = if cur == lo_key { lo.char_offset } else { 0 };
    let end = if cur == hi_key { hi.char_offset } else { usize::MAX };
    if start < end { Some((start, end)) } else { None }
}

fn slice_chars(s: &str, start: usize, end: usize) -> String {
    s.chars()
        .enumerate()
        .filter(|&(i, _)| i >= start && i < end)
        .map(|(_, ch)| ch)
        .collect()
}

fn char_in_lines(lines: &[LaidLine], lx: f32, ly: f32) -> usize {
    if lines.is_empty() {
        return 0;
    }
    let line = lines
        .iter()
        .find(|l| ly <= l.y + l.h)
        .unwrap_or_else(|| lines.last().unwrap());
    if line.segments.is_empty() {
        return 0;
    }
    if lx <= line.segments[0].x {
        return line.segments[0].char_start as usize;
    }
    for seg in &line.segments {
        if lx <= seg.x + seg.w {
            let n = seg.char_end.saturating_sub(seg.char_start) as usize;
            if n == 0 || seg.w <= 0.1 {
                return seg.char_start as usize;
            }
            let frac = ((lx - seg.x) / seg.w).clamp(0.0, 1.0);
            return seg.char_start as usize + (frac * n as f32).round() as usize;
        }
    }
    line.segments.last().unwrap().char_end as usize
}

fn draw_lines(
    c: &mut Canvas,
    buf: &str,
    ox: f32,
    oy: f32,
    lines: &[LaidLine],
    hit: Option<(usize, usize)>,
    sel: Option<(usize, usize)>,
) {
    for line in lines {
        draw_single_line(c, buf, ox, oy, line, hit, sel);
    }
}

fn draw_single_line(
    c: &mut Canvas,
    buf: &str,
    ox: f32,
    oy: f32,
    line: &LaidLine,
    hit: Option<(usize, usize)>,
    sel: Option<(usize, usize)>,
) {
    let base_y = oy + line.baseline;
    for seg in &line.segments {
        let sx = ox + seg.x;
        let text = &buf[seg.byte_start as usize..seg.byte_end as usize];
        if seg.bg != 0 {
            c.rounded(
                Rect(
                    (sx - 2.0).round() as i32,
                    (oy + line.y).round() as i32,
                    (seg.w + 4.0).round() as i32,
                    line.h.round() as i32,
                ),
                3,
                seg.bg,
            );
        }

        let cs = seg.char_start as usize;
        let ce = seg.char_end as usize;
        let active_hl = hit
            .filter(|&(a, b)| a.max(cs) < b.min(ce))
            .map(|(a, b)| (a, b, FOUND_BG, FOUND_FG))
            .or_else(|| {
                sel.filter(|&(a, b)| a.max(cs) < b.min(ce))
                    .map(|(a, b)| (a, b, READER_SEL_BG, READER_SEL_FG))
            });

        if let Some((ha, hb, hl_bg, hl_fg)) = active_hl {
            let oa = ha.max(cs);
            let ob = hb.min(ce);
            let rel_a = oa - cs;
            let rel_b = ob - cs;
            let mut b_a = text.len();
            let mut b_b = text.len();
            for (ci, (bi, _)) in text.char_indices().enumerate() {
                if ci == rel_a {
                    b_a = bi;
                }
                if ci == rel_b {
                    b_b = bi;
                    break;
                }
            }
            let pre = &text[..b_a];
            let mid = &text[b_a..b_b];
            let post = &text[b_b..];

            let mut cx = sx;
            if !pre.is_empty() {
                cx = c.draw_text_at(cx, base_y, pre, seg.face, seg.px, seg.color);
            }
            let mid_w = c.font.measure(mid, seg.face, seg.px, c.k);
            c.rect(
                Rect(
                    cx.round() as i32,
                    (oy + line.y).round() as i32,
                    mid_w.ceil() as i32,
                    line.h.round() as i32,
                ),
                hl_bg,
            );
            cx = c.draw_text_at(cx, base_y, mid, seg.face, seg.px, hl_fg);
            if !post.is_empty() {
                c.draw_text_at(cx, base_y, post, seg.face, seg.px, seg.color);
            }
            draw_decorations(c, sx, base_y, seg);
            continue;
        }

        c.draw_text_at(sx, base_y, text, seg.face, seg.px, seg.color);
        draw_decorations(c, sx, base_y, seg);
    }
}

fn draw_decorations(c: &mut Canvas, sx: f32, base_y: f32, seg: &LaidSegment) {
    if seg.flags & FLAG_UNDERLINE != 0 {
        let uy = (base_y + 2.5).round() as i32;
        c.rect(Rect(sx.round() as i32, uy, seg.w.round() as i32, 1), seg.color);
    }
    if seg.flags & FLAG_STRIKE != 0 {
        let sy = (base_y - seg.px * 0.3).round() as i32;
        c.rect(Rect(sx.round() as i32, sy, seg.w.round() as i32, 1), seg.color);
    }
}

pub fn find_case_insensitive(
    haystack: &str,
    needle_lower: &str,
    needle_chars: usize,
    mut emit: impl FnMut(usize, usize),
) {
    if needle_lower.is_empty() {
        return;
    }
    let hay_lower = haystack.to_lowercase();
    let mut byte_idx = 0usize;
    let mut char_idx = 0usize;
    while let Some(pos) = hay_lower[byte_idx..].find(needle_lower) {
        let abs = byte_idx + pos;
        char_idx += hay_lower[byte_idx..abs].chars().count();
        let end_char = char_idx + needle_chars;
        emit(char_idx, end_char);
        byte_idx = abs + needle_lower.len();
        char_idx = end_char;
    }
}

pub fn decode_local_image(doc_path: Option<&Path>, url: &str) -> Option<DecodedImage> {
    if url.contains(':') || url.starts_with('/') {
        return None;
    }
    let dir = doc_path?.parent()?;
    let decoded_url = md_wayland::percent_decode(url);
    let file = dir.join(decoded_url);
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > 24 * 1024 * 1024 {
        return None;
    }
    let reader = image::ImageReader::open(&file)
        .ok()?
        .with_guessed_format()
        .ok()?;
    let (w, h) = reader.into_dimensions().ok()?;
    if u64::from(w) * u64::from(h) > 32_000_000 {
        return None;
    }
    let img = image::open(&file).ok()?.to_rgba8();
    let (w, h) = img.dimensions();
    Some(DecodedImage {
        w,
        h,
        rgba: img.into_raw(),
    })
}
