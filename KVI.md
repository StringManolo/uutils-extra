🇺🇸 English | [🇪🇸 Español](KVI.es.md) | [🇷🇺 Русский](KVI.ru.md) | [🇨🇳 简体中文](KVI.zh-CN.md)

# KVI — Terminal Text Editor

**KVI** is a lightweight, standalone, Vim-style terminal text editor included with Kyanite Linux.

Designed to be small, fast, practical and dependable, KVI provides familiar Vim-inspired editing commands, syntax highlighting, binary-safe editing, automatic recovery, persistent backups and optional AI-assisted code completion.

KVI is part of the `uutils-extra` project and provides Kyanite users with a native text-editing tool without requiring a separate editor installation.

## Table of Contents

- [Features](#features)
- [Installation](#installation)
- [Getting Started](#getting-started)
- [Editor Modes](#editor-modes)
- [Keyboard Shortcuts](#keyboard-shortcuts)
- [File Management](#file-management)
- [Binary File Support](#binary-file-support)
- [Syntax Highlighting](#syntax-highlighting)
- [Configuration](#configuration)
- [AI Code Completion](#ai-code-completion)
- [Automatic Recovery and Backups](#automatic-recovery-and-backups)
- [Data Safety](#data-safety)
- [Roadmap](#roadmap)

---

## Features

KVI includes:

- Vim-inspired modal editing.
- Normal, Insert, Replace and Visual modes.
- Keyboard navigation and mouse support.
- Multiple buffers in a single session.
- Undo and redo.
- Search using regular expressions.
- Search highlighting.
- Regular-expression substitutions.
- Line and character-wise selections.
- Configurable indentation and tab handling.
- Optional syntax highlighting powered by Syntect.
- Automatic syntax detection based on filenames and extensions.
- Byte-exact editing of binary and non-UTF-8 files.
- Automatic recovery snapshots.
- Persistent file backups.
- Protection against accidental overwrites.
- Detection of external file modifications.
- Atomic file saving.
- Optional AI-assisted code completion.
- Lightweight standalone implementation.

## Installation

KVI is included in Kyanite Linux as part of its additional utilities.

If you are using Kyanite, simply run:

```sh
kvi
```

To edit a file:

```sh
kvi filename.txt
```

To open several files:

```sh
kvi file1.txt file2.txt file3.txt
```

To open a file at a specific line:

```sh
kvi +42 filename.rs
```

### Command-line options

| Option | Description |
|---|---|
| `-h`, `--help` | Display help |
| `-V`, `--version` | Display version |
| `-b`, `--binary` | Force binary mode |
| `--syntax` | Enable syntax highlighting |
| `+LINE` | Open at a specific line |

## Getting Started

KVI follows the familiar Vim editing model.

When launched, the editor starts in Normal mode.

The most important operations are:

| Key | Action |
|---|---|
| `i` | Insert before cursor |
| `a` | Insert after cursor |
| `o` | Open a new line below |
| `O` | Open a new line above |
| `Esc` | Return to Normal mode |
| `:w` | Save |
| `:q` | Quit |
| `:wq` | Save and quit |
| `:q!` | Force quit and discard changes |

To create and edit a file:

```sh
kvi example.txt
```

Press `i` to enter Insert mode, write your text, press `Esc`, and type:

```vim
:wq
```

## Editor Modes

### Normal mode

Normal mode is the main navigation and command mode.

It provides movement, deletion, copying, pasting, searching, selections and other editing operations.

### Insert mode

Insert mode allows direct text entry.

Supported operations include:

- Text insertion.
- Newline insertion.
- Backspace and Delete.
- Tab handling.
- Cursor navigation.
- Overwrite mode using the Insert key.
- Literal character insertion using Ctrl-V.
- AI-assisted completion.

Bracketed terminal paste is inserted as literal text and treated as a single undo operation.

### Replace mode

Press `Insert` while editing to toggle between insertion and character replacement.

### Visual mode

Visual mode allows character-wise selection.

Press `v` to start selecting text.

### Visual Line mode

Press `V` to select complete lines.

Both visual modes support copying, deleting and pasting selections.

## Keyboard Shortcuts

### Navigation

| Key | Action |
|---|---|
| `h` / Left | Move left |
| `j` / Down | Move down |
| `k` / Up | Move up |
| `l` / Right | Move right |
| `w` | Move forward by word |
| `b` | Move backward by word |
| `0` | Beginning of line |
| `^` | First non-whitespace character |
| `$` | End of line |
| `gg` | First line |
| `G` | Last line |
| `H` | Top of visible screen |
| `M` | Middle of visible screen |
| `L` | Bottom of visible screen |
| `PageUp` | Scroll up |
| `PageDown` | Scroll down |

### Insertion

| Key | Action |
|---|---|
| `i` | Insert at cursor |
| `a` | Append after cursor |
| `I` | Insert at first non-whitespace character |
| `A` | Append at end of line |
| `o` | New line below |
| `O` | New line above |

### Deletion

| Command | Action |
|---|---|
| `x` | Delete character |
| `s` | Delete character and enter Insert mode |
| `dd` | Delete current line |
| `dw` | Delete to next word |
| `d0` | Delete to beginning of line |
| `d$` | Delete to end of line |
| `dgg` | Delete from current line to beginning |
| `dG` | Delete from current line to end |
| `D` | Delete to end of line |
| `C` | Delete to end of line and enter Insert mode |
| `S` | Change entire line |

### Change operations

| Command | Action |
|---|---|
| `cw` | Change word |
| `cc` | Change entire line |
| `ciw` | Change inner word |
| `c$` | Change to end of line |

### Copy and paste

| Command | Action |
|---|---|
| `yy` | Copy current line |
| `p` | Paste after cursor |
| `P` | Paste before cursor |
| `v` | Start character-wise selection |
| `V` | Start line-wise selection |
| `y` | Copy selection |
| `d` | Delete selection |

### Undo and redo

| Key | Action |
|---|---|
| `u` | Undo |
| `Ctrl-R` | Redo |
| `.` | Repeat last change |

KVI maintains an undo history of up to 200 snapshots, with a reduced history limit for particularly large buffers.

### Search

| Command | Action |
|---|---|
| `/pattern` | Search forward |
| `?pattern` | Search backward |
| `n` | Repeat search forward |
| `N` | Repeat search backward |
| `*` | Search forward for word under cursor |
| `#` | Search backward for word under cursor |
| `:noh` | Clear search highlighting |

Search patterns use regular expressions.

### Additional operations

| Key | Action |
|---|---|
| `J` | Join current line with next line |
| `~` | Toggle character case |
| `r` followed by a character | Replace character |
| `m` followed by a character | Set mark |
| `'` followed by a character | Jump to mark |

---

## File Management

KVI supports multiple buffers in one session.

### Commands

| Command | Description |
|---|---|
| `:w` | Save current file |
| `:w FILE` | Save to another filename |
| `:w!` | Force save |
| `:w! FILE` | Force save to another filename |
| `:q` | Quit |
| `:q!` | Force quit |
| `:wq` | Save and quit |
| `:wq!` | Force save and quit |
| `:x` | Save and quit |
| `:x!` | Force save and quit |
| `:e FILE` | Open another file in a new buffer |
| `:bn` | Next buffer |
| `:bp` | Previous buffer |
| `:buffer N` | Switch to buffer N |
| `:ls` | List open buffers |

KVI preserves existing buffers when opening additional files.

### Regular-expression substitutions

Replace the first matching occurrence on the current line:

```vim
:s/old/new/
```

Replace all matching occurrences on the current line:

```vim
:s/old/new/g
```

Replace the first matching occurrence on every line:

```vim
:%s/old/new/
```

Replace all matching occurrences throughout the buffer:

```vim
:%s/old/new/g
```

---

## Binary File Support

KVI supports editing files containing arbitrary bytes, including data that is not valid UTF-8.

Binary mode is automatically activated when a file contains:

- NUL bytes.
- Invalid UTF-8 sequences.
- Mixed LF and CRLF line endings.

These files are opened in byte-exact mode and identified by `[binary]` in the status bar.

### Byte preservation

Invalid bytes are represented internally without losing their original values.

When saving, the original byte sequence is reconstructed.

This preserves:

- NUL bytes.
- Invalid UTF-8 sequences.
- Mixed line endings.
- Files without a trailing newline.
- Original byte values.

### Binary display notation

KVI uses familiar control-character notation:

| Byte / character | Display |
|---|---|
| NUL | `^@` |
| CR | `^M` |
| ESC | `^[` |
| DEL | `^?` |
| Invalid byte `FF` | `<ff>` |

### Force binary mode

To open any file in binary mode:

```sh
kvi -b filename
```

Or:

```sh
kvi --binary filename
```

### Literal character insertion

In Insert mode, Ctrl-V allows literal input.

| Input | Action |
|---|---|
| `Ctrl-V` followed by a key | Insert that key literally |
| `Ctrl-V xHH` | Insert a byte using hexadecimal notation |
| `Ctrl-V uHHHH` | Insert a Unicode code point |

For example:

```text
Ctrl-V x41
```

Inserts the hexadecimal byte `41`.

```text
Ctrl-V u00e9
```

Inserts the Unicode character `é`.

### Current file size limit

The current implementation supports opening files up to 128 MiB.

Larger-file support is part of the development roadmap.

---

## Syntax Highlighting

KVI optionally supports syntax highlighting through Syntect.

The editor automatically detects syntax using filenames, extensions and file contents.

Supported detection includes programming languages, configuration files and markup formats.

Examples include:

- Rust
- C
- C++
- JavaScript
- TypeScript (using JavaScript syntax)
- Python
- Java
- Go
- Shell scripts
- TOML
- YAML
- JSON
- Markdown
- HTML
- CSS
- XML
- Makefiles

Markdown highlighting includes headings, bold and italic text, quotations, code blocks, links and list markers.

### Enabling syntax highlighting

From the command line:

```sh
kvi --syntax filename.rs
```

Inside the editor:

```vim
:syntax on
```

Disable it:

```vim
:syntax off
```

Check detected syntax:

```vim
:syntax info
```

Syntax highlighting requires a build compiled with the `syntax` feature.

A lightweight build without syntax highlighting is also available.

---

## Configuration

KVI stores its configuration in:

```text
~/.kvi/config
```

Alternatively, setting `KVI_HOME` changes the configuration and data root.

Configuration uses simple `key=value` entries.

### Available options

| Option | Default | Description |
|---|---|---|
| `tabstop` | `2` | Tab width |
| `expandtab` | `on` | Convert Tab into spaces |
| `number` | `off` | Display line numbers |
| `syntax` | `off` | Enable syntax highlighting |
| `ai_url` | Empty | AI completion endpoint |
| `ai_model` | Empty | AI model identifier |
| `ai_tokens` | `128` | Maximum completion tokens |

Example configuration:

```ini
# KVI configuration

tabstop=4
expandtab=on
number=on
syntax=on

# AI completion
ai_url=http://127.0.0.1:8080/v1/chat/completions
ai_model=qwen2.5-coder
ai_tokens=128
```

### Session settings

Settings can also be changed directly inside KVI.

```vim
:set
:set tabstop=4
:set expandtab
:set noexpandtab
:set number
:set nonumber
:set syntax
:set nosyntax
```

The following aliases are available:

- `ts` for `tabstop`.
- `et` for `expandtab`.
- `nu` for `number`.

Tab width accepts values from 1 to 16.

### Saving configuration

Changes made with `:set` apply to the current session.

To persist them:

```vim
:saveconfig
```

This updates the editor settings while preserving comments and unrelated configuration entries, including AI settings.

### Special indentation handling

Makefiles and Go source files always use real tab characters, regardless of the `expandtab` setting.

For other files, Tab inserts spaces by default, aligned to the next configured tab stop.

---

## AI Code Completion

KVI includes optional AI-assisted inline code completion.

It works with OpenAI-compatible chat completion endpoints, including local inference servers and compatible gateways.

No additional editor dependencies are required for the completion implementation.

### Configuration

Add the following to `~/.kvi/config`:

```ini
ai_url=http://127.0.0.1:8080/v1/chat/completions
ai_model=qwen2.5-coder
ai_tokens=128
```

The endpoint must support plain HTTP.

For example, it can point to a local llama-server instance or another compatible service.

If authentication is required, provide the API key through:

```sh
export KVI_AI_KEY="your-api-key"
```

The key is not stored in the KVI configuration file.

### Keyboard shortcuts

AI completion is available in Insert mode.

| Key | Action |
|---|---|
| `Ctrl-N` | Request completion |
| `Ctrl-Y` | Accept suggestion |
| `Ctrl-E` | Dismiss suggestion |

### How it works

1. Press Ctrl-N at the desired insertion point.
2. KVI sends the surrounding source context to the configured endpoint.
3. The request runs asynchronously.
4. The suggestion appears when available.
5. Press Ctrl-Y to insert it or Ctrl-E to dismiss it.

The editor remains responsive while waiting for the response.

If the cursor or current line changes while the request is running, the suggestion is discarded to prevent inserting outdated content.

### Privacy and context

AI completion sends a limited portion of the current file:

- Up to 150 lines before the cursor.
- Up to 50 lines after the cursor.
- Up to 6,000 characters of preceding context.
- Up to 2,000 characters of following context.

Only the configured endpoint receives this information.

Users should configure an endpoint they trust, preferably a local service when working with private source code.

---

## Automatic Recovery and Backups

KVI includes persistent recovery and backup mechanisms designed to protect user data.

### Automatic recovery

Modified buffers are periodically saved to recovery snapshots.

Recovery saves occur after a number of changes or when the editor has been idle.

Recovery data includes:

- Buffer contents.
- Cursor position.
- Original file fingerprint.
- Line-ending information.
- Final newline state.
- Binary-mode information.

If KVI detects recovery data corresponding to the exact original file contents, it can automatically restore the unsaved buffer.

The original file remains untouched.

The recovered buffer is marked as modified, and `u` can undo the recovery operation.

### Manual recovery

Use:

```vim
:recover
```

KVI displays recovery information and explicitly asks for confirmation before replacing the current buffer.

If the original file has changed since the recovery snapshot was created, the difference is reported and the recovery data is preserved.

### Recovery export

To export recovery data to another file:

```vim
:recover-as recovered.txt
```

KVI asks for confirmation before exporting.

The original recovery data remains untouched.

### Recovery management

| Command | Description |
|---|---|
| `:recover` | Inspect and restore recovery data |
| `:recover-as FILE` | Export recovery data |
| `:recover-discard` | Discard current recovery data |
| `:recover` without a matching recovery | No recovery is applied |

KVI can also identify pending recovery data from previously opened files.

### Backup system

Before overwriting an existing file, KVI creates a backup of its previous contents.

Backups are stored centrally:

```text
~/.kvi/file_backups/backups/
```

The backup system:

- Preserves previous file contents.
- Keeps up to the newest 20 backups per file.
- Only prunes excess backups when they are older than seven days.
- Keeps backups separate from the user's working directories.

### Storage layout

```text
~/.kvi/
├── config
└── file_backups/
    ├── recovery/
    ├── backups/
    └── metadata/
```

To change the data root, set:

```sh
export KVI_HOME=/path/to/kvi-data
```

The configuration file and recovery storage will use that location.

---

## Data Safety

Protecting user files is a central design priority in KVI.

### Atomic saving

File writes use temporary files and atomic replacement.

This helps prevent partially written files from replacing valid originals.

### External modification detection

KVI tracks the original file and checks whether it has changed outside the editor.

If an external modification is detected, a normal save is refused.

The user must explicitly request a forced save with `:w!`, which requires confirmation when an external conflict exists.

### Overwrite protection

When saving to an existing destination, KVI asks before overwriting it.

A backup is created before replacing an existing file.

### Recovery protection

Recovery data is protected against accidental replacement.

KVI uses ownership locks to coordinate editing sessions and avoid competing recovery writes.

Recovery files are also validated before restoration.

### File format preservation

KVI preserves:

- UTF-8 text.
- LF line endings.
- CRLF line endings.
- The absence of a final newline.
- Original bytes in binary mode.

These protections help maintain the integrity of files during normal editing and saving.

---

## Roadmap

KVI is under active development, with a focus on expanding its capabilities while keeping the editor lightweight and dependable.

### Large binary file support

One of the main upcoming development areas is support for extremely large binary files, including files measured in gigabytes.

The objective is to move beyond the current in-memory editing model and introduce an architecture suitable for handling large files efficiently.

Planned areas of work include:

- Large-file handling without loading entire files into memory.
- Efficient navigation through large binary data.
- Scalable editing operations.
- Efficient rendering of large files.
- Memory usage management.
- Preserving byte-exact editing guarantees.

### Language Server Protocol (LSP)

Planned language-server integration to provide advanced programming-language features.

Potential capabilities include:

- Code completion.
- Diagnostics.
- Go to definition.
- Find references.
- Hover information.
- Document synchronization.
- Integration with servers such as rust-analyzer, clangd and gopls.

### Continued development

Other areas of interest include further Vim compatibility, editor usability improvements, additional language support and performance optimizations.

---

## Project

KVI is developed as part of:

**uutils-extra**

Repository:

https://github.com/StringManolo/uutils-extra

KVI is included in Kyanite Linux, providing users with a built-in terminal text editor.

**Kyanite Linux:**

https://github.com/StringManolo/kyanite

---

*KVI — A small, capable and dependable terminal editor.*
