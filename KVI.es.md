🇺🇸 [English](KVI.md) | 🇪🇸 Español | 🇷🇺 [Русский](KVI.ru.md) | 🇨🇳 [简体中文](KVI.zh-CN.md)

# KVI — Editor de texto para terminal

KVI es un editor de texto ligero para terminal, con edición modal inspirada en Vim. Está incluido en Kyanite y está diseñado para ofrecer una experiencia de edición práctica sin depender de un entorno gráfico.

## Características

- **Edición modal:** modos Normal e Insertar, navegación y operaciones de edición inspiradas en Vim.
- **Edición de archivos binarios:** detección automática y conservación de los bytes originales.
- **Resaltado de sintaxis:** disponible cuando se compila con el soporte opcional de Syntect.
- **Configuración persistente:** personaliza opciones del editor y guárdalas para futuras sesiones.
- **Autocompletado asistido por IA:** sugerencias opcionales mediante un endpoint compatible con OpenAI.
- **Recuperación automática:** permite recuperar el trabajo después de una interrupción.
- **Copias de seguridad:** conserva versiones anteriores de los archivos antes de sobrescribirlos.
- **Edición de varios archivos:** permite cambiar entre buffers durante una sesión.

## Instalación

KVI está incluido en Kyanite. Si tu instalación dispone del paquete correspondiente, puedes instalarlo con:

```sh
kpkg add kvi
```

También puedes compilarlo desde el repositorio de `uutils-extra`, según las opciones de compilación disponibles.

## Primeros pasos

Abre un archivo:

```sh
kvi archivo.txt
```

Abre varios archivos:

```sh
kvi archivo1.txt archivo2.txt
```

Abre un archivo en una línea concreta:

```sh
kvi +25 archivo.txt
```

Muestra la ayuda o la versión:

```sh
kvi --help
kvi --version
```

Fuerza el modo binario:

```sh
kvi -b archivo
```

Activa el resaltado de sintaxis desde el inicio:

```sh
kvi --syntax archivo.rs
```

## Modos de edición

### Modo Normal

Es el modo inicial. Se utiliza para navegar, buscar, seleccionar texto y ejecutar operaciones de edición.

### Modo Insertar

Pulsa `i` para comenzar a insertar texto. Pulsa `Esc` para volver al modo Normal.

Algunas operaciones, como guardar con `Ctrl-S` o solicitar una sugerencia de IA con `Ctrl-N`, también están disponibles desde el modo Insertar.

## Atajos de teclado

### Navegación

| Tecla | Acción |
|---|---|
| `h`, `j`, `k`, `l` | Moverse a izquierda, abajo, arriba y derecha |
| Flechas | Mover el cursor |
| `w`, `b` | Avanzar o retroceder por palabras |
| `0`, `^`, `$` | Inicio de línea, primer carácter no blanco y final de línea |
| `gg`, `G` | Primera línea y última línea |
| `H`, `M`, `L` | Parte superior, centro e inferior de la pantalla |
| `Ctrl-F`, `PageDown` | Avanzar una página |
| `Ctrl-B`, `PageUp` | Retroceder una página |
| `n`, `N` | Siguiente o anterior resultado de búsqueda |
| `*`, `#` | Buscar la palabra bajo el cursor hacia delante o atrás |

### Inserción y edición

| Tecla | Acción |
|---|---|
| `i` | Insertar antes del cursor |
| `a` | Insertar después del cursor |
| `I` | Insertar al principio de la línea |
| `A` | Insertar al final de la línea |
| `o`, `O` | Crear una línea debajo o encima |
| `Esc` | Volver al modo Normal |
| `Tab` | Insertar una tabulación o espacios según la configuración |
| `Backspace`, `Delete` | Borrar caracteres |
| `Insert` | Alternar el modo de sobrescritura |
| `Ctrl-S` | Guardar el archivo |
| `Ctrl-V` | Introducir un carácter literal |

### Operaciones de texto

| Tecla | Acción |
|---|---|
| `x` | Borrar el carácter bajo el cursor |
| `s` | Sustituir el carácter bajo el cursor |
| `r` + carácter | Reemplazar el carácter actual |
| `D` | Borrar desde el cursor hasta el final de línea |
| `C` | Cambiar desde el cursor hasta el final de línea |
| `S` | Cambiar la línea |
| `dd` | Borrar una línea |
| `dw`, `d0`, `d$` | Borrar una palabra o parte de una línea |
| `dgg`, `dG` | Borrar hasta el principio o final del archivo |
| `cw`, `cc`, `ciw`, `c$` | Cambiar una palabra, línea, palabra interna o resto de línea |
| `yy` | Copiar una línea |
| `p`, `P` | Pegar después o antes |
| `v`, `V` | Selección por caracteres o líneas |
| `y`, `d` | Copiar o borrar la selección |
| `u`, `Ctrl-R` | Deshacer y rehacer |
| `.` | Repetir la última operación compatible |
| `J` | Unir líneas |
| `~` | Cambiar mayúsculas/minúsculas del carácter |

### Búsqueda y marcas

| Tecla | Acción |
|---|---|
| `/` | Buscar hacia delante |
| `?` | Buscar hacia atrás |
| `n`, `N` | Recorrer los resultados |
| `m` + carácter | Establecer una marca |
| `'` + carácter | Volver a una marca |

### Modo Insertar

| Tecla | Acción |
|---|---|
| `Esc` | Volver al modo Normal |
| `Ctrl-N` | Solicitar una sugerencia de IA |
| `Ctrl-Y` | Aceptar la sugerencia |
| `Ctrl-E` | Descartar la sugerencia |
| `Ctrl-V` | Introducir un carácter literal |

Con `Ctrl-V` puedes introducir un byte hexadecimal usando `xHH` o un punto de código Unicode usando `uHHHH`.

El pegado mediante el protocolo bracketed paste se inserta como texto literal y se trata como una única operación de deshacer.

## Comandos

Los comandos se introducen desde la línea de comandos del editor, comenzando por `:`.

| Comando | Acción |
|---|---|
| `:w` | Guardar |
| `:w archivo` | Guardar con otro nombre |
| `:w!` | Forzar el guardado |
| `:wq` | Guardar y salir |
| `:wq!` | Forzar el guardado y salir |
| `:x` | Guardar si hay cambios y salir |
| `:x!` | Forzar el guardado y salir |
| `:q` | Salir |
| `:q!` | Salir descartando los cambios |
| `:e archivo` | Abrir otro archivo |
| `:bn` | Cambiar al siguiente buffer |
| `:bp` | Cambiar al buffer anterior |
| `:buffer N` | Cambiar al buffer indicado |
| `:ls` | Mostrar los buffers |
| `:set opción` | Cambiar una opción |
| `:saveconfig` | Guardar la configuración |
| `:syntax on` | Activar el resaltado de sintaxis |
| `:syntax off` | Desactivar el resaltado |
| `:syntax info` | Mostrar información sobre la sintaxis detectada |
| `:noh` | Limpiar el resaltado de búsqueda |
| `:recover` | Consultar las recuperaciones disponibles |
| `:recover-as archivo` | Exportar una recuperación a otro archivo |
| `:recover-discard` | Descartar una recuperación pendiente |
| `:help` | Mostrar la ayuda |

También puedes utilizar un número para saltar a una línea concreta o `$` para ir al final del archivo.

Las formas de sustitución documentadas son:

```vim
:s/regex/replacement/g
:%s/regex/replacement/g
```

## Soporte para archivos binarios

KVI puede detectar automáticamente archivos que contienen bytes NUL, secuencias que no son UTF-8 válido o una mezcla de finales de línea LF y CRLF.

También puedes forzar el modo binario:

```sh
kvi -b archivo
```

En este modo:

- Los bytes originales se conservan al guardar.
- Los caracteres no imprimibles se muestran mediante representaciones visibles, como `^@`, `^M` o `<ff>`.
- Se conserva el estado del salto de línea final.
- La edición no convierte silenciosamente el contenido binario en texto UTF-8.

Para evitar conflictos con su representación interna, KVI rechaza archivos que ya contienen determinados caracteres del área Unicode reservada para el mapeo de bytes.

**Límite actual:** los archivos de más de 128 MB no se aceptan actualmente. El soporte para archivos binarios de gran tamaño, incluidos archivos de varios gigabytes, forma parte del trabajo previsto.

## Resaltado de sintaxis

El resaltado de sintaxis es opcional y depende de que KVI se compile con el soporte de Syntect.

Puedes activarlo al iniciar el editor:

```sh
kvi --syntax archivo.rs
```

O durante una sesión:

```vim
:syntax on
:syntax off
:syntax info
```

También puedes controlar esta función mediante la opción `syntax`.

Para Markdown, el resaltado contempla elementos como encabezados, texto en negrita y cursiva, citas y enlaces.

## Configuración

KVI utiliza el archivo:

```text
~/.kvi/config
```

Puedes utilizar `KVI_HOME` para indicar una ubicación alternativa del directorio de datos de KVI.

Las opciones disponibles incluyen:

| Opción | Descripción |
|---|---|
| `tabstop=N` | Número de columnas de una tabulación (1–16) |
| `expandtab` | Insertar espacios en lugar de tabulaciones |
| `noexpandtab` | Insertar tabulaciones reales |
| `number` | Mostrar números de línea |
| `nonumber` | Ocultar números de línea |
| `syntax` | Activar el resaltado de sintaxis |
| `nosyntax` | Desactivar el resaltado |

Valores predeterminados:

- `tabstop=2`
- `expandtab` activado
- `number` desactivado

Ejemplos:

```vim
:set tabstop=4
:set expandtab
:set number
:saveconfig
```

Los cambios de configuración realizados durante la sesión no se guardan automáticamente. Utiliza `:saveconfig` para conservarlos.

El guardado de opciones actualiza los ajustes gestionados por KVI sin eliminar comentarios ni otras entradas de configuración.

Los archivos `Makefile` y `*.go` utilizan tabulaciones reales.

### Configuración de IA

KVI admite un endpoint de chat compatible con OpenAI. La configuración puede incluir:

```ini
ai_url=http://127.0.0.1:8080/v1/chat/completions
ai_model=NAME
ai_tokens=128
```

La variable de entorno `KVI_AI_KEY` permite proporcionar la clave de acceso.

`ai_tokens` admite valores entre 1 y 4096; el valor predeterminado es 128.

## Autocompletado asistido por IA

Cuando la integración está configurada, puedes solicitar una sugerencia desde el modo Insertar:

1. Pulsa `Ctrl-N` para solicitar una sugerencia.
2. Pulsa `Ctrl-Y` para aceptarla.
3. Pulsa `Ctrl-E` para descartarla.

La solicitud utiliza contexto cercano al cursor: hasta 150 líneas anteriores y 50 posteriores, con límites de tamaño para el texto enviado.

Si el cursor o la línea cambia mientras se procesa la solicitud, la sugerencia pendiente se descarta para evitar insertarla en una posición incorrecta.

La integración utiliza HTTP sin TLS en la configuración documentada. Tenlo en cuenta al elegir el endpoint y el entorno de red.

## Recuperación y copias de seguridad

KVI conserva datos de recuperación para ayudar a restaurar el trabajo después de una interrupción.

Cuando la información de recuperación coincide con la huella del archivo original, KVI puede cargarla en el buffer como contenido modificado, sin sobrescribir el archivo original.

Si el archivo original ha cambiado o ya no existe, puedes consultar las recuperaciones disponibles con:

```vim
:recover
```

Antes de aplicar una recuperación manual, KVI muestra información sobre ella y solicita confirmación. Si el buffer actual contiene cambios sin guardar, debes tener cuidado antes de reemplazarlo.

Una recuperación cargada en memoria no modifica por sí sola el archivo original. Guarda explícitamente cuando hayas comprobado el contenido.

Para exportar una recuperación a otro archivo:

```vim
:recover-as archivo_recuperado.txt
```

Para descartar una recuperación pendiente:

```vim
:recover-discard
```

### Copias de seguridad

Antes de sobrescribir un archivo, KVI conserva una copia de la versión anterior en:

```text
~/.kvi/file_backups/
```

Se mantienen las 20 copias más recientes. Las copias que exceden ese límite se eliminan únicamente cuando tienen más de siete días.

## Protección de datos

KVI incorpora varias medidas para reducir el riesgo de pérdida accidental de información:

- Comprueba si el archivo ha cambiado externamente antes de guardar.
- Evita sobrescribir silenciosamente modificaciones externas.
- Permite forzar el guardado mediante `:w!`.
- Utiliza escrituras atómicas mediante archivos temporales.
- Conserva copias de seguridad de versiones anteriores.
- Mantiene datos de recuperación para restaurar sesiones interrumpidas.

Comprueba siempre el contenido recuperado antes de guardarlo sobre el archivo original.

## Próximos pasos

El desarrollo futuro contempla:

- Soporte para archivos binarios de gran tamaño, incluidos archivos de varios gigabytes.
- Integración con servidores LSP para funciones avanzadas de edición y análisis de código.
- Mejoras y ampliaciones del resaltado de sintaxis.
- Nuevas capacidades de edición y productividad.

## Proyecto

KVI forma parte de:

- [StringManolo/uutils-extra](https://github.com/StringManolo/uutils-extra)
- [StringManolo/kyanite](https://github.com/StringManolo/kyanite)

KVI es el editor de texto de terminal incluido en Kyanite Linux.