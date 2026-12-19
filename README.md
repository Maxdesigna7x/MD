# MD

Lector y editor de Markdown para Linux, hecho con Rust, GTK4 y pulldown-cmark. Cada archivo se abre en lectura, incluso si el anterior estaba en edición. La ventana usa un tema oscuro con esquinas de 12 px.

![Lectura en MD](lectura.png)

## Uso

Abre un archivo con **Abrir con → MD**, arrástralo a la ventana o ejecuta `md ruta/archivo.md`. Sin argumentos puedes abrir un archivo o pulsar el lápiz para comenzar un documento nuevo.

| Atajo | Acción |
| --- | --- |
| Ctrl+1 | Leer |
| Ctrl+2 | Escribir |
| Ctrl+3 | Editar con vista previa en vivo |
| Ctrl+O | Abrir |
| Ctrl+S | Guardar |
| Ctrl+Mayús+S | Guardar como |
| Esc o Ctrl+W | Cerrar |

![Edición y vista previa](dividida.png)

Un punto junto al nombre indica cambios sin guardar. MD pregunta antes de cerrar o reemplazar el documento y comprueba la versión del archivo al guardar mediante GIO.

Admite texto UTF-8, títulos, listas, tareas, citas, énfasis, enlaces web y a otros documentos Markdown, código y tablas sencillas con columnas tabuladas. El HTML se muestra como texto. Las ilustraciones locales con rutas relativas se cargan en segundo plano si hay un decodificador disponible para PNG, JPEG, GIF o WebP. Los límites por imagen son 24 MiB y 32 megapíxeles. Las imágenes remotas se representan con su texto alternativo. MD no descarga recursos ni deja un proceso residente.

## Instalar

Requiere Rust estable reciente, Cargo, pkg-config y las bibliotecas de desarrollo GTK4. En Arch Linux instala Rust y los paquetes `gtk4`, `pkgconf` y `base-devel`.

```sh
./install.sh
~/.local/bin/md Ejemplo.md
```

El instalador registra MD en el menú del usuario y en «Abrir con». Respeta la aplicación predeterminada para Markdown.

## Pruebas y rendimiento

```sh
cargo test --locked --release
# Con sesión gráfica, incluir la prueba de la ventana
cargo test --locked --release -- --include-ignored
~/.local/bin/md --bench Ejemplo.md
```

El modo de medición imprime los milisegundos desde el inicio de la función principal hasta el primer cuadro de GTK y sale. Excluye la carga previa del ejecutable, la presentación posterior del compositor y las imágenes que terminen de cargar después del primer cuadro. MD usa Cairo por defecto y respeta la variable GSK_RENDERER.

## Desinstalar

```sh
data="${XDG_DATA_HOME:-$HOME/.local/share}"
rm -f "$HOME/.local/bin/md" "$data/applications/md.desktop" "$data/icons/hicolor/scalable/apps/md.svg"
update-desktop-database "$data/applications"
```
