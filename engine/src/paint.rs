//! Software rasterizer for MD-Zero. Logical coordinates, premultiplied ARGB8888 output.
use ab_glyph::{Font, FontRef, VariableFont, point};
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Rect(pub i32, pub i32, pub i32, pub i32);

impl Rect {
    pub fn has(self, x: i32, y: i32) -> bool {
        x >= self.0 && x < self.0 + self.2 && y >= self.1 && y < self.1 + self.3
    }
    pub fn inset(self, n: i32) -> Self {
        Self(self.0 + n, self.1 + n, (self.2 - 2 * n).max(0), (self.3 - 2 * n).max(0))
    }
    pub fn intersect(self, other: Self) -> Self {
        let x0 = self.0.max(other.0);
        let y0 = self.1.max(other.1);
        let x1 = (self.0 + self.2).min(other.0 + other.2);
        let y1 = (self.1 + self.3).min(other.1 + other.3);
        Self(x0, y0, (x1 - x0).max(0), (y1 - y0).max(0))
    }
    pub fn right(self) -> i32 {
        self.0 + self.2
    }
    pub fn bottom(self) -> i32 {
        self.1 + self.3
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum Face {
    Sans = 0,
    SansSemi = 1,
    SansBold = 2,
    SansItalic = 3,
    SansBoldItalic = 4,
    Mono = 5,
    MonoBold = 6,
    MonoItalic = 7,
}

#[inline]
pub fn mix(dst: u32, rgb: u32, alpha: u32) -> u32 {
    if alpha == 0 {
        return dst;
    }
    if alpha >= 255 {
        return rgb | 0xff00_0000;
    }
    let inv = 256 - alpha;
    let rb = ((dst & 0x00ff_00ff) * inv + (rgb & 0x00ff_00ff) * alpha) >> 8;
    let g = ((dst & 0x0000_ff00) * inv + (rgb & 0x0000_ff00) * alpha) >> 8;
    let da = dst >> 24;
    let a = ((255 * alpha + da * inv).min(65280) >> 8) << 24;
    a | (rb & 0x00ff_00ff) | (g & 0x0000_ff00)
}

#[inline]
pub fn premul_mix(dst: u32, src_rgb: u32, alpha: u32) -> u32 {
    mix(dst, src_rgb, alpha)
}

pub struct GlyphMask {
    pub ox: i32,
    pub oy: i32,
    pub advance: f32,
    pub pixels: Vec<(i16, i16, u8)>,
}

pub struct FontAtlas {
    faces: [FontRef<'static>; 8],
    cache: HashMap<(char, u8, u16), GlyphMask>,
}

fn load_font(candidates: &[&str]) -> FontRef<'static> {
    let bytes = candidates
        .iter()
        .filter(|p| !p.is_empty())
        .find_map(|p| std::fs::read(p).ok())
        .expect("No se encontró ninguna fuente TrueType compatible");
    FontRef::try_from_slice(bytes.leak()).expect("Fuente no compatible")
}

impl FontAtlas {
    pub fn new() -> Self {
        let custom_sans = std::env::var("ZERO_FONT").unwrap_or_default();
        let custom_mono = std::env::var("ZERO_MONO_FONT").unwrap_or_default();
        let sans = load_font(&[
            custom_sans.as_str(),
            "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
            "/usr/share/fonts/cantarell/Cantarell-VF.otf",
            "/usr/share/fonts/TTF/DejaVuSans.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans.ttf",
            "/usr/share/fonts/noto/NotoSans-Regular.ttf",
        ]);
        let mut sans_semi = sans.clone();
        sans_semi.set_variation(b"wght", 600.0);
        let mut sans_bold = sans.clone();
        sans_bold.set_variation(b"wght", 700.0);

        let sans_italic = [
            "/usr/share/fonts/Adwaita/AdwaitaSans-Italic.ttf",
            "/usr/share/fonts/TTF/DejaVuSans-Oblique.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSans-Oblique.ttf",
        ]
        .iter()
        .find_map(|p| std::fs::read(p).ok())
        .and_then(|b| FontRef::try_from_slice(b.leak()).ok())
        .unwrap_or_else(|| sans.clone());
        let mut sans_bold_italic = sans_italic.clone();
        sans_bold_italic.set_variation(b"wght", 700.0);

        let mono = load_font(&[
            custom_mono.as_str(),
            "/usr/share/fonts/Adwaita/AdwaitaMono-Regular.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono.ttf",
            "/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf",
            "/usr/share/fonts/Adwaita/AdwaitaSans-Regular.ttf",
        ]);
        let mono_bold = [
            "/usr/share/fonts/Adwaita/AdwaitaMono-Bold.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono-Bold.ttf",
        ]
        .iter()
        .find_map(|p| std::fs::read(p).ok())
        .and_then(|b| FontRef::try_from_slice(b.leak()).ok())
        .unwrap_or_else(|| mono.clone());
        let mono_italic = [
            "/usr/share/fonts/Adwaita/AdwaitaMono-Italic.ttf",
            "/usr/share/fonts/TTF/DejaVuSansMono-Oblique.ttf",
        ]
        .iter()
        .find_map(|p| std::fs::read(p).ok())
        .and_then(|b| FontRef::try_from_slice(b.leak()).ok())
        .unwrap_or_else(|| mono.clone());

        Self {
            faces: [
                sans,
                sans_semi,
                sans_bold,
                sans_italic,
                sans_bold_italic,
                mono,
                mono_bold,
                mono_italic,
            ],
            cache: HashMap::with_capacity(1024),
        }
    }

    pub fn glyph(&mut self, ch: char, face: Face, px_phys: u16) -> &GlyphMask {
        let px_phys = px_phys.max(6);
        if self.cache.len() > 8192 {
            self.cache.clear();
        }
        let key = (ch, face as u8, px_phys);
        self.cache.entry(key).or_insert_with(|| {
            let f = &self.faces[face as usize];
            let mut id = f.glyph_id(ch);
            let mut active = f;
            if id.0 == 0 && ch != ' ' && ch != '\t' {
                // Fallback to sans regular if mono or italic lacks glyph
                let fb = &self.faces[Face::Sans as usize];
                let fbid = fb.glyph_id(ch);
                if fbid.0 != 0 {
                    id = fbid;
                    active = fb;
                }
            }
            let factor = px_phys as f32 / active.units_per_em().unwrap_or(1000.0);
            let advance = active.h_advance_unscaled(id) * factor;
            let mut mask = GlyphMask {
                ox: 0,
                oy: 0,
                advance,
                pixels: Vec::new(),
            };
            let scale = active.height_unscaled() * factor;
            if let Some(out) = active.outline_glyph(id.with_scale_and_position(scale, point(0.0, 0.0))) {
                let b = out.px_bounds();
                mask.ox = b.min.x as i32;
                mask.oy = b.min.y as i32;
                out.draw(|x, y, a| {
                    if a > 0.004 {
                        mask.pixels.push((x as i16, y as i16, (a * 255.0).round() as u8));
                    }
                });
            }
            mask
        })
    }

    pub fn advance(&mut self, ch: char, face: Face, px: f32, scale: i32) -> f32 {
        let px_phys = (px * scale as f32).round().max(6.0) as u16;
        self.glyph(ch, face, px_phys).advance / scale as f32
    }

    pub fn measure(&mut self, s: &str, face: Face, px: f32, scale: i32) -> f32 {
        let px_phys = (px * scale as f32).round().max(6.0) as u16;
        let mut total = 0.0f32;
        for ch in s.chars() {
            total += self.glyph(ch, face, px_phys).advance;
        }
        total / scale as f32
    }

    pub fn ascent_ratio(&self, face: Face) -> f32 {
        let f = &self.faces[face as usize];
        let upem = f.units_per_em().unwrap_or(1000.0);
        f.ascent_unscaled() / upem
    }

    pub fn line_height(&self, face: Face, px: f32) -> f32 {
        let f = &self.faces[face as usize];
        let upem = f.units_per_em().unwrap_or(1000.0);
        (f.ascent_unscaled() - f.descent_unscaled()) / upem * px
    }
}

pub struct Canvas<'a> {
    pub p: &'a mut [u32],
    pub w: i32,
    pub h: i32,
    pub k: i32,
    pub clip: Rect, // in physical pixels
    pub font: &'a mut FontAtlas,
}

impl<'a> Canvas<'a> {
    pub fn new(p: &'a mut [u32], w: i32, h: i32, k: i32, font: &'a mut FontAtlas) -> Self {
        Self {
            p,
            w,
            h,
            k,
            clip: Rect(0, 0, w * k, h * k),
            font,
        }
    }

    #[inline]
    pub fn stride(&self) -> i32 {
        self.w * self.k
    }

    pub fn push_clip(&mut self, logical: Rect) -> Rect {
        let prev = self.clip;
        let phys = Rect(
            logical.0 * self.k,
            logical.1 * self.k,
            logical.2 * self.k,
            logical.3 * self.k,
        );
        self.clip = prev.intersect(phys);
        prev
    }

    pub fn pop_clip(&mut self, prev: Rect) {
        self.clip = prev;
    }

    pub fn clear_transparent(&mut self) {
        self.p.fill(0);
    }

    #[inline]
    pub fn dot_phys(&mut self, x: i32, y: i32, ink: u32, alpha: u32) {
        if x >= self.clip.0
            && x < self.clip.right()
            && y >= self.clip.1
            && y < self.clip.bottom()
        {
            let idx = (y * self.stride() + x) as usize;
            self.p[idx] = mix(self.p[idx], ink, alpha);
        }
    }

    pub fn rect(&mut self, r: Rect, ink: u32) {
        let x1 = (r.0 * self.k).max(self.clip.0);
        let x2 = (r.right() * self.k).min(self.clip.right());
        let y1 = (r.1 * self.k).max(self.clip.1);
        let y2 = (r.bottom() * self.k).min(self.clip.bottom());
        if x2 <= x1 || y2 <= y1 {
            return;
        }
        let stride = self.stride();
        let val = ink | 0xff00_0000;
        for j in y1..y2 {
            let row = (j * stride) as usize;
            self.p[row + x1 as usize..row + x2 as usize].fill(val);
        }
    }

    pub fn rect_alpha(&mut self, r: Rect, ink: u32, alpha: u32) {
        if alpha >= 255 {
            self.rect(r, ink);
            return;
        }
        if alpha == 0 {
            return;
        }
        let x1 = (r.0 * self.k).max(self.clip.0);
        let x2 = (r.right() * self.k).min(self.clip.right());
        let y1 = (r.1 * self.k).max(self.clip.1);
        let y2 = (r.bottom() * self.k).min(self.clip.bottom());
        if x2 <= x1 || y2 <= y1 {
            return;
        }
        let stride = self.stride();
        for j in y1..y2 {
            let row = (j * stride) as usize;
            for i in x1..x2 {
                let idx = row + i as usize;
                self.p[idx] = mix(self.p[idx], ink, alpha);
            }
        }
    }

    pub fn rounded(&mut self, r: Rect, rad: i32, col: u32) {
        if r.2 <= 0 || r.3 <= 0 {
            return;
        }
        let x = r.0 * self.k;
        let y = r.1 * self.k;
        let w = r.2 * self.k;
        let h = r.3 * self.k;
        let radius = (rad * self.k).min(w / 2).min(h / 2).max(0);
        if radius == 0 {
            self.rect(r, col);
            return;
        }
        let stride = self.stride();
        let y1 = y.max(self.clip.1);
        let y2 = (y + h).min(self.clip.bottom());
        let val = col | 0xff00_0000;
        for j in y1..y2 {
            let dy = radius - (j - y).min(y + h - 1 - j);
            let edge = if dy > 0 {
                let rf = radius as f32;
                let dyf = dy as f32 - 0.5;
                rf - (rf * rf - dyf * dyf).max(0.0).sqrt()
            } else {
                0.0
            };
            let pad = edge.ceil() as i32;
            let a = (x + pad).max(self.clip.0);
            let b = (x + w - pad).min(self.clip.right());
            if a < b {
                let row = (j * stride) as usize;
                self.p[row + a as usize..row + b as usize].fill(val);
            }
            if pad > 0 {
                let cov = ((pad as f32 - edge) * 255.0).clamp(0.0, 255.0) as u32;
                self.dot_phys(x + pad - 1, j, col, cov);
                self.dot_phys(x + w - pad, j, col, cov);
            }
        }
    }

    pub fn rounded_border(&mut self, r: Rect, rad: i32, fill: u32, border: u32) {
        self.rounded(r, rad, border);
        self.rounded(r.inset(1), (rad - 1).max(0), fill);
    }

    /// Apply rounded corners to the outer window buffer (premultiplied ARGB transparency)
    /// and draw a subtle 1px anti-aliased outer outline matching GTK4 Adwaita dark windows.
    pub fn mask_window_corners(&mut self, rad: i32, border_col: u32) {
        if rad <= 0 {
            return;
        }
        let w = self.w * self.k;
        let h = self.h * self.k;
        let k = self.k as f32;
        let radius = (rad * self.k).min(w / 2).min(h / 2);
        let stride = self.stride();
        let rf = radius as f32;
        let thick = k.max(1.0); // 1 logical pixel

        // Straight edges (top, bottom, left, right) between corner arcs
        let t_px = self.k.max(1);
        for j in 0..t_px {
            let top_row = (j * stride) as usize;
            let bot_row = ((h - 1 - j) * stride) as usize;
            for i in radius..(w - radius) {
                self.p[top_row + i as usize] = mix(self.p[top_row + i as usize], border_col, 255);
                self.p[bot_row + i as usize] = mix(self.p[bot_row + i as usize], border_col, 255);
            }
        }
        for j in radius..(h - radius) {
            let row = (j * stride) as usize;
            for i in 0..t_px {
                self.p[row + i as usize] = mix(self.p[row + i as usize], border_col, 255);
                self.p[row + (w - 1 - i) as usize] =
                    mix(self.p[row + (w - 1 - i) as usize], border_col, 255);
            }
        }

        // Four rounded corners: SDF-based anti-aliased outer clip + 1px border ring
        let r_outer = rf;
        let r_inner = (rf - thick).max(0.0);
        for j in 0..radius {
            let dy = (rf - (j as f32 + 0.5)).max(0.0);
            for i in 0..radius {
                let dx = (rf - (i as f32 + 0.5)).max(0.0);
                let dist = (dx * dx + dy * dy).sqrt();
                let outer_cov = (r_outer - dist + 0.5).clamp(0.0, 1.0);
                let border_cov = if dist >= r_inner - 0.5 {
                    (dist - r_inner + 0.5).clamp(0.0, 1.0)
                } else {
                    0.0
                };
                for &(px, py) in &[
                    (i, j),
                    (w - 1 - i, j),
                    (i, h - 1 - j),
                    (w - 1 - i, h - 1 - j),
                ] {
                    let idx = (py * stride + px) as usize;
                    if outer_cov <= 0.0 {
                        self.p[idx] = 0;
                    } else {
                        let mut c = self.p[idx];
                        if border_cov > 0.0 {
                            c = mix(c, border_col, (border_cov * 255.0).round() as u32);
                        }
                        if outer_cov < 1.0 {
                            let cov = (outer_cov * 255.0).round() as u32;
                            let r_c = (((c >> 16) & 0xff) * cov) >> 8;
                            let g_c = (((c >> 8) & 0xff) * cov) >> 8;
                            let b_c = ((c & 0xff) * cov) >> 8;
                            c = (cov << 24) | (r_c << 16) | (g_c << 8) | b_c;
                        }
                        self.p[idx] = c;
                    }
                }
            }
        }
    }

    pub fn line_f(&mut self, x0: f32, y0: f32, x1: f32, y1: f32, thick: f32, col: u32) {
        let k = self.k as f32;
        let (x, y, u, v) = (x0 * k, y0 * k, x1 * k, y1 * k);
        let (dx, dy) = (u - x, v - y);
        let r = thick * k * 0.5 + 0.5;
        let pad = r.ceil() as i32;
        let norm = (dx * dx + dy * dy).max(1e-6);
        let min_y = (y.min(v).floor() as i32 - pad).max(self.clip.1);
        let max_y = (y.max(v).ceil() as i32 + pad).min(self.clip.bottom() - 1);
        let min_x = (x.min(u).floor() as i32 - pad).max(self.clip.0);
        let max_x = (x.max(u).ceil() as i32 + pad).min(self.clip.right() - 1);
        for j in min_y..=max_y {
            for i in min_x..=max_x {
                let a = i as f32 + 0.5 - x;
                let b = j as f32 + 0.5 - y;
                let t = ((a * dx + b * dy) / norm).clamp(0.0, 1.0);
                let dist = ((a - t * dx).powi(2) + (b - t * dy).powi(2)).sqrt();
                let q = r - dist;
                if q > 0.0 {
                    self.dot_phys(i, j, col, (q.min(1.0) * 255.0) as u32);
                }
            }
        }
    }

    pub fn stroke_circle(&mut self, cx: f32, cy: f32, radius: f32, thick: f32, col: u32) {
        let k = self.k as f32;
        let (cx, cy, rad) = (cx * k, cy * k, radius * k);
        let half = thick * k * 0.5 + 0.5;
        let outer = (rad + half).ceil() as i32;
        let min_y = (cy.floor() as i32 - outer).max(self.clip.1);
        let max_y = (cy.ceil() as i32 + outer).min(self.clip.bottom() - 1);
        let min_x = (cx.floor() as i32 - outer).max(self.clip.0);
        let max_x = (cx.ceil() as i32 + outer).min(self.clip.right() - 1);
        for j in min_y..=max_y {
            for i in min_x..=max_x {
                let d = ((i as f32 + 0.5 - cx).powi(2) + (j as f32 + 0.5 - cy).powi(2)).sqrt();
                let q = half - (d - rad).abs();
                if q > 0.0 {
                    self.dot_phys(i, j, col, (q.min(1.0) * 255.0) as u32);
                }
            }
        }
    }

    pub fn polyline(&mut self, pts: &[(f32, f32)], thick: f32, col: u32) {
        for w in pts.windows(2) {
            self.line_f(w[0].0, w[0].1, w[1].0, w[1].1, thick, col);
        }
    }

    pub fn stroke_rect_f(&mut self, x: f32, y: f32, w: f32, h: f32, thick: f32, col: u32) {
        let pts = [(x, y), (x + w, y), (x + w, y + h), (x, y + h), (x, y)];
        self.polyline(&pts, thick, col);
    }

    /// Draw text starting at logical (x, baseline_y), returning the ending logical x.
    pub fn draw_text_at(
        &mut self,
        x: f32,
        baseline_y: f32,
        s: &str,
        face: Face,
        px: f32,
        color: u32,
    ) -> f32 {
        let k = self.k;
        let px_phys = (px * k as f32).round().max(6.0) as u16;
        let stride = self.stride();
        let clip = self.clip;
        let base_phys = (baseline_y * k as f32).round() as i32;
        let mut pen_f = x * k as f32;
        for ch in s.chars() {
            let pen = pen_f.round() as i32;
            let mask = self.font.glyph(ch, face, px_phys);
            let adv = mask.advance;
            if pen + (adv as i32) + 8 >= clip.0 && pen - 8 < clip.right() {
                for &(dx, dy, alpha) in &mask.pixels {
                    let gx = pen + mask.ox + dx as i32;
                    let gy = base_phys + mask.oy + dy as i32;
                    if gx >= clip.0 && gx < clip.right() && gy >= clip.1 && gy < clip.bottom() {
                        let idx = (gy * stride + gx) as usize;
                        self.p[idx] = mix(self.p[idx], color, alpha as u32);
                    }
                }
            }
            pen_f += adv;
        }
        pen_f / k as f32
    }

    /// Draw single-line text aligned inside `r`, truncating with ellipsis in the middle or end.
    pub fn text_box(
        &mut self,
        r: Rect,
        s: &str,
        face: Face,
        px: f32,
        color: u32,
        align: i32,
        ellipsize_middle: bool,
    ) {
        if s.is_empty() || r.2 < 4 {
            return;
        }
        let width = self.font.measure(s, face, px, self.k);
        let draw_str: std::borrow::Cow<'_, str> = if width > r.2 as f32 {
            let ell_w = self.font.measure("…", face, px, self.k);
            let avail = (r.2 as f32 - ell_w).max(0.0);
            if ellipsize_middle {
                let chars: Vec<char> = s.chars().collect();
                let mut left_n = 0;
                let mut right_n = 0;
                let mut used = 0.0f32;
                while left_n + right_n < chars.len() {
                    let lw = self.font.advance(chars[left_n], face, px, self.k);
                    if used + lw <= avail {
                        used += lw;
                        left_n += 1;
                    } else {
                        break;
                    }
                    if left_n + right_n < chars.len() {
                        let rc = chars[chars.len() - 1 - right_n];
                        let rw = self.font.advance(rc, face, px, self.k);
                        if used + rw <= avail {
                            used += rw;
                            right_n += 1;
                        } else {
                            break;
                        }
                    }
                }
                let mut out = String::new();
                for &c in &chars[..left_n] {
                    out.push(c);
                }
                out.push('…');
                for &c in &chars[chars.len() - right_n..] {
                    out.push(c);
                }
                std::borrow::Cow::Owned(out)
            } else {
                let mut out = String::new();
                let mut used = 0.0f32;
                for c in s.chars() {
                    let cw = self.font.advance(c, face, px, self.k);
                    if used + cw > avail {
                        break;
                    }
                    used += cw;
                    out.push(c);
                }
                out.push('…');
                std::borrow::Cow::Owned(out)
            }
        } else {
            std::borrow::Cow::Borrowed(s)
        };
        let actual_w = self.font.measure(&draw_str, face, px, self.k);
        let x = match align {
            0 => r.0 as f32 + ((r.2 as f32 - actual_w) * 0.5).max(0.0),
            1 => r.0 as f32 + (r.2 as f32 - actual_w).max(0.0),
            _ => r.0 as f32,
        };
        let baseline = r.1 as f32 + r.3 as f32 * 0.5 + px * 0.36;
        let prev = self.push_clip(r);
        self.draw_text_at(x, baseline, &draw_str, face, px, color);
        self.pop_clip(prev);
    }

    /// Blit a premultiplied or straight RGBA image at logical `(x, y)` with logical size `(dw, dh)`.
    pub fn blit_rgba(&mut self, x: i32, y: i32, dw: i32, dh: i32, sw: u32, sh: u32, rgba: &[u8]) {
        if dw <= 0 || dh <= 0 || sw == 0 || sh == 0 {
            return;
        }
        let px0 = x * self.k;
        let py0 = y * self.k;
        let pw = dw * self.k;
        let ph = dh * self.k;
        let y1 = py0.max(self.clip.1);
        let y2 = (py0 + ph).min(self.clip.bottom());
        let x1 = px0.max(self.clip.0);
        let x2 = (px0 + pw).min(self.clip.right());
        if x2 <= x1 || y2 <= y1 {
            return;
        }
        let stride = self.stride();
        for j in y1..y2 {
            let sy = (((j - py0) as u64 * sh as u64) / ph as u64).min(sh as u64 - 1) as usize;
            let row = (j * stride) as usize;
            for i in x1..x2 {
                let sx = (((i - px0) as u64 * sw as u64) / pw as u64).min(sw as u64 - 1) as usize;
                let off = (sy * sw as usize + sx) * 4;
                if off + 3 < rgba.len() {
                    let r = rgba[off] as u32;
                    let g = rgba[off + 1] as u32;
                    let b = rgba[off + 2] as u32;
                    let a = rgba[off + 3] as u32;
                    let rgb = (r << 16) | (g << 8) | b;
                    let idx = row + i as usize;
                    self.p[idx] = mix(self.p[idx], rgb, a);
                }
            }
        }
    }
}
