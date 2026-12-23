🇺🇸 English | [🇪🇸 Español](KVI.es.md) | [🇷🇺 Русский](KVI.ru.md) | [🇨🇳 简体中文](KVI.zh-CN.md)

# KVI

KVI is a small, fast text editor for the terminal, written in Rust and inspired by `vi`/`vim`. It sits between the two: more comfortable than plain `vi` (a built-in theme, syntax highlighting, mouse, line wrapping, several files) but much lighter than Vim. It is part of `uutils-extra` and is designed for Kyanite Linux, yet it runs in any Linux terminal, including Termux on Android.

Its first rule is **never lose your data**: atomic saves, backups, crash recovery and no silent overwrites.

KVI does not try to replace Vim. It is meant to be fully usable for everyday work until you decide you need Vim or Neovim.

## Features

- Modal editing like Vim: Normal mode, Insert mode and `:` commands. Arrow keys and mouse work too.
- One built-in colour theme, inspired by Vim's `habamax`.
- Long lines wrap, with a small left margin and a faint bar in the last column (Vim's `colorcolumn`).
- Several files at once: `kvi a.txt b.txt`, then `:n` and `:N`.
- Syntax highlighting (optional, off by default).
- Binary files and files that are not UTF-8 are opened and saved byte for byte.
- Read-only viewer for huge files (gigabytes or terabytes) with fast search.
- Bracketed paste: pasted text is inserted literally, as a single undo step.
- Safe writing: atomic saves, change detection, backups and automatic crash recovery.
- Optional AI completion with OpenAI, Anthropic Claude, Google Gemini or any OpenAI-compatible server.
- A configuration file you can create with one command.

## Build

```sh
cargo build --release                      # binary: target/release/kvi
cargo build --release --features syntax    # with syntax highlighting
cargo test                                 # run the tests
```

Syntax highlighting is an optional Cargo feature (it uses the `syntect` crate) and is not enabled by default. The release binaries are built with it. Without it, `--syntax` and `:syntax on` only show a message.

## Quick start

```sh
kvi file.txt                 # open a file
kvi a.txt b.txt c.txt        # open several files
kvi +120 file.txt            # open and go to line 120
kvi -b firmware.bin          # force binary (byte-exact) mode
kvi --view huge.log          # force the read-only viewer
kvi --help                   # complete help
kvi --config-demo            # print a complete demo configuration file
kvi --config-path            # print where the configuration file lives
```

## Keys

### Normal mode

| Keys | Action |
|---|---|
| `h j k l`, arrows | Move |
| `w` `b` `e` | Next word / previous word / end of word |
| `0` `^` `$`, `Home` `End` | Start of line / first non-blank / end of line (after `$`, `j` and `k` stay at the end) |
| `{` `}` | Previous / next blank line (paragraph) |
| `gg` `G` | First / last line |
| `H` `M` `L` | Top / middle / bottom of the screen |
| `PageUp` `PageDown`, `Ctrl-B` `Ctrl-F`, mouse wheel | Scroll a page |
| `Ctrl-U` `Ctrl-D` | Scroll half a page up / down |
| mouse click | Place the cursor |
| `i` `a` `I` `A` `o` `O` | Enter Insert mode |
| `x` `dd` `dw` `d0` `d$` `dgg` `dG` | Delete |
| `cw` `cc` `ciw` `c$` `C` `D` `s` `S` | Change |
| `r` `J` | Replace a character / join lines |
| `yy` `p` `P` | Copy line / paste after / paste before |
| `v` `V`, then `y` or `d` | Select characters / lines, copy or delete |
| `u` `Ctrl-R` `.` | Undo / redo / repeat last change |
| `/` `?` `n` `N` `*` `#` | Search (regular expressions) |
| `m` + letter, `'` + letter | Set a mark / jump to it |
| `:` | Command line |

### Visual mode

Press `v` to select characters or `V` to select lines. Every Normal mode motion works to extend the selection, including `gg`, `G`, `{`, `}`, search (`n` `N` `*` `#`), page scrolling and the mouse.

| Keys | Action |
|---|---|
| `y` | Copy (yank) |
| `d` `x` `Delete` | Delete |
| `c` `s` | Change: delete and enter Insert mode |
| `p` `P` | Replace the selection with the copied text |
| `~` `u` `U` | Toggle case / lowercase / uppercase |
| `o` | Jump to the other end of the selection |
| `v` `V` | Switch between character and line selection, or leave |
| `Esc` | Leave Visual mode |

### Insert mode

| Keys | Action |
|---|---|
| `Esc` | Back to Normal mode |
| Arrows, `Home`, `End`, `PageUp`, `PageDown`, `Backspace`, `Delete` | Move and delete |
| `Insert` | Switch insert / overwrite |
| `Tab` | Spaces up to the next tab stop (see `tabstop` and `expandtab`) |
| `Tab` while a gray suggestion is shown | Accept the suggestion |
| `Ctrl-V` then a key | Insert that key literally: `Ctrl-V Tab` (real tab), `Ctrl-V Enter` (`^M`) |
| `Ctrl-V x41` | Insert the byte `0x41` |
| `Ctrl-V u00e9` | Insert the Unicode character U+00E9 |
| `Ctrl-S` | Save |
| `Ctrl-N`, `Ctrl-Y`, `Ctrl-E` | Ask the AI / accept the suggestion / dismiss it |

## Commands

| Command | Action |
|---|---|
| `:w [file]`, `:w! [file]` | Save (`!` overrides the safety checks) |
| `:q`, `:q!` | Quit / quit and discard changes |
| `:wq`, `:x` | Save and quit |
| `:e file` | Open a file |
| `:ls` | List the open files |
| `:n` `:N` | Next / previous file (also `:next`, `:prev`, `:first`, `:last`) |
| `:bn` `:bp` `:buffer N` | Next / previous buffer, go to buffer N |
| `:120` (any number) | Go to that line |
| `:s/re/new/g`, `:%s/re/new/g` | Substitute in the line / in the whole file |
| `:noh` | Clear search highlighting |
| `:set` | Show the settings; `:set option` or `:set option=value` changes one |
| `:saveconfig` | Write the settings to the configuration file |
| `:syntax on`, `:syntax off`, `:syntax info` | Syntax highlighting; `info` names the detected syntax |
| `:readonly`, `:writable` | Mark the buffer read-only / writable |
| `:recover`, `:recover-as file`, `:recover-discard` | Crash recovery |
| `:help` | Short reminder |

## Several files

`kvi a.txt b.txt` opens every file as a buffer. `:n` goes to the next file and `:N` to the previous one; they do not wrap around. `:ls` lists them and the status line shows `buf 1/2`. Modified buffers are kept when you switch, and `:q` refuses to quit while any of them has unsaved changes.

## Configuration

KVI reads `~/.kvi/config` (or `$KVI_HOME/config`). To create a complete, commented file with every option:

```sh
mkdir -p ~/.kvi && kvi --config-demo > ~/.kvi/config
```

The file has one `key=value` per line; `#` starts a comment. Uncommented lines in the demo are the **default** values; options that have no fixed default are included commented out.

| Option | Default | Meaning |
|---|---|---|
| `tabstop` | `2` | Width of a tab and of the Tab key (1 to 16) |
| `expandtab` | `on` | Tab inserts spaces (`off`: a real tab). Makefile and `*.go` always use real tabs |
| `number` | `off` | Line numbers |
| `wrap` | `on` | Wrap long lines (`off`: scroll horizontally) |
| `bar` | `on` | Faint bar in the last column |
| `columns` | `auto` | Text width: `auto` (terminal width, or 87 if it cannot be detected) or 20 to 500 |
| `syntax` | `off` | Syntax highlighting |
| `syntax_max_lines` | `200000` | No highlighting beyond this line |
| `max_file_mb` | automatic | Largest file opened in the editor. Automatic: 1/24 of the free RAM, between 32 and 256 MB |
| `chunk_mb` | `4` | Cache chunk size of the large-file viewer (1 to 1024) |
| `ai_provider` | (empty) | `openai`, `anthropic` or `gemini`; empty detects it from `ai_url` |
| `ai_url` | (empty) | Endpoint; empty uses the provider's official URL; `{model}` is replaced by `ai_model` |
| `ai_model` | (empty) | Model name (required for `anthropic` and `gemini`) |
| `ai_tokens` | `256` | Maximum tokens of one suggestion |
| `ai_key_env` | (empty) | Name of the environment variable that holds the API key |
| `ai_auto` | `off` | Show automatic suggestions (gray text) while you type |
| `ai_delay` | `1.5` | Seconds without typing before a suggestion is requested (0.2 to 600) |
| `ai_min_interval` | `3` | Minimum seconds between two automatic requests (0 to 3600) |

Inside the editor, `:set` changes a setting for the current session and `:saveconfig` writes `tabstop`, `expandtab`, `number`, `wrap`, `bar`, `columns` and `syntax` to the file. Your comments and every other line are kept.

## Layout

Long lines wrap at the text width. There is a one-column margin on the left (like Vim's `foldcolumn=1`) and a faint bar in the last column (like `colorcolumn`).

The bar is only visible in cells that contain no text. When a wrapped line fills a row, its text covers the bar; when a row shows the bar, the line ended there. That makes it easy to tell whether a line continues on the next row.

`columns=auto` adapts to the terminal width and falls back to 87 columns when the width cannot be detected. `:set columns=87` fixes it; if it is narrower than the terminal, the rest of the screen stays empty. `:set nobar` hides the bar and `:set nowrap` switches to horizontal scrolling.

## Syntax highlighting

It needs a build with the `syntax` feature and is off by default. Enable it with `--syntax`, `:syntax on` or `syntax=on`. The palette is sober and inspired by habamax. If a file is not highlighted, `:syntax info` shows which syntax was detected (or that none was).

The bundled syntax set may not cover every language; some extensions are mapped to the closest one (for example TypeScript to JavaScript and Kotlin to Java), and unknown formats are shown as plain text. Highlighting never changes the file and never blocks editing. For speed, highlighting stops after `syntax_max_lines` lines.

## Binary files

Files that contain NUL bytes, invalid UTF-8 or mixed line endings are opened **byte-exact** instead of being refused: the status line shows `[binary]`, control bytes are shown as `^@`, `^M`, `^[` and invalid bytes as `<ff>`. When you save, the file is written back identical, with no change of encoding or line endings. `-b` forces this mode for any file. In Insert mode, `Ctrl-V xHH` inserts a byte.

## Large files

Editing keeps the whole file in memory, so the editor is limited by `max_file_mb`. A bigger file (or any file when you use `--view`) opens in a **read-only viewer** that never loads the file. It keeps in memory only the first chunk, the last chunk and a few chunks around the cursor, and reads the rest from disk. Files of gigabytes or terabytes open instantly.

| Keys | Action |
|---|---|
| `j` `k`, arrows, mouse wheel | Scroll by line |
| `Space` / `b`, `PageDown` / `PageUp` | Scroll by page |
| `d` / `u` | Half page down / up |
| `g` / `G` | Start / end of the file |
| `h` / `l` | Scroll sideways |
| `/` `?` | Search forward / backward (regular expression) |
| `n` `N` | Next / previous match, continuing from where you are |
| `:120` | Go to line 120 (in hex view: byte offset 120) |
| `:0x1F00` | Go to a byte offset |
| `:50%` | Go to a percentage of the file |
| `:$` | End of the file |
| `x` | Switch to hex view and back |
| `q` | Leave the viewer |

Searching with `/text` and pressing `n` repeatedly continues from the last match, so jumping from result to result stays fast even in a huge file. A long scan shows its progress and any key cancels it. Matches are highlighted. The speed of a scan is limited by the disk and by the regular expression.

The viewer shows byte offsets and percentages instead of line numbers, has no syntax highlighting, and matches cannot span several lines.

## AI completion

In Insert mode press `Ctrl-N` to ask for a completion, `Ctrl-Y` to accept it and `Ctrl-E` (or any other key) to dismiss it. The request runs in the background, so the editor never freezes. If you move the cursor or edit the line meanwhile, the suggestion is discarded. Accepting inserts it as a single undo step.

Supported APIs: OpenAI and any OpenAI-compatible server (OpenRouter, Groq, Mistral, DeepSeek, Ollama, llama-server and others), Anthropic Claude and Google Gemini. Examples for `~/.kvi/config`:

```ini
# OpenAI
ai_provider=openai
ai_model=YOUR_MODEL_NAME

# Anthropic Claude
ai_provider=anthropic
ai_model=YOUR_MODEL_NAME

# Google Gemini
ai_provider=gemini
ai_model=YOUR_MODEL_NAME

# Any OpenAI-compatible server, local or remote
ai_url=http://127.0.0.1:8080/v1/chat/completions
```

The API key is read from the environment, never from the configuration file: `KVI_AI_KEY` (overrides everything), the variable named by `ai_key_env`, or `OPENAI_API_KEY`, `ANTHROPIC_API_KEY` or `GEMINI_API_KEY`. Export it before starting KVI.

`https` endpoints use the system `curl` (KVI contains no TLS code, which keeps the binary small); plain `http` endpoints, such as a local server, work without it. About 150 lines before and 50 lines after the cursor are sent to the endpoint you configured. Raise `ai_tokens` for models that think before answering.

### The free service preconfigured in Kyanite Linux

KVI itself has no default AI server. The Kyanite Linux root filesystem ships a `~/.kvi/config` that points to the project's completion service (see [kvi-ai](kvi-ai/README.md)), and its `.bashrc` exports the free public key:

```ini
ai_provider=openai
ai_url=https://kvi-ai.netlify.app/.netlify/functions/completion
ai_model=kvi-ai
ai_key_env=KVI_MASTERKEY
```

```sh
export KVI_MASTERKEY='KVI-FREE-AI'
```

Automatic suggestions are off there (`ai_auto=off`), so nothing is sent until you press `Ctrl-N`.

> **Privacy:** this service forwards chunks of your file to third-party AI providers, which may keep them or train on them. Do not request completions in files that contain credentials or other secrets. If you set `ai_url` to your own provider, nothing is sent to this service.

The free models are small; do not expect much from them.

### Automatic suggestions (gray text)

Besides the manual keys, KVI can suggest by itself, like most AI plugins. Set `ai_auto=on` (or use `:set ai_auto` for the current session). While you type in Insert mode and the cursor is at the end of a line, KVI waits until you have stopped typing for `ai_delay` seconds and then asks the API. The suggestion appears in **gray** after the cursor; if it has several lines, the extra lines are shown below. Press `Tab` or `Ctrl-Y` to accept it. Any other key dismisses it and the wait starts again.

`Ctrl-N`, `Ctrl-Y` and `Ctrl-E` keep working exactly as before, whatever `ai_auto` says. The automatic mode is only an extra.

| Option | Default | Meaning |
|---|---|---|
| `ai_auto` | `off` | Show automatic suggestions |
| `ai_delay` | `1.5` | Seconds without typing before a suggestion is requested (0.2 to 600) |
| `ai_min_interval` | `3` | Minimum seconds between two automatic requests, to limit API usage (0 to 3600) |

Automatic requests are skipped in binary and read-only buffers. Each request sends part of your file to the API and may cost money, so raise `ai_delay` and `ai_min_interval` if you want fewer requests. Configuration problems (for example a missing API key) are reported once, not on every pause.

## Recovery and backups

Everything KVI stores lives in `~/.kvi/` (or `$KVI_HOME/`), not next to your files:

```text
~/.kvi/config
~/.kvi/file_backups/recovery/    recovery data of unsaved work
~/.kvi/file_backups/backups/     previous versions of the files you saved
~/.kvi/file_backups/metadata/    which file each recovery belongs to
```

The only thing created beside your file is the short-lived temporary `.NAME.kvi-tmp-*` used for the atomic write.

- Saving is atomic, detects changes made by other programs and keeps the previous version in `backups/` (the newest 20 are kept, and older ones are only pruned after 7 days).
- Unsaved work is autosaved. When you open a file whose recovery matches the file on disk, the recovery is loaded into the buffer marked as modified, without touching the original; `u` returns to the text on disk.
- If the file has changed since, nothing is loaded and nothing is deleted. `:recover` shows the facts and asks before replacing anything, and `:recover` also lists the recoveries of files that are not open.
- `:q!` deletes the recovery data of the buffers you explicitly discard.

## Environment variables

| Variable | Meaning |
|---|---|
| `KVI_HOME` | Directory used instead of `~/.kvi` |
| `KVI_MAX_FILE_MB` | Overrides `max_file_mb` |
| `KVI_AI_KEY` | API key for AI completion |
| `OPENAI_API_KEY`, `ANTHROPIC_API_KEY`, `GEMINI_API_KEY` | Provider keys |

## Limits

- Editing is limited by memory (`max_file_mb`); bigger files are read-only in the viewer.
- Every undo step is a full copy of the buffer, so undo is shortened (and finally disabled, shown as `[no undo]`) for very large buffers.
- There is no LSP support.
- Files over `max_file_mb` cannot be edited, only viewed and searched.
