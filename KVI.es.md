🇪🇸 Español | [🇺🇸 English](KVI.md) | [🇷🇺 Русский](KVI.ru.md) | [🇨🇳 简体中文](KVI.zh-CN.md)

# KVI

KVI es un editor de texto para terminal pequeño y rápido, escrito en Rust e inspirado en `vi`/`vim`. Está a medio camino entre los dos: más cómodo que `vi` (tema integrado, resaltado de sintaxis, ratón, ajuste de líneas, varios archivos) pero mucho más ligero que Vim. Forma parte de `uutils-extra` y está pensado para Kyanite Linux, aunque funciona en cualquier terminal Linux, incluido Termux en Android.

Su primera regla es **no perder nunca tus datos**: guardado atómico, copias de seguridad, recuperación tras un cierre inesperado y ninguna sobrescritura silenciosa.

KVI no pretende sustituir a Vim. Está pensado para que sirva al 100 % en el trabajo diario hasta que decidas pasar a Vim o Neovim.

## Características

- Edición modal como Vim: modo Normal, modo Insert y comandos con `:`. También funcionan las flechas y el ratón.
- Un único tema de color integrado, inspirado en `habamax` de Vim.
- Las líneas largas se ajustan, con un pequeño margen a la izquierda y una barra tenue en la última columna (el `colorcolumn` de Vim).
- Varios archivos a la vez: `kvi a.txt b.txt`, y luego `:n` y `:N`.
- Resaltado de sintaxis (opcional, desactivado por defecto).
- Los archivos binarios y los que no son UTF-8 se abren y se guardan byte a byte.
- Visor de solo lectura para archivos enormes (gigas o teras) con búsqueda rápida.
- Pegado entre corchetes (bracketed paste): el texto pegado se inserta tal cual, como una única operación de deshacer.
- Escritura segura: guardado atómico, detección de cambios externos, copias de seguridad y recuperación automática.
- Autocompletado opcional con IA: OpenAI, Anthropic Claude, Google Gemini o cualquier servidor compatible con OpenAI.
- Un archivo de configuración que se crea con un solo comando.

## Compilar

```sh
cargo build --release                      # binario: target/release/kvi
cargo build --release --features syntax    # con resaltado de sintaxis
cargo test                                 # ejecutar las pruebas
```

El resaltado de sintaxis es una *feature* opcional de Cargo (usa el crate `syntect`). Si tu `Cargo.toml` la incluye en `default`, un simple `cargo build --release` ya la incluye y `--no-default-features` la quita. Sin ella, `--syntax` y `:syntax on` solo muestran un aviso.

## Inicio rápido

```sh
kvi archivo.txt              # abrir un archivo
kvi a.txt b.txt c.txt        # abrir varios archivos
kvi +120 archivo.txt         # abrir e ir a la línea 120
kvi -b firmware.bin          # forzar el modo binario (byte a byte)
kvi --view enorme.log        # forzar el visor de solo lectura
kvi --help                   # ayuda completa
kvi --config-demo            # imprimir un archivo de configuración de ejemplo completo
kvi --config-path            # imprimir dónde está el archivo de configuración
```

## Teclas

### Modo Normal

| Teclas | Acción |
|---|---|
| `h j k l`, flechas | Mover el cursor |
| `w` `b` | Palabra siguiente / anterior |
| `0` `^` `$` | Inicio de línea / primer carácter no blanco / fin de línea |
| `gg` `G` | Primera / última línea |
| `H` `M` `L` | Parte superior / media / inferior de la pantalla |
| `RePág` `AvPág`, rueda del ratón | Desplazar |
| clic del ratón | Colocar el cursor |
| `i` `a` `I` `A` `o` `O` | Entrar en modo Insert |
| `x` `dd` `dw` `d0` `d$` `dgg` `dG` | Borrar |
| `cw` `cc` `ciw` `c$` `C` `D` `s` `S` | Cambiar |
| `r` `J` | Reemplazar un carácter / unir líneas |
| `yy` `p` `P` | Copiar línea / pegar después / pegar antes |
| `v` `V`, luego `y` o `d` | Seleccionar caracteres / líneas, copiar o borrar |
| `u` `Ctrl-R` `.` | Deshacer / rehacer / repetir el último cambio |
| `/` `?` `n` `N` `*` `#` | Buscar (expresiones regulares) |
| `m` | Poner una marca |
| `:` | Línea de comandos |

### Modo Insert

| Teclas | Acción |
|---|---|
| `Esc` | Volver al modo Normal |
| Flechas, `Inicio`, `Fin`, `RePág`, `AvPág`, `Retroceso`, `Supr` | Mover y borrar |
| `Insert` | Alternar insertar / sobrescribir |
| `Tab` | Espacios hasta la siguiente tabulación (ver `tabstop` y `expandtab`) |
| `Tab` mientras se muestra una sugerencia en gris | Aceptar la sugerencia |
| `Ctrl-V` y una tecla | Insertar esa tecla literalmente: `Ctrl-V Tab` (tabulador real), `Ctrl-V Enter` (`^M`) |
| `Ctrl-V x41` | Insertar el byte `0x41` |
| `Ctrl-V u00e9` | Insertar el carácter Unicode U+00E9 |
| `Ctrl-S` | Guardar |
| `Ctrl-N`, `Ctrl-Y`, `Ctrl-E` | Pedir a la IA / aceptar la sugerencia / descartarla |

## Comandos

| Comando | Acción |
|---|---|
| `:w [archivo]`, `:w! [archivo]` | Guardar (`!` ignora las comprobaciones de seguridad) |
| `:q`, `:q!` | Salir / salir descartando los cambios |
| `:wq`, `:x` | Guardar y salir |
| `:e archivo` | Abrir un archivo |
| `:ls` | Listar los archivos abiertos |
| `:n` `:N` | Archivo siguiente / anterior (también `:next`, `:prev`, `:first`, `:last`) |
| `:bn` `:bp` `:buffer N` | Buffer siguiente / anterior, ir al buffer N |
| `:120` (cualquier número) | Ir a esa línea |
| `:s/re/nuevo/g`, `:%s/re/nuevo/g` | Sustituir en la línea / en todo el archivo |
| `:noh` | Quitar el resaltado de la búsqueda |
| `:set` | Mostrar los ajustes; `:set opción` o `:set opción=valor` cambia uno |
| `:saveconfig` | Guardar los ajustes en el archivo de configuración |
| `:syntax on`, `:syntax off`, `:syntax info` | Resaltado de sintaxis; `info` indica qué sintaxis se detectó |
| `:readonly`, `:writable` | Marcar el buffer como solo lectura / editable |
| `:recover`, `:recover-as archivo`, `:recover-discard` | Recuperación tras un cierre inesperado |
| `:help` | Recordatorio breve |

## Varios archivos

`kvi a.txt b.txt` abre cada archivo como un buffer. `:n` va al archivo siguiente y `:N` al anterior; no dan la vuelta al llegar al final. `:ls` los lista y la barra de estado muestra `buf 1/2`. Al cambiar de archivo se conservan los buffers modificados, y `:q` no deja salir mientras alguno tenga cambios sin guardar.

## Configuración

KVI lee `~/.kvi/config` (o `$KVI_HOME/config`). Para crear un archivo completo y comentado con todas las opciones:

```sh
mkdir -p ~/.kvi && kvi --config-demo > ~/.kvi/config
```

El archivo tiene un `clave=valor` por línea; `#` inicia un comentario. Las líneas sin comentar del ejemplo son los valores **por defecto**; las opciones que no tienen un valor fijo aparecen comentadas.

| Opción | Por defecto | Significado |
|---|---|---|
| `tabstop` | `2` | Ancho de un tabulador y de la tecla Tab (1 a 16) |
| `expandtab` | `on` | Tab inserta espacios (`off`: un tabulador real). Makefile y `*.go` siempre usan tabuladores reales |
| `number` | `off` | Números de línea |
| `wrap` | `on` | Ajustar las líneas largas (`off`: desplazamiento horizontal) |
| `bar` | `on` | Barra tenue en la última columna |
| `columns` | `auto` | Ancho del texto: `auto` (ancho del terminal, o 87 si no se puede detectar) o de 20 a 500 |
| `syntax` | `off` | Resaltado de sintaxis |
| `syntax_max_lines` | `200000` | No se resalta más allá de esta línea |
| `max_file_mb` | automático | Mayor archivo que se abre en el editor. Automático: 1/24 de la RAM libre, entre 32 y 256 MB |
| `chunk_mb` | `4` | Tamaño de los trozos de caché del visor de archivos grandes (1 a 1024) |
| `ai_provider` | (vacío) | `openai`, `anthropic` o `gemini`; vacío lo detecta a partir de `ai_url` |
| `ai_url` | (vacío) | Endpoint; vacío usa la URL oficial del proveedor; `{model}` se sustituye por `ai_model` |
| `ai_model` | (vacío) | Nombre del modelo (obligatorio para `anthropic` y `gemini`) |
| `ai_tokens` | `256` | Máximo de tokens de una sugerencia |
| `ai_key_env` | (vacío) | Nombre de la variable de entorno que contiene la clave de la API |
| `ai_auto` | `off` | Mostrar sugerencias automáticas (texto gris) mientras escribes |
| `ai_delay` | `1.5` | Segundos sin escribir antes de pedir una sugerencia (0,2 a 600) |
| `ai_min_interval` | `3` | Segundos mínimos entre dos peticiones automáticas (0 a 3600) |

Dentro del editor, `:set` cambia un ajuste solo para la sesión actual y `:saveconfig` escribe `tabstop`, `expandtab`, `number`, `wrap`, `bar`, `columns` y `syntax` en el archivo. Tus comentarios y el resto de líneas se conservan.

## Disposición de la pantalla

Las líneas largas se ajustan al ancho del texto. Hay un margen de una columna a la izquierda (como el `foldcolumn=1` de Vim) y una barra tenue en la última columna (como `colorcolumn`).

La barra solo se ve en las celdas que no contienen texto. Cuando una línea ajustada llena una fila, su texto tapa la barra; cuando una fila muestra la barra, la línea terminó ahí. Así se distingue fácilmente si una línea continúa en la fila siguiente.

`columns=auto` se adapta al ancho del terminal y recurre a 87 columnas si no puede detectarlo. `:set columns=87` lo fija; si es menor que el terminal, el resto de la pantalla queda vacío. `:set nobar` oculta la barra y `:set nowrap` pasa al desplazamiento horizontal.

## Resaltado de sintaxis

Necesita una compilación con la feature `syntax` y está desactivado por defecto. Se activa con `--syntax`, `:syntax on` o `syntax=on`. La paleta es sobria e inspirada en habamax. Si un archivo no se resalta, `:syntax info` muestra qué sintaxis se detectó (o que no se detectó ninguna).

El conjunto de sintaxis incluido puede no cubrir todos los lenguajes; algunas extensiones se asignan a la más parecida (por ejemplo TypeScript a JavaScript y Kotlin a Java) y los formatos desconocidos se muestran como texto plano. El resaltado nunca modifica el archivo ni bloquea la edición. Para mantener la velocidad, el resaltado se detiene tras `syntax_max_lines` líneas.

## Archivos binarios

Los archivos con bytes NUL, UTF-8 inválido o finales de línea mezclados se abren **byte a byte** en lugar de rechazarse: la barra de estado muestra `[binary]`, los bytes de control se ven como `^@`, `^M`, `^[` y los bytes inválidos como `<ff>`. Al guardar, el archivo se escribe idéntico, sin cambiar la codificación ni los finales de línea. `-b` fuerza este modo en cualquier archivo. En modo Insert, `Ctrl-V xHH` inserta un byte.

## Archivos grandes

Editar mantiene todo el archivo en memoria, así que el editor está limitado por `max_file_mb`. Un archivo mayor (o cualquiera si usas `--view`) se abre en un **visor de solo lectura** que nunca carga el archivo entero. Mantiene en memoria solo el primer trozo, el último trozo y unos pocos trozos alrededor del cursor, y lee el resto del disco. Los archivos de gigas o teras se abren al instante.

| Teclas | Acción |
|---|---|
| `j` `k`, flechas, rueda del ratón | Desplazar por líneas |
| `Espacio` / `b`, `AvPág` / `RePág` | Desplazar por páginas |
| `d` / `u` | Media página abajo / arriba |
| `g` / `G` | Inicio / final del archivo |
| `h` / `l` | Desplazar hacia los lados |
| `/` `?` | Buscar hacia delante / hacia atrás (expresión regular) |
| `n` `N` | Coincidencia siguiente / anterior, continuando desde donde estás |
| `:120` | Ir a la línea 120 (en la vista hex: al byte 120) |
| `:0x1F00` | Ir a un desplazamiento en bytes |
| `:50%` | Ir a un porcentaje del archivo |
| `:$` | Final del archivo |
| `x` | Cambiar a la vista hexadecimal y volver |
| `q` | Salir del visor |

Si buscas con `/texto` y pulsas `n` varias veces, la búsqueda continúa desde la última coincidencia, así que saltar de resultado en resultado sigue siendo rápido incluso en un archivo enorme. Un escaneo largo muestra su progreso y cualquier tecla lo cancela. Las coincidencias se resaltan. La velocidad del escaneo depende del disco y de la expresión regular.

El visor muestra desplazamientos en bytes y porcentajes en vez de números de línea, no tiene resaltado de sintaxis y las coincidencias no pueden abarcar varias líneas.

## Autocompletado con IA

En modo Insert, pulsa `Ctrl-N` para pedir una sugerencia, `Ctrl-Y` para aceptarla y `Ctrl-E` (o cualquier otra tecla) para descartarla. La petición se hace en segundo plano, así que el editor nunca se congela. Si mueves el cursor o editas la línea mientras tanto, la sugerencia se descarta. Aceptarla se puede deshacer de una sola vez.

APIs compatibles: OpenAI y cualquier servidor compatible con OpenAI (OpenRouter, Groq, Mistral, DeepSeek, Ollama, llama-server y otros), Anthropic Claude y Google Gemini. Ejemplos para `~/.kvi/config`:

```ini
# OpenAI
ai_provider=openai
ai_model=NOMBRE_DEL_MODELO

# Anthropic Claude
ai_provider=anthropic
ai_model=NOMBRE_DEL_MODELO

# Google Gemini
ai_provider=gemini
ai_model=NOMBRE_DEL_MODELO

# Cualquier servidor compatible con OpenAI, local o remoto
ai_url=http://127.0.0.1:8080/v1/chat/completions
```

La clave de la API se lee del entorno, nunca del archivo de configuración: `KVI_AI_KEY` (tiene prioridad sobre todo), la variable que indique `ai_key_env`, o `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` o `GEMINI_API_KEY`. Expórtala antes de iniciar KVI.

Los endpoints `https` usan el `curl` del sistema (KVI no incluye código TLS, lo que mantiene el binario pequeño); los endpoints `http` simples, como un servidor local, funcionan sin él. Se envían al endpoint que hayas configurado unas 150 líneas antes del cursor y 50 después. Sube `ai_tokens` para los modelos que razonan antes de responder.

### Sugerencias automáticas (texto gris)

Además de las teclas manuales, KVI puede sugerir por sí solo, como la mayoría de los plugins de IA. Activa `ai_auto=on` (o usa `:set ai_auto` para la sesión actual). Mientras escribes en modo Insert y el cursor está al final de una línea, KVI espera a que lleves `ai_delay` segundos sin escribir y entonces consulta la API. La sugerencia aparece en **gris** después del cursor; si tiene varias líneas, las demás se muestran debajo. Pulsa `Tab` o `Ctrl-Y` para aceptarla. Cualquier otra tecla la descarta y la espera vuelve a empezar.

`Ctrl-N`, `Ctrl-Y` y `Ctrl-E` siguen funcionando exactamente igual que antes, sea cual sea el valor de `ai_auto`. El modo automático es solo un añadido.

| Opción | Por defecto | Significado |
|---|---|---|
| `ai_auto` | `off` | Mostrar sugerencias automáticas |
| `ai_delay` | `1.5` | Segundos sin escribir antes de pedir una sugerencia (0,2 a 600) |
| `ai_min_interval` | `3` | Segundos mínimos entre dos peticiones automáticas, para limitar el uso de la API (0 a 3600) |

Las peticiones automáticas se omiten en buffers binarios y de solo lectura. Cada petición envía parte de tu archivo a la API y puede costar dinero, así que sube `ai_delay` y `ai_min_interval` si quieres menos peticiones. Los problemas de configuración (por ejemplo, falta la clave de la API) se avisan una sola vez, no en cada pausa.

## Recuperación y copias de seguridad

Todo lo que guarda KVI está en `~/.kvi/` (o `$KVI_HOME/`), no junto a tus archivos:

```text
~/.kvi/config
~/.kvi/file_backups/recovery/    datos de recuperación del trabajo sin guardar
~/.kvi/file_backups/backups/     versiones anteriores de los archivos que guardaste
~/.kvi/file_backups/metadata/    a qué archivo pertenece cada recuperación
```

Lo único que se crea junto a tu archivo es el temporal de vida corta `.NOMBRE.kvi-tmp-*` que se usa para la escritura atómica.

- El guardado es atómico, detecta los cambios hechos por otros programas y conserva la versión anterior en `backups/` (se guardan las 20 más recientes y las más antiguas solo se podan pasados 7 días).
- El trabajo sin guardar se autoguarda. Al abrir un archivo cuya recuperación coincide con el del disco, la recuperación se carga en el buffer marcado como modificado, sin tocar el original; `u` vuelve al texto del disco.
- Si el archivo ha cambiado desde entonces, no se carga ni se borra nada. `:recover` muestra los datos y pregunta antes de reemplazar nada, y además lista las recuperaciones de archivos que no están abiertos.
- `:q!` borra los datos de recuperación de los buffers que descartas explícitamente.

## Variables de entorno

| Variable | Significado |
|---|---|
| `KVI_HOME` | Directorio que se usa en lugar de `~/.kvi` |
| `KVI_MAX_FILE_MB` | Sustituye a `max_file_mb` |
| `KVI_AI_KEY` | Clave de la API para el autocompletado con IA |
| `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY` | Claves de cada proveedor |

## Límites

- La edición está limitada por la memoria (`max_file_mb`); los archivos mayores son de solo lectura en el visor.
- Cada paso de deshacer es una copia completa del buffer, así que el deshacer se acorta (y al final se desactiva, lo que se indica con `[no undo]`) en buffers muy grandes.
- No hay soporte de LSP.
- Los archivos por encima de `max_file_mb` no se pueden editar, solo ver y buscar en ellos.
