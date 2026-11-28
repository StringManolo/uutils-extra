use std::env;
use std::fs;
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::path::{Path, PathBuf};
use std::process;
use std::fmt::Write as FmtWrite;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNDO_LIMIT: usize = 100;

#[derive(Clone, Copy, PartialEq)]
enum Mode {
    Normal,
    Insert,
    Command,
}

#[derive(Clone, Copy)]
enum Key {
    Char(char),
    Enter,
    Escape,
    Backspace,
    Delete,
    Up,
    Down,
    Left,
    Right,
    Unknown,
}

struct Terminal {
    original: libc::termios,
    active: bool,
}

impl Terminal {
    fn new() -> io::Result<Self> {
        let fd = io::stdin().as_raw_fd();

        if unsafe { libc::isatty(fd) } != 1 {
            return Err(io::Error::new(
                io::ErrorKind::Other,
                "stdin is not a terminal",
            ));
        }

        let mut original: libc::termios = unsafe { std::mem::zeroed() };

        if unsafe { libc::tcgetattr(fd, &mut original) } != 0 {
            return Err(io::Error::last_os_error());
        }

        let mut raw = original;

        unsafe {
            libc::cfmakeraw(&mut raw);
        }

        raw.c_cc[libc::VMIN] = 1;
        raw.c_cc[libc::VTIME] = 0;

        if unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &raw) } != 0 {
            return Err(io::Error::last_os_error());
        }

        Ok(Self {
            original,
            active: true,
        })
    }

    fn restore(&mut self) {
        if self.active {
            unsafe {
                libc::tcsetattr(
                    io::stdin().as_raw_fd(),
                    libc::TCSAFLUSH,
                    &self.original,
                );
            }

            self.active = false;
        }
    }
}

impl Drop for Terminal {
    fn drop(&mut self) {
        self.restore();
    }
}

fn terminal_size() -> (usize, usize) {
    let mut size: libc::winsize = unsafe { std::mem::zeroed() };

    let result = unsafe {
        libc::ioctl(
            io::stdout().as_raw_fd(),
            libc::TIOCGWINSZ,
            &mut size,
        )
    };

    if result == 0 && size.ws_col > 0 && size.ws_row > 0 {
        (size.ws_col as usize, size.ws_row as usize)
    } else {
        (80, 24)
    }
}

fn write_terminal(data: &str) {
    let mut stdout = io::stdout();

    let _ = stdout.write_all(data.as_bytes());
    let _ = stdout.flush();
}

fn read_byte() -> io::Result<u8> {
    let mut byte = [0u8; 1];

    io::stdin().read_exact(&mut byte)?;

    Ok(byte[0])
}

fn read_byte_timeout(timeout_ms: i32) -> Option<u8> {
    let fd = io::stdin().as_raw_fd();

    let mut pfd = libc::pollfd {
        fd,
        events: libc::POLLIN,
        revents: 0,
    };

    let result = unsafe {
        libc::poll(&mut pfd, 1, timeout_ms)
    };

    if result > 0 && (pfd.revents & libc::POLLIN) != 0 {
        read_byte().ok()
    } else {
        None
    }
}

fn read_utf8(first: u8) -> char {
    if first < 0x80 {
        return first as char;
    }

    let count = if first & 0xE0 == 0xC0 {
        1
    } else if first & 0xF0 == 0xE0 {
        2
    } else if first & 0xF8 == 0xF0 {
        3
    } else {
        return '\u{FFFD}';
    };

    let mut bytes = vec![first];

    for _ in 0..count {
        match read_byte() {
            Ok(b) => bytes.push(b),
            Err(_) => return '\u{FFFD}',
        }
    }

    String::from_utf8_lossy(&bytes)
        .chars()
        .next()
        .unwrap_or('\u{FFFD}')
}

fn read_key() -> io::Result<Key> {
    let first = read_byte()?;

    match first {
        27 => {
            let second = match read_byte_timeout(35) {
                Some(b) => b,
                None => return Ok(Key::Escape),
            };

            if second != b'[' && second != b'O' {
                return Ok(Key::Escape);
            }

            let third = match read_byte_timeout(35) {
                Some(b) => b,
                None => return Ok(Key::Escape),
            };

            match third {
                b'A' => Ok(Key::Up),
                b'B' => Ok(Key::Down),
                b'C' => Ok(Key::Right),
                b'D' => Ok(Key::Left),

                b'3' => {
                    let _ = read_byte_timeout(35);
                    Ok(Key::Delete)
                }

                _ => Ok(Key::Unknown),
            }
        }

        b'\r' | b'\n' => Ok(Key::Enter),
        8 | 127 => Ok(Key::Backspace),

        0x00..=0x1F => {
            Ok(Key::Char((first + b'@') as char))
        }

        _ => Ok(Key::Char(read_utf8(first))),
    }
}

fn empty_buffer() -> Vec<Vec<char>> {
    vec![Vec::new()]
}

fn load_file(path: &Path) -> io::Result<Vec<Vec<char>>> {
    let content = fs::read_to_string(path)?;

    let mut lines: Vec<Vec<char>> = content
        .split('\n')
        .map(|line| {
            let line = line.strip_suffix('\r').unwrap_or(line);
            line.chars().collect()
        })
        .collect();

    if content.ends_with('\n') && lines.len() > 1 {
        lines.pop();
    }

    if lines.is_empty() {
        lines.push(Vec::new());
    }

    Ok(lines)
}

fn buffer_to_string(lines: &[Vec<char>]) -> String {
    let mut output = String::new();

    for (index, line) in lines.iter().enumerate() {
        for ch in line {
            output.push(*ch);
        }

        if index + 1 < lines.len() {
            output.push('\n');
        }
    }

    output.push('\n');
    output
}

struct Editor {
    lines: Vec<Vec<char>>,
    x: usize,
    y: usize,

    row_offset: usize,
    col_offset: usize,

    mode: Mode,
    filename: Option<PathBuf>,

    dirty: bool,
    running: bool,

    status: String,
    command: String,
    search: String,

    pending: Option<char>,
    yank: Vec<Vec<char>>,

    undo: Vec<Vec<Vec<char>>>,
    number: bool,
}

impl Editor {
    fn new(filename: Option<PathBuf>) -> Self {
        let (lines, status) = match &filename {
            Some(path) => {
                if path.exists() {
                    match load_file(path) {
                        Ok(lines) => (lines, format!("Opened {}", path.display())),
                        Err(e) => (
                            empty_buffer(),
                            format!("Cannot open {}: {}", path.display(), e),
                        ),
                    }
                } else {
                    (
                        empty_buffer(),
                        format!("New file: {}", path.display()),
                    )
                }
            }

            None => (empty_buffer(), "New buffer".into()),
        };

        Self {
            lines,
            x: 0,
            y: 0,

            row_offset: 0,
            col_offset: 0,

            mode: Mode::Normal,
            filename,

            dirty: false,
            running: true,

            status,
            command: String::new(),
            search: String::new(),

            pending: None,
            yank: Vec::new(),

            undo: Vec::new(),
            number: true,
        }
    }

    fn current_line_len(&self) -> usize {
        self.lines
            .get(self.y)
            .map(|line| line.len())
            .unwrap_or(0)
    }

    fn clamp_cursor(&mut self) {
        if self.lines.is_empty() {
            self.lines.push(Vec::new());
        }

        self.y = self.y.min(self.lines.len() - 1);
        self.x = self.x.min(self.current_line_len());

        if self.mode == Mode::Normal && self.x > 0 {
            self.x = self.x.min(self.current_line_len().saturating_sub(1));
        }
    }

    fn save_undo(&mut self) {
        self.undo.push(self.lines.clone());

        if self.undo.len() > UNDO_LIMIT {
            self.undo.remove(0);
        }
    }

    fn changed(&mut self) {
        self.dirty = true;
    }

    fn insert_char(&mut self, ch: char) {
        self.save_undo();

        if self.lines.is_empty() {
            self.lines.push(Vec::new());
        }

        let line = &mut self.lines[self.y];

        self.x = self.x.min(line.len());
        line.insert(self.x, ch);

        self.x += 1;
        self.changed();
    }

    fn insert_newline(&mut self) {
        self.save_undo();

        let remaining = self.lines[self.y].split_off(self.x);

        self.y += 1;
        self.x = 0;

        self.lines.insert(self.y, remaining);

        self.changed();
    }

    fn backspace(&mut self) {
        if self.x > 0 {
            self.save_undo();

            self.x -= 1;
            self.lines[self.y].remove(self.x);

            self.changed();
        } else if self.y > 0 {
            self.save_undo();

            let current = self.lines.remove(self.y);
            self.y -= 1;

            self.x = self.lines[self.y].len();

            self.lines[self.y].extend(current);

            self.changed();
        }
    }

    fn delete_char(&mut self) {
        if self.x < self.current_line_len() {
            self.save_undo();

            self.lines[self.y].remove(self.x);
            self.changed();
        } else if self.y + 1 < self.lines.len() {
            self.save_undo();

            let next = self.lines.remove(self.y + 1);
            self.lines[self.y].extend(next);

            self.changed();
        }

        self.clamp_cursor();
    }

    fn delete_line(&mut self) {
        self.save_undo();

        self.yank = vec![self.lines[self.y].clone()];

        if self.lines.len() > 1 {
            self.lines.remove(self.y);
        } else {
            self.lines[0].clear();
        }

        self.x = 0;
        self.clamp_cursor();

        self.changed();
    }

    fn delete_to_end(&mut self) {
        if self.x >= self.current_line_len() {
            return;
        }

        self.save_undo();

        self.yank = vec![
            self.lines[self.y][self.x..].to_vec()
        ];

        self.lines[self.y].truncate(self.x);

        self.changed();
    }

    fn paste_after(&mut self) {
        if self.yank.is_empty() {
            return;
        }

        self.save_undo();

        let insert_at = (self.y + 1).min(self.lines.len());

        for (index, line) in self.yank.clone().into_iter().enumerate() {
            self.lines.insert(insert_at + index, line);
        }

        self.y = insert_at;
        self.x = 0;

        self.changed();
    }

    fn paste_before(&mut self) {
        if self.yank.is_empty() {
            return;
        }

        self.save_undo();

        let insert_at = self.y;

        for (index, line) in self.yank.clone().into_iter().enumerate() {
            self.lines.insert(insert_at + index, line);
        }

        self.y = insert_at;
        self.x = 0;

        self.changed();
    }

    fn undo(&mut self) {
        if let Some(previous) = self.undo.pop() {
            self.lines = previous;
            self.clamp_cursor();
            self.dirty = true;
            self.status = "Undo".into();
        } else {
            self.status = "Nothing to undo".into();
        }
    }

    fn move_left(&mut self) {
        if self.x > 0 {
            self.x -= 1;
        }
    }

    fn move_right(&mut self) {
        let len = self.current_line_len();

        if self.x + 1 < len {
            self.x += 1;
        }
    }

    fn move_up(&mut self) {
        if self.y > 0 {
            self.y -= 1;
            self.clamp_cursor();
        }
    }

    fn move_down(&mut self) {
        if self.y + 1 < self.lines.len() {
            self.y += 1;
            self.clamp_cursor();
        }
    }

    fn line_start(&mut self) {
        self.x = 0;
    }

    fn first_nonblank(&mut self) {
        self.x = self.lines[self.y]
            .iter()
            .position(|c| !c.is_whitespace())
            .unwrap_or(0);
    }

    fn line_end(&mut self) {
        self.x = self.current_line_len().saturating_sub(1);
    }

    fn word_forward(&mut self) {
        let mut y = self.y;
        let mut x = self.x;

        loop {
            let line = &self.lines[y];

            while x < line.len() && !line[x].is_alphanumeric() && line[x] != '_' {
                x += 1;
            }

            while x < line.len() && (line[x].is_alphanumeric() || line[x] == '_') {
                x += 1;
            }

            if x < line.len() {
                break;
            }

            if y + 1 >= self.lines.len() {
                x = line.len().saturating_sub(1);
                break;
            }

            y += 1;
            x = 0;
        }

        self.y = y;
        self.x = x.min(self.lines[y].len().saturating_sub(1));
    }

    fn word_backward(&mut self) {
        if self.x == 0 && self.y == 0 {
            return;
        }

        if self.x == 0 {
            self.y -= 1;
            self.x = self.current_line_len().saturating_sub(1);
        } else {
            self.x -= 1;
        }

        loop {
            let line = &self.lines[self.y];

            while self.x > 0
                && !line[self.x].is_alphanumeric()
                && line[self.x] != '_'
            {
                self.x -= 1;
            }

            while self.x > 0
                && (line[self.x - 1].is_alphanumeric() || line[self.x - 1] == '_')
            {
                self.x -= 1;
            }

            if self.x > 0 || self.y == 0 {
                break;
            }

            self.y -= 1;
            self.x = self.current_line_len().saturating_sub(1);
        }
    }

    fn open_line_below(&mut self) {
        self.save_undo();

        self.y += 1;
        self.x = 0;

        self.lines.insert(self.y, Vec::new());

        self.mode = Mode::Insert;
        self.changed();
    }

    fn open_line_above(&mut self) {
        self.save_undo();

        self.lines.insert(self.y, Vec::new());

        self.x = 0;
        self.mode = Mode::Insert;

        self.changed();
    }

    fn insert_at_end(&mut self) {
        self.x = self.current_line_len();
        self.mode = Mode::Insert;
    }

    fn insert_at_start(&mut self) {
        self.first_nonblank();
        self.mode = Mode::Insert;
    }

    fn replace_char(&mut self, ch: char) {
        if self.x >= self.current_line_len() {
            return;
        }

        self.save_undo();
        self.lines[self.y][self.x] = ch;
        self.changed();
    }

    fn find_next(&mut self, reverse: bool) {
        if self.search.is_empty() {
            return;
        }

        let needle: Vec<char> = self.search.chars().collect();

        if needle.is_empty() {
            return;
        }

        let total = self.lines.len();

        for step in 0..total {
            let index = if reverse {
                (self.y + total - 1 - step) % total
            } else {
                (self.y + step + 1) % total
            };

            let line = &self.lines[index];

            if needle.len() > line.len() {
                continue;
            }

            let found = if reverse {
                (0..=line.len() - needle.len())
                    .rev()
                    .find(|&x| line[x..x + needle.len()] == needle)
            } else {
                (0..=line.len() - needle.len())
                    .find(|&x| line[x..x + needle.len()] == needle)
            };

            if let Some(x) = found {
                self.y = index;
                self.x = x;
                self.status = format!("Search: {}", self.search);
                return;
            }
        }

        self.status = format!("Pattern not found: {}", self.search);
    }

    fn save_file(&mut self, alternate: Option<&str>) {
        let path = match alternate {
            Some(name) if !name.is_empty() => PathBuf::from(name),
            _ => match &self.filename {
                Some(path) => path.clone(),
                None => {
                    self.status = "No file name. Use :w filename".into();
                    return;
                }
            },
        };

        let content = buffer_to_string(&self.lines);

        match fs::write(&path, content) {
            Ok(()) => {
                self.filename = Some(path.clone());
                self.dirty = false;
                self.status = format!("\"{}\" written", path.display());
            }

            Err(e) => {
                self.status = format!("Write error: {}", e);
            }
        }
    }

    fn execute_command(&mut self, command: &str) {
        let command = command.trim();

        if command.is_empty() {
            return;
        }

        let mut parts = command.split_whitespace();
        let cmd = parts.next().unwrap_or("");

        match cmd {
            "w" | "write" => {
                self.save_file(parts.next());
            }

            "wq" | "x" | "xit" => {
                self.save_file(parts.next());

                if !self.dirty {
                    self.running = false;
                }
            }

            "q" | "quit" => {
                if self.dirty {
                    self.status = "No write since last change (add ! to override)".into();
                } else {
                    self.running = false;
                }
            }

            "q!" | "quit!" => {
                self.running = false;
            }

            "wq!" | "x!" => {
                self.save_file(parts.next());

                if !self.dirty {
                    self.running = false;
                }
            }

            "e" | "edit" => {
                if self.dirty {
                    self.status = "No write since last change".into();
                    return;
                }

                if let Some(name) = parts.next() {
                    let path = PathBuf::from(name);

                    match load_file(&path) {
                        Ok(lines) => {
                            self.lines = lines;
                            self.filename = Some(path);
                            self.x = 0;
                            self.y = 0;
                            self.undo.clear();
                            self.dirty = false;
                            self.status = "File loaded".into();
                        }

                        Err(e) => {
                            self.status = format!("Edit error: {}", e);
                        }
                    }
                } else {
                    self.status = "Usage: :e filename".into();
                }
            }

            "set" => {
                match parts.next().unwrap_or("") {
                    "number" | "nu" => {
                        self.number = true;
                        self.status = "Line numbers enabled".into();
                    }

                    "nonumber" | "nonu" => {
                        self.number = false;
                        self.status = "Line numbers disabled".into();
                    }

                    _ => self.status = "Supported: set number, set nonumber".into(),
                }
            }

            "w!" => {
                self.save_file(parts.next());
            }

            _ if cmd.ends_with('!') && cmd.starts_with('q') => {
                self.running = false;
            }

            _ => {
                self.status = format!("Not an editor command: {}", cmd);
            }
        }
    }

    fn read_prompt(&mut self, prefix: &str) -> String {
        self.command.clear();
        self.mode = Mode::Command;

        loop {
            self.render_with_prompt(prefix);

            match read_key() {
                Ok(Key::Escape) => {
                    self.command.clear();
                    self.mode = Mode::Normal;
                    return String::new();
                }

                Ok(Key::Enter) => {
                    let result = self.command.clone();
                    self.mode = Mode::Normal;
                    self.command.clear();
                    return result;
                }

                Ok(Key::Backspace) => {
                    self.command.pop();
                }

                Ok(Key::Char(ch)) => {
                    if !ch.is_control() {
                        self.command.push(ch);
                    }
                }

                _ => {}
            }
        }
    }

    fn render_with_prompt(&self, prefix: &str) {
        let (width, height) = terminal_size();

        let mut output = String::new();

        output.push_str("\x1b[?25l");
        output.push_str("\x1b[H");

        output.push_str("\x1b[2K");
        output.push_str(prefix);
        output.push_str(&self.command);

        let _ = write!(
            output,
            "\x1b[{};{}H",
            height,
            (prefix.chars().count() + self.command.chars().count() + 1)
                .min(width)
                .max(1)
        );

        output.push_str("\x1b[?25h");

        write_terminal(&output);
    }

    fn render(&mut self) {
        let (width, height) = terminal_size();

        let content_height = height.saturating_sub(2).max(1);
        let number_width = if self.number {
            self.lines.len().to_string().len() + 2
        } else {
            0
        };

        let text_width = width.saturating_sub(number_width).max(1);

        if self.y < self.row_offset {
            self.row_offset = self.y;
        }

        if self.y >= self.row_offset + content_height {
            self.row_offset = self.y - content_height + 1;
        }

        if self.x < self.col_offset {
            self.col_offset = self.x;
        }

        if self.x >= self.col_offset + text_width {
            self.col_offset = self.x - text_width + 1;
        }

        let mut output = String::new();

        output.push_str("\x1b[?25l");
        output.push_str("\x1b[H");
        output.push_str("\x1b[2J");

        for screen_row in 0..content_height {
            let line_index = self.row_offset + screen_row;

            if line_index < self.lines.len() {
                if self.number {
                    if line_index == self.y {
                        output.push_str("\x1b[36m");
                    } else {
                        output.push_str("\x1b[90m");
                    }

                    let _ = write!(
                        output,
                        "{:>width$} ",
                        line_index + 1,
                        width = number_width.saturating_sub(1)
                    );

                    output.push_str("\x1b[0m");
                }

                let line = &self.lines[line_index];

                for ch in line.iter().skip(self.col_offset).take(text_width) {
                    if *ch == '\t' {
                        output.push_str("    ");
                    } else if ch.is_control() {
                        output.push(' ');
                    } else {
                        output.push(*ch);
                    }
                }
            } else {
                output.push_str("\x1b[90m~\x1b[0m");
            }

            output.push_str("\x1b[K");

            if screen_row + 1 < content_height {
                output.push_str("\r\n");
            }
        }

        // Status bar.
        output.push_str("\r\n\x1b[7m");

        let mode = match self.mode {
            Mode::Normal => "NORMAL",
            Mode::Insert => "INSERT",
            Mode::Command => "COMMAND",
        };

        let filename = self.filename
            .as_ref()
            .map(|p| p.display().to_string())
            .unwrap_or_else(|| "[No Name]".into());

        let modified = if self.dirty { " [+]" } else { "" };

        let status = format!(
            " {}{}{} | {} | {}:{} ",
            filename,
            modified,
            "",
            mode,
            self.y + 1,
            self.x + 1
        );

        output.push_str(&status);

        let remaining = width.saturating_sub(status.chars().count());

        for _ in 0..remaining {
            output.push(' ');
        }

        output.push_str("\x1b[0m");

        // Message line.
        output.push_str("\r\n\x1b[2K");

        if !self.status.is_empty() {
            output.push_str(&self.status);
        } else {
            output.push_str(
                "kvi | i: insert | Esc: normal | :w save | :q quit | :help",
            );
        }

        // Cursor.
        let cursor_row = self.y.saturating_sub(self.row_offset) + 1;
        let cursor_col = number_width
            + self.x.saturating_sub(self.col_offset)
            + 1;

        let cursor_row = cursor_row.min(content_height);
        let cursor_col = cursor_col.min(width.max(1));

        let _ = write!(
            output,
            "\x1b[{};{}H",
            cursor_row,
            cursor_col
        );

        output.push_str("\x1b[?25h");

        write_terminal(&output);
    }

    fn insert_mode(&mut self) {
        self.mode = Mode::Insert;
        self.status = "-- INSERT --".into();
    }

    fn normal_mode(&mut self) {
        self.mode = Mode::Normal;
        self.clamp_cursor();
        self.status.clear();
    }

    fn handle_insert(&mut self, key: Key) {
        match key {
            Key::Escape => {
                self.normal_mode();
            }

            Key::Enter => {
                self.insert_newline();
            }

            Key::Backspace => {
                self.backspace();
            }

            Key::Delete => {
                self.delete_char();
            }

            Key::Left => self.move_left(),
            Key::Right => {
                if self.x < self.current_line_len() {
                    self.x += 1;
                }
            }
            Key::Up => self.move_up(),
            Key::Down => self.move_down(),

            Key::Char('\t') => {
                for _ in 0..4 {
                    self.insert_char(' ');
                }
            }

            Key::Char(ch) if !ch.is_control() => {
                self.insert_char(ch);
            }

            _ => {}
        }
    }

    fn handle_normal(&mut self, key: Key) {
        if let Some(pending) = self.pending.take() {
            match (pending, key) {
                ('d', Key::Char('d')) => self.delete_line(),

                ('y', Key::Char('y')) => {
                    self.yank = vec![self.lines[self.y].clone()];
                    self.status = "Line yanked".into();
                }

                ('g', Key::Char('g')) => {
                    self.y = 0;
                    self.x = 0;
                }

                ('r', Key::Char(ch)) if !ch.is_control() => {
                    self.replace_char(ch);
                }

                _ => {
                    self.status = "Unknown command".into();
                }
            }

            return;
        }

        match key {
            Key::Up | Key::Char('k') => self.move_up(),
            Key::Down | Key::Char('j') => self.move_down(),
            Key::Left | Key::Char('h') => self.move_left(),
            Key::Right | Key::Char('l') => self.move_right(),

            Key::Char('0') => self.line_start(),
            Key::Char('^') => self.first_nonblank(),
            Key::Char('$') => self.line_end(),

            Key::Char('w') => self.word_forward(),
            Key::Char('b') => self.word_backward(),

            Key::Char('i') => self.insert_mode(),

            Key::Char('a') => {
                if self.x < self.current_line_len() {
                    self.x += 1;
                }

                self.insert_mode();
            }

            Key::Char('A') => self.insert_at_end(),
            Key::Char('I') => self.insert_at_start(),

            Key::Char('o') => self.open_line_below(),
            Key::Char('O') => self.open_line_above(),

            Key::Char('x') => self.delete_char(),
            Key::Char('D') => self.delete_to_end(),

            Key::Char('C') => {
                self.delete_to_end();
                self.insert_mode();
            }

            Key::Char('d') => self.pending = Some('d'),
            Key::Char('y') => self.pending = Some('y'),
            Key::Char('g') => self.pending = Some('g'),
            Key::Char('r') => self.pending = Some('r'),

            Key::Char('p') => self.paste_after(),
            Key::Char('P') => self.paste_before(),

            Key::Char('u') => self.undo(),

            Key::Char('G') => {
                self.y = self.lines.len().saturating_sub(1);
                self.clamp_cursor();
            }

            Key::Char('n') => self.find_next(false),
            Key::Char('N') => self.find_next(true),

            Key::Char('/') => {
                let pattern = self.read_prompt("/");
                if !pattern.is_empty() {
                    self.search = pattern;
                    self.find_next(false);
                }
            }

            Key::Char(':') => {
                let command = self.read_prompt(":");
                self.execute_command(&command);
            }

            Key::Char('J') => {
                if self.y + 1 < self.lines.len() {
                    self.save_undo();

                    let next = self.lines.remove(self.y + 1);

                    if !self.lines[self.y].is_empty() && !next.is_empty() {
                        self.lines[self.y].push(' ');
                    }

                    self.lines[self.y].extend(next);
                    self.changed();
                }
            }

            Key::Char('~') => {
                if self.x < self.current_line_len() {
                    self.save_undo();

                    let ch = &mut self.lines[self.y][self.x];

                    if ch.is_lowercase() {
                        *ch = ch.to_uppercase().next().unwrap_or(*ch);
                    } else {
                        *ch = ch.to_lowercase().next().unwrap_or(*ch);
                    }

                    self.changed();
                    self.move_right();
                }
            }

            Key::Char(' ') => self.move_right(),

            Key::Char('q') => {
                self.status = "Use :q to quit".into();
            }

            // Duplicated? Key::Char('h') => self.move_left(),

            Key::Char('v') => {
                self.status = "Visual mode is not implemented".into();
            }

            Key::Char('s') => {
                self.delete_char();
                self.insert_mode();
            }

            Key::Char('S') => {
                self.save_undo();
                self.lines[self.y].clear();
                self.x = 0;
                self.changed();
                self.insert_mode();
            }

            Key::Char('c') => {
                self.status = "Use C to change to end of line".into();
            }

            Key::Char('H') => {
                self.y = self.row_offset;
                self.clamp_cursor();
            }

            Key::Char('M') => {
                let (_, height) = terminal_size();
                self.y = (self.row_offset + height / 2)
                    .min(self.lines.len() - 1);
                self.clamp_cursor();
            }

            Key::Char('L') => {
                let (_, height) = terminal_size();
                self.y = (self.row_offset + height.saturating_sub(3))
                    .min(self.lines.len() - 1);
                self.clamp_cursor();
            }

            Key::Char('0'..='9') => {}

            Key::Escape => {
                self.pending = None;
                self.status.clear();
            }

            _ => {}
        }
    }

    fn handle_key(&mut self, key: Key) {
        match self.mode {
            Mode::Normal => self.handle_normal(key),
            Mode::Insert => self.handle_insert(key),
            Mode::Command => {}
        }
    }
}

fn print_help() {
    println!(
        "kvi {}

A lightweight vi-style terminal editor.

Usage:
  kvi [FILE]
  kvi [+LINE] [FILE]

Normal mode:
  h j k l       Move cursor
  Arrow keys    Move cursor
  w             Next word
  b             Previous word
  0             Start of line
  ^             First non-blank character
  $             End of line
  gg            First line
  G             Last line
  i             Insert before cursor
  a             Insert after cursor
  I             Insert at first non-blank
  A             Insert at end of line
  o             Open line below
  O             Open line above
  x             Delete character
  dd            Delete line
  D             Delete to end of line
  yy            Yank line
  p             Paste below
  P             Paste above
  u             Undo
  r             Replace character
  J             Join lines
  ~             Toggle character case
  /pattern      Search
  n / N         Next / previous search result
  :             Command mode

Insert mode:
  Esc           Return to normal mode
  Enter         New line
  Backspace     Delete previous character
  Arrow keys    Move cursor

Commands:
  :w            Save
  :w FILE       Save as
  :q            Quit
  :q!           Quit without saving
  :wq           Save and quit
  :e FILE       Open file
  :set number   Show line numbers
  :set nonumber Hide line numbers
  :help         Display this help

Other:
  Ctrl+S        Save
  Ctrl+Q        Quit (asks if modified)
  Ctrl+C        Quit (asks if modified)",
        VERSION
    );
}

fn parse_filename() -> (Option<PathBuf>, usize) {
    let mut filename = None;
    let mut line = 1usize;

    for arg in env::args().skip(1) {
        if arg == "--help" || arg == "-h" {
            print_help();
            process::exit(0);
        }

        if arg == "--version" || arg == "-V" {
            println!("kvi {}", VERSION);
            process::exit(0);
        }

        if let Some(number) = arg.strip_prefix('+') {
            if let Ok(n) = number.parse::<usize>() {
                line = n.max(1);
                continue;
            }
        }

        if arg.starts_with('-') {
            eprintln!("kvi: unknown option: {}", arg);
            process::exit(2);
        }

        if filename.is_some() {
            eprintln!("kvi: only one file can be opened");
            process::exit(2);
        }

        filename = Some(PathBuf::from(arg));
    }

    (filename, line)
}

fn run() -> io::Result<()> {
    let (filename, start_line) = parse_filename();

    let mut editor = Editor::new(filename);

    editor.y = (start_line - 1).min(editor.lines.len() - 1);
    editor.clamp_cursor();

    let mut terminal = Terminal::new()?;

    write_terminal("\x1b[?1049h\x1b[?25l");

    while editor.running {
        editor.render();

        let key = match read_key() {
            Ok(key) => key,
            Err(e) => {
                editor.status = format!("Input error: {}", e);
                break;
            }
        };

        match key {
            Key::Char('S') if editor.mode == Mode::Normal => {
                editor.save_file(None);
            }

            Key::Char('Q') if editor.mode == Mode::Normal => {
                if editor.dirty {
                    editor.status = "Unsaved changes! Use :q! to discard".into();
                } else {
                    editor.running = false;
                }
            }

            Key::Char('C') if editor.mode == Mode::Normal => {
                if editor.dirty {
                    editor.status = "Unsaved changes! Use :q! to discard".into();
                } else {
                    editor.running = false;
                }
            }

            Key::Char('S') if editor.mode == Mode::Insert => {
                editor.insert_char('S');
            }

            Key::Char('Q') if editor.mode == Mode::Insert => {
                editor.insert_char('Q');
            }

            Key::Char('C') if editor.mode == Mode::Insert => {
                editor.insert_char('C');
            }

            _ => editor.handle_key(key),
        }
    }

    terminal.restore();

    write_terminal("\x1b[?25h\x1b[?1049l");

    println!();

    Ok(())
}

pub fn main() {
    if let Err(e) = run() {
        eprintln!("kvi: {}", e);
        process::exit(1);
    }
}
