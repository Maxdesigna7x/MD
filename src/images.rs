// Decode local illustrations away from GTK's event loop. A new preview
// invalidates older jobs, so a late image never lands in another document.
use gtk4::{TextBuffer, gdk, gdk_pixbuf::Pixbuf, gio, glib, prelude::*};
use std::{
    cell::Cell,
    path::{Path, PathBuf},
    rc::Rc,
};

#[derive(Default)]
pub struct Images(Rc<Cell<u64>>);

impl Images {
    pub fn show(
        &self,
        buf: &TextBuffer,
        doc: Option<&Path>,
        entries: Vec<(i32, String)>,
        width: i32,
    ) {
        let generation = self.0.get() + 1;
        self.0.set(generation);
        let Some(dir) = doc.and_then(Path::parent).map(Path::to_owned) else {
            return;
        };
        if entries.is_empty() {
            return;
        }
        let current = self.0.clone();
        let buf = buf.clone();
        glib::spawn_future_local(async move {
            for (offset, url) in entries {
                if current.get() != generation {
                    return;
                }
                if url.contains(':') || url.starts_with('/') {
                    continue;
                }
                let Some(path) = glib::uri_unescape_string(&url, None::<&str>) else {
                    continue;
                };
                let file = dir.join(path.as_str());
                let task = gio::spawn_blocking(move || decode(file, width));
                let Ok(Some(texture)) = task.await else {
                    continue;
                };
                if current.get() != generation {
                    return;
                }
                let mut start = buf.iter_at_offset(offset);
                let mut end = buf.iter_at_offset(offset + 1);
                buf.delete(&mut start, &mut end);
                buf.insert_paintable(&mut start, &texture);
            }
        });
    }
}

fn decode(file: PathBuf, width: i32) -> Option<gdk::Texture> {
    let meta = file.metadata().ok()?;
    if !meta.is_file() || meta.len() > 24 * 1024 * 1024 {
        return None;
    }
    let (format, w, h) = Pixbuf::file_info(&file)?;
    if !matches!(format.name()?.as_str(), "png" | "jpeg" | "webp" | "gif")
        || i64::from(w) * i64::from(h) > 32_000_000
    {
        return None;
    }
    let pix = Pixbuf::from_file_at_scale(file, width.min(w), h.min(520), true).ok()?;
    Some(gdk::Texture::for_pixbuf(&pix))
}
