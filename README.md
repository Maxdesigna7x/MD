# MD

Lector y editor de Markdown y texto plano para Linux, hecho en Rust puro con motor gráfico propio sobre Wayland (`md-wayland`) y `pulldown-cmark`, sin dependencias de GTK4, GtkSourceView, Cairo, Pango ni GLib. Los archivos Markdown se abren en lectura y los de texto plano se abren directamente en escritura. La ventana usa un tema oscuro con esquinas redondeadas de 12 px y contorno exterior sutil.

La columna de lectura se centra y se limita a 840 px. Los márgenes se reducen con la ventana, también en vista dividida. Prueba [este documento](Prueba.md) para ver tablas y código.

![Lectura en MD](lectura.png)

## Uso

Abre un archivo con **Abrir con → MD**, arrástralo a la ventana o ejecuta `md ruta/archivo.md`. También puedes ejecutar `md notas.txt`. Sin argumentos puedes abrir un archivo o pulsar el lápiz para comenzar un documento nuevo.

MD reconoce la extensión `.txt` sin distinguir mayúsculas. En estos archivos solo está disponible la escritura. El selector de vistas se oculta y Ctrl+1 y Ctrl+3 no cambian el modo. Los archivos deben estar en UTF-8. Con **Guardar como** puedes cambiar entre `.txt` y `.md` cambiando la extensión. El texto fuente se conserva y las vistas disponibles se adaptan al nuevo formato.

| Atajo | Acción |
| --- | --- |
| Ctrl+1 | Leer (solo Markdown) |
| Ctrl+2 | Escribir |
| Doble clic sobre una palabra | Seleccionar la palabra completa en escritura o en el panel de edición de la vista dividida |
| Ctrl+3 | Editar con vista previa en vivo (solo Markdown) |
| Ctrl+O | Abrir |
| Ctrl + signo más o menos | Ampliar o reducir el texto |
| Ctrl+0 | Volver al 100 % |
| Ctrl+F | Buscar en el documento, incluidas tablas y código |
| Enter o F3 | Siguiente coincidencia |
| Mayús+Enter o Mayús+F3 | Coincidencia anterior |
| Ctrl+S | Guardar |
| Ctrl+Mayús+S | Guardar como |
| Esc | Cerrar la búsqueda o, si está oculta, cerrar la ventana |
| Ctrl+W | Cerrar la ventana |

La barra superior permite ajustar el texto del 60 % al 200 % en pasos del 10 %. Pulsa el porcentaje para volver al 100 %. Cada ventana comienza al 100 %.

En lectura y vista previa, MD convierte direcciones con `https://`, `http://` o `www.` en enlaces, incluso dentro de tablas. Las direcciones en fragmentos de código se conservan como texto.

![Enlaces y zoom de texto](zoom.png)

En la vista dividida, la búsqueda recorre la vista previa. Para buscar la sintaxis Markdown, cambia a escritura.

![Búsqueda en una tabla](busqueda.png)

En vista dividida, desplazar cualquiera de los dos paneles mueve el otro hasta el bloque correspondiente. Al escribir, la vista previa sigue al cursor. Dentro de bloques largos la posición se estima según la altura del contenido en cada panel.

![Edición y vista previa](dividida.png)

Un punto junto al nombre indica cambios sin guardar. MD pregunta antes de cerrar o reemplazar el documento y comprueba modificaciones externas del archivo al guardar. Los diálogos de Abrir y Guardar como utilizan el explorador de archivos nativo del sistema mediante XDG Desktop Portal (`org.freedesktop.portal.FileChooser`).

Admite texto UTF-8, títulos, listas, tareas, citas, énfasis, enlaces web y a otros documentos Markdown, código y tablas con celdas, alineación y filas alternadas, además de menú contextual con clic derecho y selección de texto en lectura y edición. Los bloques de código de hasta 128 KiB con lenguaje reconocido se resaltan mediante un resaltador ligero integrado en Rust con paleta Adwaita oscura. Los enlaces Markdown se abren en otra ventana de MD. Los enlaces HTTP y HTTPS se abren con el navegador predeterminado. El HTML se muestra como texto. Las ilustraciones locales con rutas relativas se cargan en segundo plano para PNG, JPEG, GIF o WebP (límites por imagen: 24 MiB y 32 megapíxeles). Las imágenes remotas se representan con su texto alternativo. MD no descarga recursos ni deja un proceso residente.

## Documentos largos

Al arrastrar el borde de una ventana o el divisor de un documento pesado, MD conserva el ancho anterior del texto y lo recalcula tras 95 ms sin cambios de ancho. El contenido puede recortarse momentáneamente durante el arrastre. En vista dividida, la actualización de documentos pesados espera 220 ms desde la última edición.

En documentos con más de ocho tablas o bloques de código, MD prepara los bloques cercanos a la vista y estima la altura de los demás. La búsqueda recorre también el contenido pendiente. La altura de desplazamiento puede ajustarse al visitar un bloque por primera vez. El análisis de Markdown sigue abarcando el documento completo.

## Instalar

Solo requiere Rust estable reciente y Cargo (sin dependencias de GTK4 ni GtkSourceView).

```sh
./install.sh
~/.local/bin/md Ejemplo.md
```

El instalador registra MD en el menú del usuario y en «Abrir con». Respeta las aplicaciones predeterminadas para Markdown y texto plano.

## Pruebas y rendimiento

```sh
cargo test --locked --release
~/.local/bin/md --bench Ejemplo.md
```

El modo de medición imprime los milisegundos desde el inicio de la función principal hasta el primer cuadro enviado a Wayland y sale.

## Desinstalar

```sh
data="${XDG_DATA_HOME:-$HOME/.local/share}"
rm -f "$HOME/.local/bin/md" "$data/applications/md.desktop" "$data/icons/hicolor/scalable/apps/md.svg"
update-desktop-database "$data/applications"
```
