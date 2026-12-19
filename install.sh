#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo build --release --locked
data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin/md"
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/md" "$bin"
install -Dm644 md.png "$data/icons/hicolor/512x512/apps/md.png"
rm -f "$data/icons/hicolor/scalable/apps/md.svg"
touch "$data/icons/hicolor"
mkdir -p "$data/applications"
cat >"$data/applications/md.desktop" <<DESKTOP
[Desktop Entry]
Type=Application
Name=MD
GenericName=Lector de Markdown
Comment=Leer y editar documentos Markdown
Exec="$bin" %f
Icon=md
Terminal=false
Categories=Utility;TextEditor;
Keywords=markdown;lector;texto;
MimeType=text/markdown;text/x-markdown;
StartupWMClass=md
DESKTOP
if command -v update-desktop-database >/dev/null; then
    update-desktop-database "$data/applications"
fi
