//! Vector icons ported 1:1 from MD/src/icons.rs onto the custom Canvas rasterizer.
use md_wayland::paint::{Canvas, Rect};

pub fn draw_icon(c: &mut Canvas, kind: &str, r: Rect, size: i32, color: u32) {
    let s = size as f32 / 24.0;
    let ox = r.0 as f32 + (r.2 - size) as f32 * 0.5;
    let oy = r.1 as f32 + (r.3 - size) as f32 * 0.5;
    let thick = 1.85 * s;
    let tx = |x: f32| ox + x * s;
    let ty = |y: f32| oy + y * s;
    let path = |c: &mut Canvas, pts: &[(f32, f32)]| {
        let mapped: Vec<(f32, f32)> = pts.iter().map(|&(x, y)| (tx(x), ty(y))).collect();
        c.polyline(&mapped, thick, color);
    };
    match kind {
        "find" => {
            c.stroke_circle(tx(10.0), ty(10.0), 6.8 * s, thick, color);
            path(c, &[(15.0, 15.0), (21.0, 21.0)]);
        }
        "prev" => path(c, &[(6.0, 15.0), (12.0, 9.0), (18.0, 15.0)]),
        "next" => path(c, &[(6.0, 9.0), (12.0, 15.0), (18.0, 9.0)]),
        "open" => {
            path(
                c,
                &[
                    (2.0, 19.0),
                    (2.0, 5.0),
                    (9.0, 5.0),
                    (11.0, 8.0),
                    (20.0, 8.0),
                    (20.0, 11.0),
                ],
            );
            path(
                c,
                &[
                    (2.0, 19.0),
                    (5.0, 11.0),
                    (22.0, 11.0),
                    (19.0, 19.0),
                    (2.0, 19.0),
                ],
            );
        }
        "read" => path(
            c,
            &[
                (12.0, 20.0),
                (9.0, 18.0),
                (2.0, 18.0),
                (2.0, 4.0),
                (9.0, 4.0),
                (12.0, 6.0),
                (15.0, 4.0),
                (22.0, 4.0),
                (22.0, 18.0),
                (15.0, 18.0),
                (12.0, 20.0),
                (12.0, 6.0),
            ],
        ),
        "edit" => {
            path(
                c,
                &[
                    (3.0, 21.0),
                    (4.0, 16.0),
                    (17.0, 3.0),
                    (21.0, 7.0),
                    (8.0, 20.0),
                    (3.0, 21.0),
                ],
            );
            path(c, &[(14.0, 6.0), (18.0, 10.0)]);
        }
        "split" => {
            c.stroke_rect_f(tx(2.5), ty(4.0), 19.0 * s, 16.0 * s, thick, color);
            path(c, &[(12.0, 4.0), (12.0, 20.0)]);
        }
        "save" => {
            path(
                c,
                &[
                    (4.0, 3.0),
                    (16.0, 3.0),
                    (21.0, 8.0),
                    (21.0, 21.0),
                    (4.0, 21.0),
                    (4.0, 3.0),
                ],
            );
            path(c, &[(8.0, 3.0), (8.0, 9.0), (15.0, 9.0), (15.0, 3.0)]);
            path(c, &[(8.0, 21.0), (8.0, 14.0), (17.0, 14.0), (17.0, 21.0)]);
        }
        "max" => {
            c.stroke_rect_f(tx(6.0), ty(6.0), 12.0 * s, 12.0 * s, thick, color);
        }
        "min" => path(c, &[(5.0, 12.0), (19.0, 12.0)]),
        "close" => {
            path(c, &[(6.0, 6.0), (18.0, 18.0)]);
            path(c, &[(18.0, 6.0), (6.0, 18.0)]);
        }
        "mark" => {
            c.stroke_rect_f(tx(1.0), ty(5.0), 22.0 * s, 14.0 * s, thick, color);
            path(
                c,
                &[
                    (5.0, 15.0),
                    (5.0, 9.0),
                    (8.0, 13.0),
                    (11.0, 9.0),
                    (11.0, 15.0),
                ],
            );
            path(c, &[(16.0, 9.0), (16.0, 15.0)]);
            path(c, &[(14.0, 13.0), (16.0, 15.0), (18.0, 13.0)]);
        }
        _ => {}
    }
}
