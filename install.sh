#!/bin/sh
set -eu
cd "$(dirname "$0")"
cargo build --release --locked
data="${XDG_DATA_HOME:-$HOME/.local/share}"
bin="$HOME/.local/bin/md"
install -Dm755 "${CARGO_TARGET_DIR:-target}/release/md" "$bin"
# Ajustar el área visible al icono completo sin alterar el PNG original.
theme="$data/icons/hicolor"
mkdir -p "$theme/scalable/apps"
icon=$(mktemp "$theme/scalable/apps/.md-XXXXXX")
trap 'rm -f "$icon"' EXIT
cat > "$icon" <<SVG
<svg xmlns="http://www.w3.org/2000/svg" xmlns:xlink="http://www.w3.org/1999/xlink" width="512" height="512" viewBox="0 0 750 750">
  <image x="-99" y="-65" width="960" height="1023" xlink:href="data:image/png;base64,$(base64 -w0 md.png)"/>
</svg>
SVG
chmod 644 "$icon"
mv -f "$icon" "$theme/scalable/apps/md.svg"
if cmp -s md.png "$theme/512x512/apps/md.png"; then
    rm -f "$theme/512x512/apps/md.png"
fi
touch "$theme"
if command -v gtk-update-icon-cache >/dev/null; then gtk-update-icon-cache -qtf "$theme"; fi
mkdir -p "$data/applications"
launcher=$(mktemp "$data/applications/.md-XXXXXX")
trap 'rm -f "$launcher"' EXIT
cat >"$launcher" <<DESKTOP
[Desktop Entry]
Type=Application
Name=MD
GenericName=Lector de Markdown y texto plano
Comment=Leer y editar documentos Markdown y de texto plano
Exec="$bin" %f
Icon=md
Terminal=false
Categories=Utility;TextEditor;
Keywords=markdown;lector;texto;txt;
MimeType=text/markdown;text/x-markdown;text/plain;
StartupWMClass=md
DESKTOP
chmod 644 "$launcher"
mv -f "$launcher" "$data/applications/md.desktop"
if command -v update-desktop-database >/dev/null; then
    update-desktop-database "$data/applications"
fi
