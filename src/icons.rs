use gtk4::{self as gtk, prelude::*};

// Draw at widget scale without loading the system icon catalog on startup.
pub fn icon(kind: &'static str, size: i32) -> gtk::DrawingArea {
    let area = gtk::DrawingArea::builder()
        .content_width(size)
        .content_height(size)
        .build();
    area.set_draw_func(move |area, c, w, h| {
        let s = size as f64 / 24.;
        c.translate((w - size) as f64 / 2., (h - size) as f64 / 2.);
        c.scale(s, s);
        let color = area.style_context().color();
        c.set_source_rgba(
            color.red() as f64,
            color.green() as f64,
            color.blue() as f64,
            color.alpha() as f64,
        );
        c.set_line_width(1.85);
        c.set_line_join(gtk::cairo::LineJoin::Round);
        c.set_line_cap(gtk::cairo::LineCap::Round);
        let path = |points: &[(i32, i32)]| {
            c.new_sub_path();
            for &(x, y) in points {
                c.line_to(x as f64, y as f64);
            }
            let _ = c.stroke();
        };
        match kind {
            "find" => {
                c.arc(10., 10., 6.8, 0., std::f64::consts::TAU);
                let _ = c.stroke();
                path(&[(15, 15), (21, 21)])
            }
            "prev" => path(&[(6, 15), (12, 9), (18, 15)]),
            "next" => path(&[(6, 9), (12, 15), (18, 9)]),
            "open" => {
                path(&[(2, 19), (2, 5), (9, 5), (11, 8), (20, 8), (20, 11)]);
                path(&[(2, 19), (5, 11), (22, 11), (19, 19), (2, 19)])
            }
            "read" => path(&[
                (12, 20),
                (9, 18),
                (2, 18),
                (2, 4),
                (9, 4),
                (12, 6),
                (15, 4),
                (22, 4),
                (22, 18),
                (15, 18),
                (12, 20),
                (12, 6),
            ]),
            "edit" => {
                path(&[(3, 21), (4, 16), (17, 3), (21, 7), (8, 20), (3, 21)]);
                path(&[(14, 6), (18, 10)])
            }
            "split" => {
                c.rectangle(2.5, 4., 19., 16.);
                let _ = c.stroke();
                path(&[(12, 4), (12, 20)])
            }
            "save" => {
                path(&[(4, 3), (16, 3), (21, 8), (21, 21), (4, 21), (4, 3)]);
                path(&[(8, 3), (8, 9), (15, 9), (15, 3)]);
                path(&[(8, 21), (8, 14), (17, 14), (17, 21)])
            }
            "max" => {
                c.rectangle(6., 6., 12., 12.);
                let _ = c.stroke();
            }
            "min" => path(&[(5, 12), (19, 12)]),
            "close" => {
                path(&[(6, 6), (18, 18)]);
                path(&[(18, 6), (6, 18)])
            }
            "mark" => {
                c.rectangle(1., 5., 22., 14.);
                c.close_path();
                let _ = c.stroke();
                path(&[(5, 15), (5, 9), (8, 13), (11, 9), (11, 15)]);
                path(&[(16, 9), (16, 15)]);
                path(&[(14, 13), (16, 15), (18, 13)]);
            }
            _ => {}
        }
    });
    area
}
pub fn button(kind: &'static str, tip: &str) -> gtk::Button {
    let b = gtk::Button::builder()
        .tooltip_text(tip)
        .focus_on_click(false)
        .child(&icon(kind, 19))
        .build();
    b.update_property(&[gtk::accessible::Property::Label(tip)]);
    b
}
