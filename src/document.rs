//! Document loading, saving, BOM/CRLF preservation, and external-edit conflict detection.
//! Zero GLib/GIO dependencies.
use std::{
    fs,
    path::{Path, PathBuf},
    time::SystemTime,
};

#[derive(Clone, Copy, PartialEq, Eq)]
struct FileStamp {
    modified: Option<SystemTime>,
    len: u64,
}

fn stamp_of(path: &Path) -> Option<FileStamp> {
    let meta = fs::metadata(path).ok()?;
    Some(FileStamp {
        modified: meta.modified().ok(),
        len: meta.len(),
    })
}

#[derive(Default)]
pub struct Document {
    pub path: Option<PathBuf>,
    stamp: Option<FileStamp>,
    pub crlf: bool,
    pub bom: bool,
}

impl Document {
    pub fn plain(&self) -> bool {
        self.path
            .as_deref()
            .and_then(Path::extension)
            .is_some_and(|ext| ext.eq_ignore_ascii_case("txt"))
    }

    pub fn load(path: &Path) -> Result<(Self, String), String> {
        if !path.is_file() {
            return Err("Selecciona un archivo local.".into());
        }
        let stamp = stamp_of(path);
        let bytes = fs::read(path).map_err(|e| e.to_string())?;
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
                stamp,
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

    pub fn write(&mut self, path: &Path, text: &str) -> Result<(), String> {
        // Conflict detection when overwriting the same path
        if self.path.as_deref() == Some(path) {
            if let (Some(expected), Some(actual)) = (self.stamp, stamp_of(path)) {
                if expected != actual {
                    return Err(
                        "El archivo cambió en otra aplicación. Usa Ctrl+Mayús+S para guardar una copia."
                            .into(),
                    );
                }
            }
        }
        let mut out = if self.crlf {
            text.replace('\n', "\r\n")
        } else {
            text.to_owned()
        };
        if self.bom {
            out.insert(0, '\u{feff}');
        }
        // Atomic-ish write via temp file in same directory when possible
        let tmp = path.with_extension("mdzero.tmp");
        if fs::write(&tmp, out.as_bytes()).is_ok() {
            if fs::rename(&tmp, path).is_err() {
                let _ = fs::remove_file(&tmp);
                fs::write(path, out.as_bytes()).map_err(|e| e.to_string())?;
            }
        } else {
            fs::write(path, out.as_bytes()).map_err(|e| e.to_string())?;
        }
        self.stamp = stamp_of(path);
        self.path = Some(path.into());
        Ok(())
    }
}
