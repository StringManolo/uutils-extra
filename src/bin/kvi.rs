// KVI - small, standalone vi-style terminal editor for uutils-extra.

use portable_atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering};
use regex::Regex;
use std::env;
use std::ffi::OsString;
use std::fmt::Write as FmtWrite;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNDO_LIMIT: usize = 200;
const RECOVERY_MAGIC: &[u8] = b"KVI-RECOVERY-2\n";
const AUTOSAVE_EVERY: u64 = 5;
const AUTOSAVE_IDLE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
  Normal,
  Insert,
  Command,
  Visual,
  VisualLine,
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Eol {
  Lf,
  Crlf,
}
impl Eol {
  fn bytes(self) -> &'static str {
    match self {
      Self::Lf => "\n",
      Self::Crlf => "\r\n",
    }
  }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
  Char(char),
  Ctrl(char),
  Enter,
  Escape,
  Backspace,
  Delete,
  Insert,
  Up,
  Down,
  Left,
  Right,
  Home,
  End,
  PageUp,
  PageDown,
  Unknown,
  Paste,
  Mouse {
    button: u16,
    x: usize,
    y: usize,
    release: bool,
    wheel: i8,
  },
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
      out("\x1b[?2004l\x1b[?1000l\x1b[?1006l\x1b[0m\x1b[?25h\x1b[?1049l");
    }
  }
}
impl Drop for Terminal {
  fn drop(&mut self) {
    self.restore();
  }
}

fn terminal_size() -> (usize, usize) {
  let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
  if unsafe { libc::ioctl(io::stdout().as_raw_fd(), libc::TIOCGWINSZ, &mut ws) }
    == 0
    && ws.ws_col > 0
    && ws.ws_row > 0
  {
    (ws.ws_col as usize, ws.ws_row as usize)
  } else {
    (87, 24)
  }
}
fn out(s: &str) {
  let mut o = io::stdout();
  let _ = o.write_all(s.as_bytes());
  let _ = o.flush();
}

// ---- Input layer ---------------------------------------------------------------
// All terminal input goes through our own byte queue, filled with libc::read.
// The previous code read through io::stdin(), which Rust buffers internally: bytes could sit in
// that buffer while poll() on the fd said "nothing to read". That broke ESC timeouts, fast mouse
// events and pasted text. Sequences may now arrive split across several reads.
thread_local! {
    static INBUF: std::cell::RefCell<std::collections::VecDeque<u8>> = std::cell::RefCell::new(std::collections::VecDeque::new());
    static PASTE: std::cell::RefCell<String> = std::cell::RefCell::new(String::new());
}
fn take_paste() -> String {
  PASTE.with(|p| std::mem::take(&mut *p.borrow_mut()))
}
fn buffered_byte() -> Option<u8> {
  INBUF.with(|q| q.borrow_mut().pop_front())
}
fn unread_byte(b: u8) {
  INBUF.with(|q| q.borrow_mut().push_front(b));
}
fn fill_input(ms: i32) -> io::Result<bool> {
  let mut p = libc::pollfd {
    fd: libc::STDIN_FILENO,
    events: libc::POLLIN,
    revents: 0,
  };
  let n = unsafe { libc::poll(&mut p, 1, ms) };
  if n < 0 {
    let e = io::Error::last_os_error();
    return if e.kind() == io::ErrorKind::Interrupted {
      Ok(false)
    } else {
      Err(e)
    };
  }
  if n == 0 || (p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) == 0
  {
    return Ok(false);
  }
  let mut buf = [0u8; 4096];
  let r = unsafe {
    libc::read(
      libc::STDIN_FILENO,
      buf.as_mut_ptr() as *mut libc::c_void,
      buf.len(),
    )
  };
  if r < 0 {
    let e = io::Error::last_os_error();
    return if matches!(
      e.kind(),
      io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock
    ) {
      Ok(false)
    } else {
      Err(e)
    };
  }
  if r == 0 {
    return Err(io::Error::new(
      io::ErrorKind::UnexpectedEof,
      "terminal closed",
    ));
  }
  INBUF.with(|q| q.borrow_mut().extend(buf[..r as usize].iter().copied()));
  Ok(true)
}
fn next_byte(ms: i32) -> io::Result<Option<u8>> {
  if let Some(b) = buffered_byte() {
    return Ok(Some(b));
  }
  if fill_input(ms)? {
    Ok(buffered_byte())
  } else {
    Ok(None)
  }
}
fn read_byte() -> io::Result<u8> {
  loop {
    if let Some(b) = next_byte(-1)? {
      return Ok(b);
    }
  }
}
fn byte_timeout(ms: i32) -> Option<u8> {
  next_byte(ms).ok().flatten()
}
// True when another key is already waiting (typed ahead, key repeat, mouse wheel burst).
fn input_pending() -> bool {
  INBUF.with(|q| !q.borrow().is_empty()) || fill_input(0).unwrap_or(false)
}
fn wait_for_input(ms: i32) -> io::Result<bool> {
  if INBUF.with(|q| !q.borrow().is_empty()) {
    return Ok(true);
  }
  fill_input(ms)
}
fn read_char(first: u8) -> char {
  if first < 0x80 {
    return first as char;
  }
  let n = if first & 0xe0 == 0xc0 {
    1
  } else if first & 0xf0 == 0xe0 {
    2
  } else if first & 0xf8 == 0xf0 {
    3
  } else {
    return '\u{fffd}';
  };
  let mut v = vec![first];
  for _ in 0..n {
    match byte_timeout(200) {
      Some(b) => v.push(b),
      None => return '\u{fffd}',
    }
  }
  String::from_utf8_lossy(&v)
    .chars()
    .next()
    .unwrap_or('\u{fffd}')
}
fn mouse_key(cb: u16, x: usize, y: usize, release: bool) -> Key {
  if cb & 32 != 0 {
    return Key::Unknown;
  } // motion/drag reports are ignored
  let wheel: i8 = if cb & 64 != 0 {
    if cb & 1 == 0 {
      -1
    } else {
      1
    }
  } else {
    0
  };
  Key::Mouse {
    button: cb,
    x,
    y,
    release,
    wheel,
  }
}
fn read_paste() -> io::Result<Key> {
  const END: &[u8] = b"\x1b[201~";
  let mut data: Vec<u8> = Vec::new();
  loop {
    match next_byte(2000)? {
      Some(b) => {
        data.push(b);
        if data.ends_with(END) {
          data.truncate(data.len() - END.len());
          break;
        }
      }
      None => break, // terminal went silent: keep what arrived
    }
  }
  let text = String::from_utf8_lossy(&data)
    .replace("\r\n", "\n")
    .replace('\r', "\n");
  PASTE.with(|p| *p.borrow_mut() = text);
  Ok(Key::Paste)
}
fn read_csi() -> io::Result<Key> {
  let mut seq: Vec<u8> = Vec::new();
  loop {
    let Some(b) = byte_timeout(100) else {
      return Ok(Key::Unknown);
    }; // incomplete sequence
    seq.push(b);
    if (0x40..=0x7e).contains(&b) {
      break;
    }
    if seq.len() > 64 {
      return Ok(Key::Unknown);
    }
  }
  let last = *seq.last().unwrap();
  if seq.len() == 1 && last == b'M' {
    // legacy X10 mouse: ESC [ M cb cx cy
    let mut raw = [0u8; 3];
    for slot in raw.iter_mut() {
      match byte_timeout(100) {
        Some(b) => *slot = b,
        None => return Ok(Key::Unknown),
      }
    }
    let cb = raw[0].saturating_sub(32) as u16;
    let x = (raw[1].saturating_sub(32) as usize).saturating_sub(1);
    let y = (raw[2].saturating_sub(32) as usize).saturating_sub(1);
    return Ok(mouse_key(cb, x, y, cb & 3 == 3 && cb & 64 == 0));
  }
  if seq.first() == Some(&b'<') {
    // SGR 1006 mouse: ESC [ < b ; x ; y (M|m)
    let body = String::from_utf8_lossy(&seq[1..seq.len() - 1]).into_owned();
    let mut p = body.split(';');
    if let (Some(a), Some(b), Some(c)) = (p.next(), p.next(), p.next()) {
      if let (Ok(cb), Ok(x), Ok(y)) =
        (a.parse::<u16>(), b.parse::<usize>(), c.parse::<usize>())
      {
        return Ok(mouse_key(
          cb,
          x.saturating_sub(1),
          y.saturating_sub(1),
          last == b'm',
        ));
      }
    }
    return Ok(Key::Unknown);
  }
  let params = String::from_utf8_lossy(&seq[..seq.len() - 1]).into_owned();
  if last == b'~' && params == "200" {
    return read_paste();
  }
  let first = params.split(';').next().unwrap_or("");
  Ok(match last {
    b'A' => Key::Up,
    b'B' => Key::Down,
    b'C' => Key::Right,
    b'D' => Key::Left,
    b'H' => Key::Home,
    b'F' => Key::End,
    b'~' => match first {
      "1" | "7" => Key::Home,
      "2" => Key::Insert,
      "3" => Key::Delete,
      "4" | "8" => Key::End,
      "5" => Key::PageUp,
      "6" => Key::PageDown,
      _ => Key::Unknown,
    },
    _ => Key::Unknown,
  })
}
fn read_key() -> io::Result<Key> {
  let b = read_byte()?;
  Ok(match b {
    27 => match byte_timeout(50) {
      None => Key::Escape,
      Some(b'[') => read_csi()?,
      Some(b'O') => match byte_timeout(50) {
        Some(b'A') => Key::Up,
        Some(b'B') => Key::Down,
        Some(b'C') => Key::Right,
        Some(b'D') => Key::Left,
        Some(b'H') => Key::Home,
        Some(b'F') => Key::End,
        _ => Key::Unknown,
      },
      Some(other) => {
        unread_byte(other);
        Key::Escape
      } // Esc followed quickly by a key: keep both
    },
    b'\r' | b'\n' => Key::Enter,
    9 => Key::Char('\t'),
    8 | 127 => Key::Backspace,
    1..=26 => Key::Ctrl((b + b'@') as char),
    0 => Key::Ctrl('@'),
    _ => Key::Char(read_char(b)),
  })
}

// ---- Theme: habamax-like, single built-in palette (xterm-256 so it works everywhere) ----
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Hl {
  Text,
  Comment,
  Str,
  Keyword,
  Type,
  Ident,
  Const,
}
// Text style of a run of cells in the renderer.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Sty {
  Plain(Hl),
  Sel,
  Hit,
}
const BASE: &str = "\x1b[0m\x1b[48;5;234m\x1b[38;5;251m";
const BAR_BG: &str = "\x1b[48;5;235m"; // faint bar: barely lighter than the 234 background
const PAD: usize = 1; // left margin, like Vim's foldcolumn=1
const UNDO_BUDGET_BYTES: usize = 256 * 1024 * 1024;
fn fg(h: Hl) -> &'static str {
  match h {
    Hl::Text => "\x1b[38;5;251m",
    Hl::Comment => "\x1b[38;5;243m",
    Hl::Str => "\x1b[38;5;71m",
    Hl::Keyword => "\x1b[38;5;139m",
    Hl::Type => "\x1b[38;5;67m",
    Hl::Ident => "\x1b[38;5;109m",
    Hl::Const => "\x1b[38;5;180m",
  }
}

// ---- Syntax highlighting: optional (cargo feature `syntax`), off by default ----
#[cfg(feature = "syntax")]
mod synhl {
  use super::Hl;
  use std::path::Path;
  use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};
  const MAX_LINE: usize = 2000;
  struct Tbl {
    comment: Scope,
    string: Scope,
    rules: Vec<(Scope, Hl)>,
  }
  impl Tbl {
    fn new() -> Self {
      // general -> specific: later entries win inside one scope
      let t = [
        ("keyword", Hl::Keyword),
        ("storage", Hl::Keyword),
        ("storage.type", Hl::Type),
        ("entity.name.tag", Hl::Keyword),
        ("entity.name.function", Hl::Ident),
        ("support.function", Hl::Ident),
        ("variable.function", Hl::Ident),
        ("entity.name.type", Hl::Type),
        ("entity.name.class", Hl::Type),
        ("entity.name.struct", Hl::Type),
        ("entity.name.enum", Hl::Type),
        ("entity.name.trait", Hl::Type),
        ("support.type", Hl::Type),
        ("support.class", Hl::Type),
        ("constant", Hl::Const),
        ("variable.language", Hl::Const),
        // Markdown / reStructuredText (the syntax loads fine; these scopes were simply not mapped)
        ("markup.heading", Hl::Keyword),
        ("markup.bold", Hl::Type),
        ("markup.italic", Hl::Type),
        ("markup.quote", Hl::Comment),
        ("markup.raw", Hl::Str),
        ("markup.underline.link", Hl::Ident),
        ("punctuation.definition.list_item", Hl::Keyword),
      ];
      Tbl {
        comment: Scope::new("comment").unwrap(),
        string: Scope::new("string").unwrap(),
        rules: t
          .iter()
          .filter_map(|&(s, h)| Scope::new(s).ok().map(|sc| (sc, h)))
          .collect(),
      }
    }
  }
  thread_local! {
      static SS: SyntaxSet = SyntaxSet::load_defaults_newlines();
      static TBL: Tbl = Tbl::new();
  }
  fn classify(st: &ScopeStack) -> Hl {
    TBL.with(|t| {
      let mut res = Hl::Text;
      for s in st.as_slice() {
        if t.comment.is_prefix_of(*s) {
          return Hl::Comment;
        }
        if t.string.is_prefix_of(*s) {
          return Hl::Str;
        }
        for (p, h) in &t.rules {
          if p.is_prefix_of(*s) {
            res = *h;
          }
        }
      }
      res
    })
  }
  fn detect(path: Option<&Path>, first: &str) -> Option<(ParseState, String)> {
    SS.with(|ss| {
      let mut syn = None;
      if let Some(p) = path {
        if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
          syn = ss.find_syntax_by_extension(name); // full file names such as Makefile, .bashrc
          if syn.is_none() {
            if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
              // closest available syntaxes for formats the default set does not ship
              let ext = match ext {
                "ts" | "tsx" | "mjs" | "cjs" | "jsx" => "js",
                "kt" | "kts" => "java",
                e => e,
              };
              syn = ss.find_syntax_by_extension(ext);
            }
          }
        }
      }
      if syn.is_none() {
        syn = ss.find_syntax_by_first_line(first);
      }
      syn.map(|s| (ParseState::new(s), s.name.clone()))
    })
  }
  fn hash_line(l: &[char]) -> u64 {
    let mut h = 0xcbf29ce484222325u64;
    for c in l {
      h ^= *c as u64;
      h = h.wrapping_mul(0x100000001b3);
    }
    h ^ (l.len() as u64)
  }
  fn classify_line(
    ss: &SyntaxSet,
    ps: &mut ParseState,
    st: &mut ScopeStack,
    line: &[char],
  ) -> Vec<Hl> {
    let mut text: String = line.iter().collect();
    text.push('\n');
    let ops = match ps.parse_line(&text, ss) {
      Ok(o) => o,
      Err(_) => return vec![Hl::Text; line.len()],
    };
    let mut bytes = vec![Hl::Text; text.len()];
    let mut cur = classify(st);
    let mut last = 0usize;
    for (pos, op) in ops {
      let pos = pos.min(text.len()).max(last);
      for slot in &mut bytes[last..pos] {
        *slot = cur;
      }
      let _ = st.apply(&op);
      cur = classify(st);
      last = pos;
    }
    for slot in &mut bytes[last..] {
      *slot = cur;
    }
    let mut out = Vec::with_capacity(line.len());
    let mut b = 0usize;
    for c in line {
      out.push(bytes.get(b).copied().unwrap_or(Hl::Text));
      b += c.len_utf8();
    }
    out
  }
  struct Row {
    hash: u64,
    after: (ParseState, ScopeStack),
    cls: Vec<Hl>,
  }
  // Per-line cache: row i stores the parser state AFTER line i. A line whose text changed invalidates
  // everything below it; unchanged prefixes are never re-parsed. Only lines up to the visible bottom are parsed.
  pub struct SynCache {
    resolved: bool,
    start: Option<(ParseState, ScopeStack)>,
    name: Option<String>,
    rows: Vec<Row>,
  }
  impl SynCache {
    pub fn new() -> Self {
      SynCache {
        resolved: false,
        start: None,
        name: None,
        rows: Vec::new(),
      }
    }
    pub fn reset(&mut self) {
      self.resolved = false;
      self.start = None;
      self.name = None;
      self.rows.clear();
    }
    pub fn syntax_name(&self) -> Option<&str> {
      self.name.as_deref()
    }
    pub fn line(&self, i: usize) -> Option<&[Hl]> {
      self.rows.get(i).map(|r| r.cls.as_slice())
    }
    pub fn update(
      &mut self,
      path: Option<&Path>,
      lines: &[Vec<char>],
      upto: usize,
    ) {
      if !self.resolved {
        self.resolved = true;
        let first: String = lines
          .first()
          .map(|l| l.iter().collect())
          .unwrap_or_default();
        match detect(path, &first) {
          Some((ps, name)) => {
            self.start = Some((ps, ScopeStack::new()));
            self.name = Some(name);
          }
          None => {
            self.start = None;
            self.name = None;
          }
        }
      }
      let Some(start) = self.start.as_ref() else {
        return;
      };
      if lines.is_empty() {
        return;
      }
      let end = upto.min(lines.len() - 1);
      if end >= super::syntax_max_lines() {
        return;
      } // keep huge files fast: no parsing beyond the limit
      let mut valid = 0usize;
      while valid <= end
        && valid < self.rows.len()
        && self.rows[valid].hash == hash_line(&lines[valid])
      {
        valid += 1;
      }
      if valid <= end {
        self.rows.truncate(valid);
      }
      while self.rows.len() <= end {
        let i = self.rows.len();
        let (mut ps, mut st) = if i == 0 {
          start.clone()
        } else {
          self.rows[i - 1].after.clone()
        };
        let line = &lines[i];
        let cls = if line.len() > MAX_LINE {
          vec![Hl::Text; line.len()]
        } else {
          SS.with(|ss| classify_line(ss, &mut ps, &mut st, line))
        };
        self.rows.push(Row {
          hash: hash_line(line),
          after: (ps, st),
          cls,
        });
      }
    }
  }
}
#[cfg(not(feature = "syntax"))]
mod synhl {
  use super::Hl;
  use std::path::Path;
  pub struct SynCache;
  impl SynCache {
    pub fn new() -> Self {
      SynCache
    }
    pub fn reset(&mut self) {}
    pub fn syntax_name(&self) -> Option<&str> {
      None
    }
    pub fn line(&self, _i: usize) -> Option<&[Hl]> {
      None
    }
    pub fn update(&mut self, _p: Option<&Path>, _l: &[Vec<char>], _u: usize) {}
  }
}
#[derive(Clone)]
struct Snapshot {
  lines: Vec<Vec<char>>,
  final_newline: bool,
  x: usize,
  y: usize,
}
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fingerprint {
  len: u64,
  modified: u128,
  hash: u64,
}
fn hash_bytes(bytes: &[u8]) -> u64 {
  let mut h = 0xcbf29ce484222325u64;
  for b in bytes {
    h ^= *b as u64;
    h = h.wrapping_mul(0x100000001b3);
  }
  h
}
fn read_stable(path: &Path) -> io::Result<(Vec<u8>, Fingerprint)> {
  let before = fs::metadata(path)?;
  let bytes = fs::read(path)?;
  let after = fs::metadata(path)?;
  let modified_before = before
    .modified()
    .unwrap_or(UNIX_EPOCH)
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_nanos();
  let modified_after = after
    .modified()
    .unwrap_or(UNIX_EPOCH)
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_nanos();
  if before.len() != after.len()
    || before.dev() != after.dev()
    || before.ino() != after.ino()
    || modified_before != modified_after
    || bytes.len() as u64 != after.len()
  {
    return Err(io::Error::new(io::ErrorKind::Other,"file changed while being read; retry to avoid using an inconsistent snapshot"));
  }
  let fp = Fingerprint {
    len: bytes.len() as u64,
    modified: modified_after,
    hash: hash_bytes(&bytes),
  };
  Ok((bytes, fp))
}
fn fingerprint(path: &Path) -> io::Result<Fingerprint> {
  read_stable(path).map(|(_, fp)| fp)
}
// ---- Byte-exact support for binary / non-UTF-8 files ------------------------------
// Bytes that are not valid UTF-8 are carried inside the buffer as private-use characters
// U+F0000..U+F00FF (one per byte) and turned back into the original bytes when saving.
// A file that already contains such characters is refused instead of risking silent changes.
const RAW_BASE: u32 = 0xF0000;
static FORCE_BINARY: AtomicBool = AtomicBool::new(false);
fn raw_char(b: u8) -> char {
  char::from_u32(RAW_BASE + b as u32).unwrap_or('\u{fffd}')
}
fn raw_byte(c: char) -> Option<u8> {
  let u = c as u32;
  if (RAW_BASE..RAW_BASE + 256).contains(&u) {
    Some((u - RAW_BASE) as u8)
  } else {
    None
  }
}
fn decode_raw(bytes: &[u8]) -> (String, usize) {
  let mut out = String::with_capacity(bytes.len());
  let mut invalid = 0usize;
  let mut rest = bytes;
  loop {
    match std::str::from_utf8(rest) {
      Ok(s) => {
        out.push_str(s);
        break;
      }
      Err(e) => {
        let (good, bad) = rest.split_at(e.valid_up_to());
        out.push_str(std::str::from_utf8(good).unwrap_or(""));
        let n = e.error_len().unwrap_or(bad.len()).max(1).min(bad.len());
        for &b in &bad[..n] {
          out.push(raw_char(b));
          invalid += 1;
        }
        rest = &bad[n..];
      }
    }
  }
  (out, invalid)
}
fn unraw(s: &str) -> Vec<u8> {
  let mut v = Vec::with_capacity(s.len());
  for c in s.chars() {
    if let Some(b) = raw_byte(c) {
      v.push(b);
    } else {
      let mut buf = [0u8; 4];
      v.extend_from_slice(c.encode_utf8(&mut buf).as_bytes());
    }
  }
  v
}
fn to_file_bytes(content: &str, raw: bool) -> Vec<u8> {
  if raw {
    unraw(content)
  } else {
    content.as_bytes().to_vec()
  }
}
fn lines_from_text(text: &str, eol: Eol) -> (Vec<Vec<char>>, bool) {
  let final_nl = text.ends_with('\n');
  let mut lines: Vec<Vec<char>> = text
    .split('\n')
    .map(|s| {
      if eol == Eol::Crlf {
        s.strip_suffix('\r').unwrap_or(s).chars().collect()
      } else {
        s.chars().collect()
      }
    })
    .collect();
  if final_nl && lines.len() > 1 {
    lines.pop();
  }
  if lines.is_empty() {
    lines.push(Vec::new());
  }
  (lines, final_nl)
}
struct Decoded {
  lines: Vec<Vec<char>>,
  eol: Eol,
  final_nl: bool,
  raw: bool,
}
// Plain text (valid UTF-8, no NUL, consistent LF or CRLF) is handled as before. EVERYTHING else
// (NUL bytes, invalid UTF-8, mixed line endings, or `-b`) is opened byte-exact instead of being refused.
fn split_content(bytes: &[u8], binary: bool) -> io::Result<Decoded> {
  if !binary && !bytes.contains(&0) {
    if let Ok(text) = std::str::from_utf8(bytes) {
      let crlf = text.matches("\r\n").count();
      let lf = text.matches('\n').count().saturating_sub(crlf);
      if !(crlf > 0 && lf > 0) {
        let eol = if crlf > 0 { Eol::Crlf } else { Eol::Lf };
        let (lines, final_nl) = lines_from_text(text, eol);
        return Ok(Decoded {
          lines,
          eol,
          final_nl,
          raw: false,
        });
      }
    }
  }
  let (text, invalid) = decode_raw(bytes);
  let collisions = text.chars().filter(|c| raw_byte(*c).is_some()).count();
  if collisions != invalid {
    return Err(io::Error::new(io::ErrorKind::InvalidData,"file contains private-use characters U+F0000..U+F00FF that collide with the binary-safe encoding; refusing to open it to avoid altering bytes"));
  }
  let (lines, final_nl) = lines_from_text(&text, Eol::Lf);
  Ok(Decoded {
    lines,
    eol: Eol::Lf,
    final_nl,
    raw: true,
  })
}
// Control and raw bytes are shown the way Vim shows them: ^@ ^M ^[ ... and <ff> for invalid bytes.
fn special_width(c: char) -> Option<usize> {
  let u = c as u32;
  if raw_byte(c).is_some() || (0x80..=0x9f).contains(&u) {
    Some(4)
  } else if (u < 0x20 && c != '\t') || u == 0x7f {
    Some(2)
  } else {
    None
  }
}
fn display_repr(c: char) -> Option<String> {
  if let Some(b) = raw_byte(c) {
    return Some(format!("<{b:02x}>"));
  }
  let u = c as u32;
  if (0x80..=0x9f).contains(&u) {
    return Some(format!("<{u:02x}>"));
  }
  if u == 0x7f {
    return Some("^?".to_string());
  }
  if u < 0x20 && c != '\t' {
    return Some(format!("^{}", ((u as u8) + 64) as char));
  }
  None
}
fn serialize(lines: &[Vec<char>], eol: Eol, final_nl: bool) -> String {
  let mut s = String::new();
  for (i, l) in lines.iter().enumerate() {
    for c in l {
      s.push(*c);
    }
    if i + 1 < lines.len() || final_nl {
      s.push_str(eol.bytes());
    }
  }
  s
}
fn atomic_write_mode(
  path: &Path,
  data: &[u8],
  private: bool,
  expected: Option<Fingerprint>,
  expect_missing: bool,
  lock_check: Option<&Path>,
  permissions: Option<fs::Permissions>,
) -> io::Result<()> {
  let parent = path
    .parent()
    .filter(|p| !p.as_os_str().is_empty())
    .unwrap_or(Path::new("."));
  let nonce = SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_nanos();
  let mut tmp_name = OsString::from(".");
  tmp_name.push(path.file_name().unwrap_or_default());
  let suffix = format!(".kvi-tmp-{}-{nonce}", process::id());
  tmp_name.push(suffix.as_str());
  let tmp = parent.join(tmp_name);
  let mut opts = OpenOptions::new();
  opts.write(true).create_new(true);
  if private {
    opts.mode(0o600);
  }
  let mut f = opts.open(&tmp)?;
  let result: io::Result<()> = (|| {
    f.write_all(data)?;
    if !private {
      let perms = permissions
        .or_else(|| fs::metadata(path).ok().map(|m| m.permissions()));
      if let Some(perms) = perms {
        fs::set_permissions(&tmp, perms)?;
      }
    }
    f.sync_all()?;
    drop(f);
    if let Some(fp) = expected {
      if fingerprint(path).ok() != Some(fp) {
        return Err(io::Error::new(
          io::ErrorKind::Other,
          "target changed during atomic save",
        ));
      }
    }
    if let Some(lock) = lock_check {
      let owner = fs::read_to_string(lock).ok().and_then(|s| {
        s.trim()
          .strip_prefix("pid=")
          .and_then(|v| v.parse::<u32>().ok())
      });
      if owner != Some(process::id()) {
        return Err(io::Error::new(
          io::ErrorKind::PermissionDenied,
          "recovery lock ownership changed during autosave",
        ));
      }
    }
    if expect_missing {
      fs::hard_link(&tmp, path)?;
      fs::remove_file(&tmp)?;
    } else {
      fs::rename(&tmp, path)?;
    }
    if let Ok(d) = File::open(parent) {
      let _ = d.sync_all();
    }
    Ok(())
  })();
  if result.is_err() {
    let _ = fs::remove_file(&tmp);
  }
  result
}
fn atomic_write_checked(
  path: &Path,
  data: &[u8],
  expected: Option<Fingerprint>,
  expect_missing: bool,
) -> io::Result<()> {
  atomic_write_mode(path, data, false, expected, expect_missing, None, None)
}
fn atomic_write_with_permissions(
  path: &Path,
  data: &[u8],
  permissions: fs::Permissions,
) -> io::Result<()> {
  atomic_write_mode(path, data, false, None, true, None, Some(permissions))
}
fn atomic_write_private_locked(
  path: &Path,
  data: &[u8],
  lock: &Path,
  expected: Option<Fingerprint>,
  expect_missing: bool,
) -> io::Result<()> {
  atomic_write_mode(
    path,
    data,
    true,
    expected,
    expect_missing,
    Some(lock),
    None,
  )
}
fn atomic_write_private_new(path: &Path, data: &[u8]) -> io::Result<()> {
  atomic_write_mode(path, data, true, None, true, None, None)
}

// ---- Central store: ~/.kvi/file_backups/{recovery,backups,metadata} ----------
// Persistent auxiliary data lives here, not next to the user's files. Only the
// short-lived atomic-write temporary stays beside its target (rename needs the same filesystem).
const BACKUPS_KEEP: usize = 20;
const BACKUPS_MIN_AGE_SECS: u64 = 7 * 24 * 3600;
fn secs_now() -> u64 {
  SystemTime::now()
    .duration_since(UNIX_EPOCH)
    .unwrap_or_default()
    .as_secs()
}
fn kvi_root() -> Option<PathBuf> {
  if let Some(v) = env::var_os("KVI_HOME").filter(|v| !v.is_empty()) {
    return Some(PathBuf::from(v).join("file_backups"));
  }
  let home = env::var_os("HOME").filter(|v| !v.is_empty())?;
  Some(PathBuf::from(home).join(".kvi").join("file_backups"))
}
fn private_dir(d: &Path) -> Option<()> {
  fs::DirBuilder::new()
    .recursive(true)
    .mode(0o700)
    .create(d)
    .ok()
}
fn store_dir(kind: &str) -> Option<PathBuf> {
  let d = kvi_root()?.join(kind);
  private_dir(&d)?;
  Some(d)
}
fn file_id(path: &Path) -> String {
  let name: String = path
    .file_name()
    .unwrap_or_default()
    .to_string_lossy()
    .chars()
    .map(|c| {
      if c.is_ascii_alphanumeric() || c == '.' || c == '-' || c == '_' {
        c
      } else {
        '_'
      }
    })
    .take(48)
    .collect();
  format!("{:016x}-{}", hash_bytes(path.as_os_str().as_bytes()), name)
}
fn legacy_recovery_path(path: &Path) -> PathBuf {
  let name = path.file_name().unwrap_or_default().to_string_lossy();
  path
    .parent()
    .unwrap_or(Path::new("."))
    .join(format!(".{name}.kvi"))
}
fn recovery_path(path: &Path) -> PathBuf {
  match store_dir("recovery") {
    Some(d) => d.join(format!("{}.kvi", file_id(path))),
    None => legacy_recovery_path(path),
  }
}
fn backup_dir(path: &Path) -> Option<PathBuf> {
  let d = store_dir("backups")?.join(file_id(path));
  private_dir(&d)?;
  Some(d)
}
fn backup_path(path: &Path) -> PathBuf {
  if let Some(dir) = backup_dir(path) {
    let now = secs_now();
    for n in 0u32..1000 {
      let candidate = dir.join(format!("{now:012}-{n:03}.bak"));
      if !path_entry_exists(&candidate) {
        return candidate;
      }
    }
    return dir.join(format!("{now:012}-000.bak"));
  }
  let first = PathBuf::from(format!("{}~", path.to_string_lossy()));
  if !path_entry_exists(&first) {
    return first;
  }
  for n in 1u32..=10_000 {
    let candidate =
      PathBuf::from(format!("{}.~{}~", path.to_string_lossy(), n));
    if !path_entry_exists(&candidate) {
      return candidate;
    }
  }
  first
}
// Conservative retention: only our own *.bak files, only beyond the newest BACKUPS_KEEP, and only when older than 7 days.
fn prune_backups(target: &Path) {
  let Some(dir) = backup_dir(target) else {
    return;
  };
  let Ok(rd) = fs::read_dir(&dir) else { return };
  let mut v: Vec<(PathBuf, u64)> = Vec::new();
  for e in rd.flatten() {
    let name = e.file_name().to_string_lossy().to_string();
    if !name.ends_with(".bak") {
      continue;
    }
    let Some(ts) = name.split('-').next().and_then(|s| s.parse::<u64>().ok())
    else {
      continue;
    };
    if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
      continue;
    }
    v.push((e.path(), ts));
  }
  if v.len() <= BACKUPS_KEEP {
    return;
  }
  v.sort();
  let now = secs_now();
  let excess = v.len() - BACKUPS_KEEP;
  for (p, ts) in v.into_iter().take(excess) {
    if now.saturating_sub(ts) >= BACKUPS_MIN_AGE_SECS {
      let _ = fs::remove_file(p);
    }
  }
}
// metadata/<id>.path remembers which file a recovery belongs to, so :recover can list recoveries of files that are not open.
fn write_meta(target: &Path, rec: &Path) {
  let Some(root) = kvi_root() else { return };
  if !rec.starts_with(&root) {
    return;
  }
  let (Some(dir), Some(stem)) = (store_dir("metadata"), rec.file_stem()) else {
    return;
  };
  let p = dir.join(format!("{}.path", stem.to_string_lossy()));
  if !path_entry_exists(&p) {
    let _ = atomic_write_private_new(&p, target.as_os_str().as_bytes());
  }
}
fn pending_recoveries() -> Vec<(PathBuf, String)> {
  let mut v = Vec::new();
  let Some(root) = kvi_root() else { return v };
  let Ok(rd) = fs::read_dir(root.join("recovery")) else {
    return v;
  };
  for e in rd.flatten() {
    let p = e.path();
    if p.extension().and_then(|x| x.to_str()) != Some("kvi") {
      continue;
    }
    if !e.file_type().map(|t| t.is_file()).unwrap_or(false) {
      continue;
    }
    let stem = p
      .file_stem()
      .map(|s| s.to_string_lossy().into_owned())
      .unwrap_or_default();
    let original =
      fs::read_to_string(root.join("metadata").join(format!("{stem}.path")))
        .unwrap_or_else(|_| format!("(unknown file: {stem})"));
    v.push((p, original));
  }
  v.sort();
  v
}
fn normalize_path(path: &Path) -> PathBuf {
  if path.exists() {
    return fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
  }
  let parent = path
    .parent()
    .filter(|p| !p.as_os_str().is_empty())
    .unwrap_or(Path::new("."));
  if let (Ok(p), Some(n)) = (fs::canonicalize(parent), path.file_name()) {
    p.join(n)
  } else {
    path.to_path_buf()
  }
}
fn path_entry_exists(path: &Path) -> bool {
  fs::symlink_metadata(path).is_ok()
}
fn timestamp_secs(path: &Path) -> String {
  fs::metadata(path)
    .and_then(|m| m.modified())
    .ok()
    .and_then(|t| t.duration_since(UNIX_EPOCH).ok())
    .map(|d| d.as_secs().to_string())
    .unwrap_or_else(|| "unknown".into())
}

fn append_suffix(path: &Path, suffix: &str) -> PathBuf {
  let mut value = path.as_os_str().to_os_string();
  value.push(suffix);
  PathBuf::from(value)
}
// ---- Layout: soft wrap, text width and the faint right-hand bar ----
fn cell_width(c: char, col: usize) -> usize {
  if c == '\t' {
    tabstop() - (col % tabstop())
  } else {
    char_width(c)
  }
}
// Index of the first char of every screen row of `line` when wrapped at `tw` cells. Never empty.
fn wrap_breaks(line: &[char], tw: usize) -> Vec<usize> {
  let tw = tw.max(1);
  let mut br = vec![0usize];
  let mut col = 0usize;
  for (i, &c) in line.iter().enumerate() {
    if col >= tw {
      br.push(i);
      col = 0;
    }
    let mut w = cell_width(c, col);
    if c == '\t' {
      w = w.min(tw - col);
    } else if col + w > tw && col > 0 {
      br.push(i);
      col = 0;
      w = cell_width(c, 0);
    }
    col += w;
  }
  br
}
// Cells used by line[start..x] inside one screen row.
fn row_col(line: &[char], start: usize, x: usize, tw: usize) -> usize {
  let end = x.min(line.len());
  if start >= end {
    return 0;
  }
  let mut col = 0usize;
  for &c in &line[start..end] {
    let mut w = cell_width(c, col);
    if c == '\t' {
      w = w.min(tw.saturating_sub(col)).max(1);
    }
    col += w;
  }
  col
}
struct Layout {
  w: usize,
  h: usize,
  content: usize,
  maxw: usize,
  gutter: usize,
  tw: usize,
  wrap: bool,
}
// ---- Settings helpers (tab width is global because display_col & co. are free functions) ----
static TABSTOP: AtomicUsize = AtomicUsize::new(2);
fn tabstop() -> usize {
  TABSTOP.load(Ordering::Relaxed).clamp(1, 16)
}
fn set_tabstop(n: usize) {
  TABSTOP.store(n.clamp(1, 16), Ordering::Relaxed);
}
fn canonical(k: &str) -> &str {
  match k {
    "ts" => "tabstop",
    "et" => "expandtab",
    "nu" => "number",
    o => o,
  }
}
fn parse_bool(v: &str) -> Option<bool> {
  match v.to_ascii_lowercase().as_str() {
    "on" | "true" | "yes" | "1" => Some(true),
    "off" | "false" | "no" | "0" => Some(false),
    _ => None,
  }
}
fn onoff(b: bool) -> String {
  if b {
    "on".into()
  } else {
    "off".into()
  }
}
// Makefiles and Go sources require real tab characters, whatever the user's expandtab setting is.
fn needs_hard_tabs(p: Option<&Path>) -> bool {
  let Some(p) = p else { return false };
  let name = p.file_name().and_then(|n| n.to_str()).unwrap_or("");
  let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("");
  matches!(name, "Makefile" | "makefile" | "GNUmakefile")
    || matches!(ext, "mk" | "go")
}
// Config lives next to the file_backups directory: ~/.kvi/config (or $KVI_HOME/config).
fn config_path() -> Option<PathBuf> {
  kvi_root().and_then(|r| r.parent().map(|p| p.join("config")))
}

// ---- AI completion: plain HTTP to an OpenAI-compatible /v1/chat/completions endpoint ----
// No TLS and no extra crates: point it at a local server (llama-server, a local gateway, ...).
// The request runs in a thread so the editor never freezes; Ctrl-N asks, Ctrl-Y accepts, Ctrl-E dismisses.
fn line_sig(l: &[char]) -> u64 {
  let mut h = 0xcbf29ce484222325u64;
  for c in l {
    h ^= *c as u64;
    h = h.wrapping_mul(0x100000001b3);
  }
  h ^ (l.len() as u64)
}
fn json_escape(s: &str) -> String {
  let mut o = String::with_capacity(s.len() + 16);
  for c in s.chars() {
    match c {
      '"' => o.push_str("\\\""),
      '\\' => o.push_str("\\\\"),
      '\n' => o.push_str("\\n"),
      '\r' => o.push_str("\\r"),
      '\t' => o.push_str("\\t"),
      c if (c as u32) < 0x20 => {
        let _ = write!(o, "\\u{:04x}", c as u32);
      }
      c => o.push(c),
    }
  }
  o
}
fn json_string_at(s: &str, start: usize) -> Option<String> {
  if s.as_bytes().get(start) != Some(&b'"') {
    return None;
  }
  let mut out = String::new();
  let mut it = s[start + 1..].chars();
  while let Some(c) = it.next() {
    match c {
      '"' => return Some(out),
      '\\' => match it.next()? {
        'n' => out.push('\n'),
        't' => out.push('\t'),
        'r' => out.push('\r'),
        'b' => out.push('\u{8}'),
        'f' => out.push('\u{c}'),
        '/' => out.push('/'),
        '\\' => out.push('\\'),
        '"' => out.push('"'),
        'u' => {
          let mut h = String::new();
          for _ in 0..4 {
            h.push(it.next()?);
          }
          let mut cp = u32::from_str_radix(&h, 16).ok()?;
          if (0xD800..0xDC00).contains(&cp) {
            let save = it.clone();
            if it.next() == Some('\\') && it.next() == Some('u') {
              let mut l = String::new();
              for _ in 0..4 {
                l.push(it.next()?);
              }
              let lo = u32::from_str_radix(&l, 16).ok()?;
              if (0xDC00..0xE000).contains(&lo) {
                cp = 0x10000 + ((cp - 0xD800) << 10) + (lo - 0xDC00);
              }
            } else {
              it = save;
            }
          }
          out.push(char::from_u32(cp).unwrap_or('\u{fffd}'));
        }
        other => out.push(other),
      },
      c => out.push(c),
    }
  }
  None
}
// Providers: OpenAI (and every OpenAI-compatible server: OpenRouter, Groq, Mistral, DeepSeek, Ollama,
// llama-server, ...), Anthropic Claude, and Google Gemini. https goes through the system `curl`
// (no TLS stack inside KVI, so the binary stays small); plain http works without curl.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum AiKind {
  OpenAi,
  Anthropic,
  Gemini,
}
fn ai_kind(provider: &str, url: &str) -> AiKind {
  match provider.to_ascii_lowercase().as_str() {
    "anthropic" | "claude" => return AiKind::Anthropic,
    "gemini" | "google" => return AiKind::Gemini,
    "openai" | "openai-compatible" => return AiKind::OpenAi,
    _ => {}
  }
  if url.contains("anthropic.com") {
    AiKind::Anthropic
  } else if url.contains("generativelanguage.googleapis.com") {
    AiKind::Gemini
  } else {
    AiKind::OpenAi
  }
}
fn ai_default_url(k: AiKind) -> &'static str {
  match k {
        AiKind::OpenAi => "https://api.openai.com/v1/chat/completions",
        AiKind::Anthropic => "https://api.anthropic.com/v1/messages",
        AiKind::Gemini => "https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent",
    }
}
fn ai_default_env(k: AiKind) -> &'static str {
  match k {
    AiKind::OpenAi => "OPENAI_API_KEY",
    AiKind::Anthropic => "ANTHROPIC_API_KEY",
    AiKind::Gemini => "GEMINI_API_KEY",
  }
}
// KVI_AI_KEY wins, then the variable named by ai_key_env, then the provider's usual variable.
fn ai_key(k: AiKind, custom: &str) -> Option<String> {
  let get = |n: &str| env::var(n).ok().filter(|v| !v.is_empty());
  get("KVI_AI_KEY")
    .or_else(|| if custom.is_empty() { None } else { get(custom) })
    .or_else(|| get(ai_default_env(k)))
    .or_else(|| {
      if k == AiKind::Gemini {
        get("GOOGLE_API_KEY")
      } else {
        None
      }
    })
}
fn is_local_url(u: &str) -> bool {
  u.contains("://127.")
    || u.contains("://localhost")
    || u.contains("://[::1]")
    || u.contains("://0.0.0.0")
}
fn ai_headers(k: AiKind, key: Option<&str>) -> Vec<(String, String)> {
  let mut h =
    vec![("Content-Type".to_string(), "application/json".to_string())];
  match k {
    AiKind::OpenAi => {
      if let Some(key) = key {
        h.push(("Authorization".to_string(), format!("Bearer {key}")));
      }
    }
    AiKind::Anthropic => {
      h.push(("anthropic-version".to_string(), "2023-06-01".to_string()));
      if let Some(key) = key {
        h.push(("x-api-key".to_string(), key.to_string()));
      }
    }
    AiKind::Gemini => {
      if let Some(key) = key {
        h.push(("x-goog-api-key".to_string(), key.to_string()));
      }
    }
  }
  h
}
const AI_SYSTEM: &str = "You are an inline code completion engine inside a text editor. The user message holds a file with the marker <|cursor|>. Reply with ONLY the text to insert at the marker, continuing naturally from the text before it and connecting to the text after it. No explanations, no markdown fences, no repetition of existing text.";
fn ai_build(
  k: AiKind,
  url: &str,
  model: &str,
  tokens: usize,
  name: &str,
  prefix: &str,
  suffix: &str,
) -> String {
  let s = json_escape(AI_SYSTEM);
  let u = json_escape(&format!("File: {name}\n\n{prefix}<|cursor|>{suffix}"));
  match k {
        AiKind::OpenAi => {
            let model_part = if model.is_empty() { String::new() } else { format!("\"model\":\"{}\",", json_escape(model)) };
            // the official endpoint rejects max_tokens on newer models and a custom temperature on reasoning models
            let limits = if url.contains("api.openai.com") { format!("\"max_completion_tokens\":{tokens}") } else { format!("\"max_tokens\":{tokens},\"temperature\":0.2") };
            format!("{{{model_part}\"messages\":[{{\"role\":\"system\",\"content\":\"{s}\"}},{{\"role\":\"user\",\"content\":\"{u}\"}}],{limits},\"stream\":false}}")
        }
        AiKind::Anthropic => format!("{{\"model\":\"{}\",\"max_tokens\":{tokens},\"temperature\":0.2,\"system\":\"{s}\",\"messages\":[{{\"role\":\"user\",\"content\":\"{u}\"}}]}}", json_escape(model)),
        AiKind::Gemini => format!("{{\"systemInstruction\":{{\"parts\":[{{\"text\":\"{s}\"}}]}},\"contents\":[{{\"role\":\"user\",\"parts\":[{{\"text\":\"{u}\"}}]}}],\"generationConfig\":{{\"maxOutputTokens\":{tokens},\"temperature\":0.2}}}}"),
    }
}
// First string value of `key` at or after `from` (skips occurrences where the key text is itself a value).
fn find_json_string(body: &str, from: usize, key: &str) -> Option<String> {
  let pat = format!("\"{key}\"");
  let mut pos = from.min(body.len());
  while let Some(rel) = body[pos..].find(&pat) {
    let at = pos + rel + pat.len();
    let rest = &body[at..];
    let off = rest
      .find(|c: char| !(c == ':' || c.is_whitespace()))
      .unwrap_or(rest.len());
    let start = at + off;
    if body.as_bytes().get(start) == Some(&b'"') {
      if let Some(s) = json_string_at(body, start) {
        return Some(s);
      }
    }
    pos = at;
  }
  None
}
fn extract_ai_text(k: AiKind, body: &str) -> Option<String> {
  match k {
    AiKind::OpenAi => {
      let from = body.find("\"message\"").unwrap_or(0);
      find_json_string(body, from, "content")
        .or_else(|| find_json_string(body, 0, "text"))
    }
    AiKind::Anthropic => {
      let from = body.find("\"content\"").unwrap_or(0);
      find_json_string(body, from, "text")
    }
    AiKind::Gemini => {
      let from = body.find("\"parts\"").unwrap_or(0);
      find_json_string(body, from, "text")
    }
  }
}
fn extract_api_error(body: &str) -> String {
  find_json_string(body, 0, "message")
    .unwrap_or_else(|| body.chars().take(200).collect())
}
fn dechunk(mut b: &[u8]) -> Vec<u8> {
  let mut out = Vec::new();
  loop {
    let Some(p) = b.windows(2).position(|w| w == b"\r\n") else {
      break;
    };
    let size_line = String::from_utf8_lossy(&b[..p]).to_string();
    let size = usize::from_str_radix(
      size_line.split(';').next().unwrap_or("").trim(),
      16,
    )
    .unwrap_or(0);
    b = &b[p + 2..];
    if size == 0 {
      break;
    }
    if b.len() < size {
      out.extend_from_slice(b);
      break;
    }
    out.extend_from_slice(&b[..size]);
    b = &b[size..];
    if b.starts_with(b"\r\n") {
      b = &b[2..];
    }
  }
  out
}
fn curl_esc(s: &str) -> String {
  s.replace('\\', "\\\\")
    .replace('"', "\\\"")
    .replace('\n', "\\n")
    .replace('\r', "\\r")
    .replace('\t', "\\t")
}
fn curl_available() -> bool {
  use std::process::{Command, Stdio};
  Command::new("curl")
    .arg("--version")
    .stdout(Stdio::null())
    .stderr(Stdio::null())
    .status()
    .map(|s| s.success())
    .unwrap_or(false)
}
// The request (URL, headers with the API key, body) goes to curl through stdin, never through its arguments,
// so the key does not show up in `ps`.
fn curl_post(
  url: &str,
  headers: &[(String, String)],
  body: &str,
) -> Result<(u16, String), String> {
  use std::process::{Command, Stdio};
  let mut cfg = String::new();
  cfg.push_str(&format!("url = \"{}\"\n", curl_esc(url)));
  cfg.push_str("request = \"POST\"\n");
  for (k, v) in headers {
    cfg.push_str(&format!("header = \"{}: {}\"\n", curl_esc(k), curl_esc(v)));
  }
  cfg.push_str(&format!("data = \"{}\"\n", curl_esc(body)));
  cfg.push_str("write-out = \"\\n%{http_code}\"\n");
  let mut child = Command::new("curl")
    .args([
      "-sS",
      "--connect-timeout",
      "10",
      "--max-time",
      "120",
      "-K",
      "-",
    ])
    .stdin(Stdio::piped())
    .stdout(Stdio::piped())
    .stderr(Stdio::piped())
    .spawn()
    .map_err(|e| format!("cannot run curl: {e}"))?;
  if let Some(mut si) = child.stdin.take() {
    si.write_all(cfg.as_bytes())
      .map_err(|e| format!("curl stdin: {e}"))?;
  }
  let out = child.wait_with_output().map_err(|e| format!("curl: {e}"))?;
  let text = String::from_utf8_lossy(&out.stdout).to_string();
  let err = String::from_utf8_lossy(&out.stderr).trim().to_string();
  let Some(i) = text.rfind('\n') else {
    return Err(if err.is_empty() {
      "curl returned nothing".to_string()
    } else {
      format!("curl: {err}")
    });
  };
  let code = text[i + 1..].trim().parse::<u16>().unwrap_or(0);
  if code == 0 {
    return Err(format!(
      "curl: {}",
      if err.is_empty() {
        "request failed".to_string()
      } else {
        err
      }
    ));
  }
  Ok((code, text[..i].to_string()))
}
fn tcp_post(
  url: &str,
  headers: &[(String, String)],
  body: &str,
) -> Result<(u16, String), String> {
  use std::net::{TcpStream, ToSocketAddrs};
  let rest = url
    .strip_prefix("http://")
    .ok_or("only http:// can be used without curl")?;
  let (hostport, path) = match rest.find('/') {
    Some(i) => (&rest[..i], &rest[i..]),
    None => (rest, "/"),
  };
  let addr_str = if hostport.contains(':') {
    hostport.to_string()
  } else {
    format!("{hostport}:80")
  };
  let addr = addr_str
    .to_socket_addrs()
    .map_err(|e| format!("cannot resolve {hostport}: {e}"))?
    .next()
    .ok_or("no address found")?;
  let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(5))
    .map_err(|e| format!("connect {hostport}: {e}"))?;
  let _ = s.set_read_timeout(Some(Duration::from_secs(120)));
  let _ = s.set_write_timeout(Some(Duration::from_secs(10)));
  let mut req = format!("POST {path} HTTP/1.1\r\nHost: {hostport}\r\nAccept: application/json\r\nConnection: close\r\nContent-Length: {}\r\n", body.len());
  for (k, v) in headers {
    req.push_str(&format!("{k}: {v}\r\n"));
  }
  req.push_str("\r\n");
  s.write_all(req.as_bytes())
    .map_err(|e| format!("send: {e}"))?;
  s.write_all(body.as_bytes())
    .map_err(|e| format!("send: {e}"))?;
  let mut raw = Vec::new();
  (&mut s)
    .take(4_000_000)
    .read_to_end(&mut raw)
    .map_err(|e| format!("receive: {e}"))?;
  let p = raw
    .windows(4)
    .position(|w| w == b"\r\n\r\n")
    .ok_or("malformed HTTP response")?;
  let head = String::from_utf8_lossy(&raw[..p]).to_string();
  let payload = if head
    .to_ascii_lowercase()
    .contains("transfer-encoding: chunked")
  {
    dechunk(&raw[p + 4..])
  } else {
    raw[p + 4..].to_vec()
  };
  let code = head
    .lines()
    .next()
    .unwrap_or("")
    .split_whitespace()
    .nth(1)
    .and_then(|c| c.parse::<u16>().ok())
    .unwrap_or(0);
  Ok((code, String::from_utf8_lossy(&payload).to_string()))
}
fn ai_post(
  url: &str,
  headers: &[(String, String)],
  body: &str,
) -> Result<String, String> {
  let (code, resp) = if curl_available() {
    curl_post(url, headers, body)?
  } else if url.starts_with("http://") {
    tcp_post(url, headers, body)?
  } else {
    return Err("https endpoints need curl (not found in PATH): install curl, or use an http:// endpoint".to_string());
  };
  if (200..300).contains(&code) {
    Ok(resp)
  } else {
    Err(format!("HTTP {code}: {}", extract_api_error(&resp)))
  }
}
// Automatic suggestions (gray text) are requested when ALL of these hold: the feature is on, Insert mode,
// nothing in flight, no suggestion already showing, the user typed since the last request, has paused for
// `delay` seconds, and `min_interval` seconds have passed since the previous automatic request.
fn ai_auto_due(
  auto: bool,
  insert: bool,
  busy: bool,
  pending: bool,
  edited: bool,
  since_key: f64,
  delay: f64,
  since_req: Option<f64>,
  min_interval: f64,
) -> bool {
  auto
    && insert
    && !busy
    && !pending
    && edited
    && since_key >= delay
    && since_req.map_or(true, |s| s >= min_interval)
}
const MAX_GHOST_ROWS: usize = 10;
// Gray text for one line of a suggestion, starting at screen column `start_col` of a row `tw` cells wide.
// Returns the escape sequence to print and how many cells it uses.
fn ghost_line(text: &str, start_col: usize, tw: usize) -> (String, usize) {
  let mut s = String::from(fg(Hl::Comment));
  let mut col = start_col;
  for c in text.chars() {
    if c == '\t' {
      let w = cell_width(c, col).min(tw.saturating_sub(col));
      if w == 0 {
        break;
      }
      for _ in 0..w {
        s.push(' ');
      }
      col += w;
      continue;
    }
    if c.is_control() {
      continue;
    }
    let w = char_width(c);
    if col + w > tw {
      break;
    }
    s.push(c);
    col += w;
  }
  s.push_str(BASE);
  (s, col - start_col)
}
fn ai_clean(s: &str) -> String {
  let mut t = s.trim_end().to_string();
  if t.starts_with("```") {
    if let Some(nl) = t.find('\n') {
      t = t[nl + 1..].to_string();
    }
    if let Some(p) = t.rfind("```") {
      t.truncate(p);
    }
    t = t.trim_end().to_string();
  }
  t.trim_start_matches('\n').to_string()
}
fn char_width(c: char) -> usize {
  if let Some(w) = special_width(c) {
    return w;
  }
  let u = c as u32;
  if (0x0300..=0x036f).contains(&u)
    || (0x1ab0..=0x1aff).contains(&u)
    || (0x1dc0..=0x1dff).contains(&u)
    || (0xfe00..=0xfe0f).contains(&u)
  {
    return 0;
  }
  if (0x1100..=0x115f).contains(&u)
    || (0x2329..=0x232a).contains(&u)
    || (0x2e80..=0xa4cf).contains(&u)
    || (0xac00..=0xd7a3).contains(&u)
    || (0xf900..=0xfaff).contains(&u)
    || (0xfe10..=0xfe19).contains(&u)
    || (0xfe30..=0xfe6f).contains(&u)
    || (0xff00..=0xff60).contains(&u)
    || (0xffe0..=0xffe6).contains(&u)
    || (0x1f300..=0x1faff).contains(&u)
  {
    2
  } else {
    1
  }
}
fn display_col(line: &[char], end: usize) -> usize {
  let mut col = 0;
  for &c in line.iter().take(end) {
    if c == '\t' {
      col += tabstop() - (col % tabstop());
    } else {
      col += char_width(c);
    }
  }
  col
}
fn screen_char_at(line: &[char], start: usize, screen_x: usize) -> usize {
  let mut col = 0;
  for (i, &c) in line.iter().enumerate().skip(start) {
    let w = if c == '\t' {
      tabstop() - ((display_col(line, i)) % tabstop())
    } else {
      char_width(c)
    };
    if col + w / 2 >= screen_x {
      return i;
    }
    col += w;
  }
  line.len()
}
fn truncate_middle(s: &str, width: usize) -> String {
  if s.chars().count() <= width {
    return s.to_string();
  }
  if width <= 3 {
    return ".".repeat(width);
  }
  let left = (width - 3 + 1) / 2;
  let right = width - 3 - left;
  let a: String = s.chars().take(left).collect();
  let b: String = s
    .chars()
    .rev()
    .take(right)
    .collect::<String>()
    .chars()
    .rev()
    .collect();
  format!("{a}...{b}")
}
fn command_arg<'a>(s: &'a str, cmd: &str) -> Option<String> {
  let rest = s.strip_prefix(cmd)?;
  if rest.is_empty()
    || !rest
      .chars()
      .next()
      .map(|c| c.is_whitespace())
      .unwrap_or(false)
  {
    return None;
  }
  let rest = rest.trim();
  let quoted = (rest.starts_with("\"") && rest.ends_with("\""))
    || (rest.starts_with("'") && rest.ends_with("'"));
  if rest.len() >= 2 && quoted {
    Some(rest[1..rest.len() - 1].to_string())
  } else if rest.is_empty() {
    None
  } else {
    Some(rest.to_string())
  }
}

struct Recovery {
  original: Option<Fingerprint>,
  cursor_x: usize,
  cursor_y: usize,
  eol: Eol,
  final_nl: bool,
  lines: Vec<Vec<char>>,
  raw: bool,
}
fn encode_recovery(r: &Recovery) -> Vec<u8> {
  let content = serialize(&r.lines, r.eol, r.final_nl);
  let mut v = RECOVERY_MAGIC.to_vec();
  let (len, modified, hash) = r
    .original
    .map(|f| (f.len, f.modified, f.hash))
    .unwrap_or((u64::MAX, 0, 0));
  let metadata = format!(
    "{len}\n{modified}\n{hash}\n{}\n{}\n{}\n{}\n",
    r.cursor_y,
    r.cursor_x,
    if r.raw {
      "raw"
    } else if r.eol == Eol::Crlf {
      "crlf"
    } else {
      "lf"
    },
    if r.final_nl { 1 } else { 0 }
  );
  let mut checked = metadata.as_bytes().to_vec();
  checked.extend_from_slice(content.as_bytes());
  let checksum = hash_bytes(&checked);
  v.extend_from_slice(metadata.as_bytes());
  v.extend_from_slice(format!("{checksum}\n").as_bytes());
  v.extend_from_slice(content.as_bytes());
  v
}
fn decode_recovery(bytes: &[u8]) -> io::Result<Recovery> {
  if !bytes.starts_with(RECOVERY_MAGIC) {
    return Err(io::Error::new(
      io::ErrorKind::InvalidData,
      "unknown recovery format",
    ));
  }
  let rest = &bytes[RECOVERY_MAGIC.len()..];
  let mut it = rest.splitn(9, |b| *b == b'\n');
  let parse = |v: Option<&[u8]>| -> io::Result<u64> {
    std::str::from_utf8(v.ok_or_else(|| {
      io::Error::new(io::ErrorKind::InvalidData, "truncated recovery metadata")
    })?)
    .map_err(|_| {
      io::Error::new(io::ErrorKind::InvalidData, "invalid recovery metadata")
    })?
    .parse()
    .map_err(|_| {
      io::Error::new(io::ErrorKind::InvalidData, "invalid recovery number")
    })
  };
  let len_bytes = it.next().ok_or_else(|| {
    io::Error::new(io::ErrorKind::InvalidData, "truncated recovery metadata")
  })?;
  let modified_bytes = it.next().ok_or_else(|| {
    io::Error::new(io::ErrorKind::InvalidData, "truncated recovery metadata")
  })?;
  let hash_bytes_field = it.next().ok_or_else(|| {
    io::Error::new(io::ErrorKind::InvalidData, "truncated recovery metadata")
  })?;
  let y_bytes = it.next().ok_or_else(|| {
    io::Error::new(io::ErrorKind::InvalidData, "truncated recovery metadata")
  })?;
  let x_bytes = it.next().ok_or_else(|| {
    io::Error::new(io::ErrorKind::InvalidData, "truncated recovery metadata")
  })?;
  let eol_bytes = it.next().ok_or_else(|| {
    io::Error::new(io::ErrorKind::InvalidData, "missing recovery line ending")
  })?;
  let final_bytes = it.next().ok_or_else(|| {
    io::Error::new(io::ErrorKind::InvalidData, "missing final-newline metadata")
  })?;
  let checksum = parse(it.next())?;
  let content = it.next().ok_or_else(|| {
    io::Error::new(io::ErrorKind::InvalidData, "missing recovery content")
  })?;
  let len = parse(Some(len_bytes))?;
  let modified = parse(Some(modified_bytes))? as u128;
  let hash = parse(Some(hash_bytes_field))?;
  let y = usize::try_from(parse(Some(y_bytes))?).map_err(|_| {
    io::Error::new(
      io::ErrorKind::InvalidData,
      "recovery cursor row exceeds this platform's limits",
    )
  })?;
  let x = usize::try_from(parse(Some(x_bytes))?).map_err(|_| {
    io::Error::new(
      io::ErrorKind::InvalidData,
      "recovery cursor column exceeds this platform's limits",
    )
  })?;
  let final_value = parse(Some(final_bytes))?;
  if final_value > 1 {
    return Err(io::Error::new(
      io::ErrorKind::InvalidData,
      "invalid final-newline metadata",
    ));
  }
  let final_nl = final_value == 1;
  let raw = eol_bytes == b"raw";
  let eol = if eol_bytes == b"crlf" {
    Eol::Crlf
  } else if eol_bytes == b"lf" || raw {
    Eol::Lf
  } else {
    return Err(io::Error::new(
      io::ErrorKind::InvalidData,
      "invalid recovery line ending",
    ));
  };
  let mut checked = Vec::new();
  for field in [
    len_bytes,
    modified_bytes,
    hash_bytes_field,
    y_bytes,
    x_bytes,
    eol_bytes,
    final_bytes,
  ] {
    checked.extend_from_slice(field);
    checked.push(b'\n');
  }
  checked.extend_from_slice(content);
  if hash_bytes(&checked) != checksum {
    return Err(io::Error::new(
      io::ErrorKind::InvalidData,
      "recovery checksum mismatch",
    ));
  }
  let text = std::str::from_utf8(content).map_err(|_| {
    io::Error::new(
      io::ErrorKind::InvalidData,
      "recovery content is not valid UTF-8",
    )
  })?;
  let (lines, _) = lines_from_text(text, eol);
  Ok(Recovery {
    original: if len == u64::MAX {
      None
    } else {
      Some(Fingerprint {
        len,
        modified,
        hash,
      })
    },
    cursor_x: x,
    cursor_y: y,
    eol,
    final_nl,
    lines,
    raw,
  })
}

struct Buffer {
  path: Option<PathBuf>,
  lines: Vec<Vec<char>>,
  x: usize,
  y: usize,
  row_off: usize,
  sub_off: usize,
  col_off: usize,
  dirty: bool,
  eol: Eol,
  final_nl: bool,
  readonly: bool,
  base: Option<Fingerprint>,
  undo: Vec<Snapshot>,
  redo: Vec<Snapshot>,
  yank: Vec<Vec<char>>,
  yank_linewise: bool,
  recovery: Option<PathBuf>,
  marks: std::collections::HashMap<char, (usize, usize)>,
  lock: Option<PathBuf>,
  recovery_blocked: bool,
  recovery_base: Option<Fingerprint>,
  changes: u64,
  last_change: SystemTime,
  last_insert_snapshot: bool,
  want: usize,
  last_vx: usize,
  has_want: bool,
  syn: synhl::SynCache,
  raw: bool,
  undo_off: bool,
}
impl Buffer {
  fn empty(path: Option<PathBuf>) -> Self {
    Self {
      path,
      lines: vec![vec![]],
      x: 0,
      y: 0,
      row_off: 0,
      sub_off: 0,
      col_off: 0,
      dirty: false,
      eol: Eol::Lf,
      final_nl: false,
      readonly: false,
      base: None,
      undo: vec![],
      redo: vec![],
      yank: vec![],
      yank_linewise: true,
      recovery: None,
      marks: std::collections::HashMap::new(),
      lock: None,
      recovery_blocked: false,
      recovery_base: None,
      changes: 0,
      last_change: SystemTime::now(),
      last_insert_snapshot: false,
      want: 0,
      last_vx: 0,
      has_want: false,
      syn: synhl::SynCache::new(),
      raw: false,
      undo_off: false,
    }
  }
  fn open(path: PathBuf) -> io::Result<Self> {
    let path = normalize_path(&path);
    let mut b = Self::empty(Some(path.clone()));
    if path.exists() {
      if let Ok(m) = fs::metadata(&path) {
        if m.len() > max_open_bytes() {
          return Err(io::Error::new(io::ErrorKind::InvalidData,format!("file is {} MB, above the editing limit of {} MB (max_file_mb in ~/.kvi/config); the read-only viewer opens it",m.len()/1048576,max_open_bytes()/1048576)));
        }
      }
      let (bytes, fp) = read_stable(&path)?;
      let d = split_content(&bytes, FORCE_BINARY.load(Ordering::Relaxed))?;
      drop(bytes);
      b.lines = d.lines;
      b.eol = d.eol;
      b.final_nl = d.final_nl;
      b.raw = d.raw;
      b.base = Some(fp);
      b.readonly = fs::metadata(&path)
        .map(|m| m.permissions().readonly())
        .unwrap_or(false);
    }
    {
      let central = recovery_path(&path);
      let legacy = legacy_recovery_path(&path);
      b.recovery = Some(
        if !path_entry_exists(&central) && path_entry_exists(&legacy) {
          legacy
        } else {
          central
        },
      );
    }
    Ok(b)
  }
  fn snapshot(&self) -> Snapshot {
    Snapshot {
      lines: self.lines.clone(),
      final_newline: self.final_nl,
      x: self.x,
      y: self.y,
    }
  }
  fn push_undo(&mut self) {
    // Every snapshot is a full copy of the buffer, so the depth is bounded by a memory budget.
    let chars: usize = self.lines.iter().map(|l| l.len()).sum();
    let per = chars
      .saturating_mul(4)
      .saturating_add(self.lines.len().saturating_mul(24))
      .saturating_add(64);
    let depth = (UNDO_BUDGET_BYTES / per).min(UNDO_LIMIT);
    if depth == 0 {
      self.undo.clear();
      self.redo.clear();
      self.undo_off = true;
      return;
    }
    self.undo_off = false;
    self.undo.push(self.snapshot());
    while self.undo.len() > depth {
      self.undo.remove(0);
    }
    self.redo.clear();
  }
  fn changed(&mut self) {
    self.dirty = true;
    self.changes = self.changes.saturating_add(1);
    self.last_change = SystemTime::now();
  }
  fn len(&self) -> usize {
    self.lines.get(self.y).map(Vec::len).unwrap_or(0)
  }
  fn clamp(&mut self) {
    if self.lines.is_empty() {
      self.lines.push(vec![]);
    }
    self.y = self.y.min(self.lines.len() - 1);
    self.x = self.x.min(self.len());
  }
  fn undo(&mut self) {
    if let Some(s) = self.undo.pop() {
      let current = self.snapshot();
      self.redo.push(current);
      self.lines = s.lines;
      self.final_nl = s.final_newline;
      self.x = s.x;
      self.y = s.y;
      self.clamp();
      self.dirty = true;
      self.changes = self.changes.saturating_add(1);
      self.last_change = SystemTime::now();
    }
  }
  fn redo(&mut self) {
    if let Some(s) = self.redo.pop() {
      let current = self.snapshot();
      self.undo.push(current);
      self.lines = s.lines;
      self.final_nl = s.final_newline;
      self.x = s.x;
      self.y = s.y;
      self.clamp();
      self.dirty = true;
      self.changes = self.changes.saturating_add(1);
      self.last_change = SystemTime::now();
    }
  }
  // Used only after an explicit, confirmed :q!. Deletes the recovery file ONLY if it is byte-for-byte the one this session wrote.
  fn discard_own_recovery(&mut self) {
    let Some(p) = self.recovery.clone() else {
      return;
    };
    if self.recovery_blocked {
      return;
    }
    let Some(stamp) = self.recovery_base else {
      return;
    };
    if fs::symlink_metadata(&p)
      .map(|m| m.file_type().is_file())
      .unwrap_or(false)
      && fingerprint(&p).ok() == Some(stamp)
    {
      let _ = fs::remove_file(&p);
    }
  }
  fn recovery_data(&self) -> Option<Vec<u8>> {
    let p = self.path.as_ref()?;
    let _ = p;
    Some(encode_recovery(&Recovery {
      original: self.base,
      cursor_x: self.x,
      cursor_y: self.y,
      eol: self.eol,
      final_nl: self.final_nl,
      lines: self.lines.clone(),
      raw: self.raw,
    }))
  }
  fn autosave(&mut self) -> io::Result<()> {
    if !self.dirty || self.recovery_blocked {
      return Ok(());
    }
    let Some(path) = &self.recovery else {
      return Ok(());
    };
    let exists = path_entry_exists(path);
    if exists
      && !fs::symlink_metadata(path)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
    {
      return Err(io::Error::new(
        io::ErrorKind::InvalidData,
        "recovery path is not a regular file; preserved",
      ));
    }
    let expected = self.recovery_base;
    if exists && expected.is_none() {
      return Err(io::Error::new(io::ErrorKind::AlreadyExists,"recovery file appeared outside this editor; preserved instead of overwritten"));
    }
    if !exists && expected.is_some() {
      return Err(io::Error::new(io::ErrorKind::NotFound,"previous recovery file disappeared outside this editor; refusing to recreate over unknown state"));
    }
    let Some(lock) = &self.lock else {
      return Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "recovery lock is unavailable",
      ));
    };
    let owner = fs::read_to_string(lock).ok().and_then(|s| {
      s.trim()
        .strip_prefix("pid=")
        .and_then(|v| v.parse::<u32>().ok())
    });
    if owner != Some(process::id()) {
      return Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "recovery lock is missing or owned by another process",
      ));
    }
    let Some(data) = self.recovery_data() else {
      return Ok(());
    };
    atomic_write_private_locked(path, &data, lock, expected, !exists)?;
    self.recovery_base = fingerprint(path).ok();
    if let Some(t) = &self.path {
      write_meta(t, path);
    }
    self.changes = 0;
    self.last_change = SystemTime::now();
    Ok(())
  }
}

struct Editor {
  buffers: Vec<Buffer>,
  current: usize,
  mode: Mode,
  status: String,
  command: String,
  search: String,
  number: bool,
  overwrite: bool,
  pending: Option<char>,
  visual_anchor: Option<(usize, usize)>,
  history: Vec<String>,
  history_index: usize,
  last_change: Vec<Key>,
  recording: Vec<Key>,
  replaying: bool,
  running: bool,
  force_quit: bool,
  show_search: bool,
  confirm: Option<String>,
  prev: Vec<String>,
  prev_size: (usize, usize),
  prev_cursor: (usize, usize),
  syntax: bool,
  expandtab: bool,
  ai_url: String,
  ai_model: String,
  ai_tokens: usize,
  ai_rx: Option<std::sync::mpsc::Receiver<Result<String, String>>>,
  ai_ctx: Option<(usize, usize, usize, u64)>,
  ai_suggestion: Option<String>,
  wrap: bool,
  bar: bool,
  columns: Option<usize>,
  ai_provider: String,
  ai_key_env: String,
  ai_auto: bool,
  ai_delay: f64,
  ai_min_interval: f64,
  ai_last_key: std::time::Instant,
  ai_last_req: Option<std::time::Instant>,
  ai_edited: bool,
  ai_auto_req: bool,
  ai_ghost: bool,
  ai_notified: bool,
}
fn acquire_lock(path: &Path) -> Option<PathBuf> {
  let lock = append_suffix(&recovery_path(path), ".lock");
  for _ in 0..2 {
    match OpenOptions::new()
      .write(true)
      .create_new(true)
      .mode(0o600)
      .open(&lock)
    {
      Ok(mut f) => {
        if writeln!(f, "pid={}", process::id()).is_ok() && f.sync_all().is_ok()
        {
          drop(f);
          if let Some(parent) = lock.parent() {
            if let Ok(d) = File::open(parent) {
              let _ = d.sync_all();
            }
          }
          return Some(lock);
        }
        let _ = fs::remove_file(&lock);
        return None;
      }
      Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
        let text = fs::read_to_string(&lock).ok();
        let pid = text
          .as_deref()
          .and_then(|s| s.trim().strip_prefix("pid="))
          .and_then(|s| s.parse::<i32>().ok());
        if let Some(pid) = pid {
          let alive = unsafe { libc::kill(pid, 0) } == 0
            || io::Error::last_os_error().raw_os_error() != Some(libc::ESRCH);
          if !alive {
            if fs::remove_file(&lock).is_ok() {
              continue;
            }
          }
        }
        return None;
      }
      Err(_) => return None,
    }
  }
  None
}

impl Editor {
  fn new(paths: Vec<PathBuf>, start_line: usize) -> Self {
    let mut buffers = Vec::new();
    let mut load_error = None;
    if paths.is_empty() {
      buffers.push(Buffer::empty(None));
    } else {
      for p in paths {
        match Buffer::open(p.clone()) {
          Ok(b) => buffers.push(b),
          Err(err) => {
            load_error = Some(format!(
              "Cannot open {}: {err}; buffer left read-only",
              p.display()
            ));
            let mut b = Buffer::empty(Some(normalize_path(&p)));
            b.readonly = true;
            buffers.push(b);
          }
        }
      }
    }
    let mut e = Self {
      buffers,
      current: 0,
      mode: Mode::Normal,
      status: String::new(),
      command: String::new(),
      search: String::new(),
      number: false,
      overwrite: false,
      pending: None,
      visual_anchor: None,
      history: Vec::new(),
      history_index: 0,
      last_change: Vec::new(),
      recording: Vec::new(),
      replaying: false,
      running: true,
      force_quit: false,
      show_search: true,
      confirm: None,
      prev: Vec::new(),
      prev_size: (0, 0),
      prev_cursor: (0, 0),
      syntax: false,
      expandtab: true,
      ai_url: String::new(),
      ai_model: String::new(),
      ai_tokens: 256,
      ai_rx: None,
      ai_ctx: None,
      ai_suggestion: None,
      wrap: true,
      bar: true,
      columns: None,
      ai_provider: String::new(),
      ai_key_env: String::new(),
      ai_auto: false,
      ai_delay: 1.5,
      ai_min_interval: 3.0,
      ai_last_key: std::time::Instant::now(),
      ai_last_req: None,
      ai_edited: false,
      ai_auto_req: false,
      ai_ghost: false,
      ai_notified: false,
    };
    let max_line = e.buf().lines.len().saturating_sub(1);
    e.buf_mut().y = start_line.saturating_sub(1).min(max_line);
    e.buf_mut().clamp();
    e.status =
      load_error.unwrap_or_else(|| "KVI ready — :help for help".into());
    e
  }
  fn buf(&self) -> &Buffer {
    &self.buffers[self.current]
  }
  fn buf_mut(&mut self) -> &mut Buffer {
    &mut self.buffers[self.current]
  }
  fn msg(&mut self, s: impl Into<String>) {
    self.status = s.into();
  }
  fn current_path(&self) -> String {
    self
      .buf()
      .path
      .as_ref()
      .map(|p| p.display().to_string())
      .unwrap_or_else(|| "[No Name]".into())
  }
  fn save_undo(&mut self) {
    self.buf_mut().push_undo();
  }
  fn save_undo_edit(&mut self) {
    let insert = self.mode == Mode::Insert;
    let b = self.buf_mut();
    if insert {
      if !b.last_insert_snapshot {
        b.push_undo();
        b.last_insert_snapshot = true;
      }
    } else {
      b.push_undo();
    }
  }
  fn move_to(&mut self, y: usize, x: usize) {
    let mode = self.mode;
    let b = self.buf_mut();
    b.y = y.min(b.lines.len().saturating_sub(1));
    let max_x = if mode == Mode::Insert {
      b.len()
    } else {
      b.len().saturating_sub(1)
    };
    b.x = x.min(max_x);
    b.clamp();
    if b.dirty {
      b.last_change = SystemTime::now();
    }
  }
  fn insert_char(&mut self, c: char) {
    self.save_undo_edit();
    let b = self.buf_mut();
    b.lines[b.y].insert(b.x, c);
    b.x += 1;
    b.changed();
  }
  fn newline(&mut self) {
    self.save_undo_edit();
    let b = self.buf_mut();
    let at_end = b.x == b.lines[b.y].len() && b.y + 1 == b.lines.len();
    let tail = b.lines[b.y].split_off(b.x);
    b.y += 1;
    b.x = 0;
    b.lines.insert(b.y, tail);
    if at_end {
      b.final_nl = true;
    }
    b.changed();
  }
  fn backspace(&mut self) {
    let (x, y) = (self.buf().x, self.buf().y);
    if x > 0 {
      self.save_undo_edit();
      let b = self.buf_mut();
      b.x -= 1;
      b.lines[b.y].remove(b.x);
      b.changed();
    } else if y > 0 {
      self.save_undo_edit();
      let b = self.buf_mut();
      let cur = b.lines.remove(y);
      b.y -= 1;
      b.x = b.lines[b.y].len();
      b.lines[b.y].extend(cur);
      b.changed();
    }
  }
  fn delete_char(&mut self) {
    let (x, y) = (self.buf().x, self.buf().y);
    let mode = self.mode;
    if x < self.buf().len() {
      self.save_undo_edit();
      let b = self.buf_mut();
      b.lines[y].remove(x);
      if mode != Mode::Insert {
        b.x = b.x.min(b.len().saturating_sub(1));
      }
      b.changed();
    } else if y + 1 < self.buf().lines.len() {
      self.save_undo_edit();
      let b = self.buf_mut();
      let next = b.lines.remove(y + 1);
      b.lines[y].extend(next);
      if mode != Mode::Insert {
        b.x = b.x.min(b.len().saturating_sub(1));
      }
      b.changed();
    }
  }
  fn delete_lines(&mut self, start: usize, end: usize) {
    let n = self.buf().lines.len();
    if n == 0 {
      return;
    }
    let a = start.min(n - 1);
    let z = end.min(n - 1).max(a);
    self.save_undo();
    let b = self.buf_mut();
    b.yank = b.lines[a..=z].to_vec();
    b.yank_linewise = true;
    b.lines.drain(a..=z);
    if b.lines.is_empty() {
      b.lines.push(vec![]);
    }
    b.y = a.min(b.lines.len() - 1);
    b.x = 0;
    b.changed();
  }
  fn paste(&mut self, after: bool) {
    if self.buf().yank.is_empty() {
      return;
    }
    self.save_undo();
    let b = self.buf_mut();
    let data = b.yank.clone();
    if b.yank_linewise {
      let at = if after {
        (b.y + 1).min(b.lines.len())
      } else {
        b.y
      };
      for (i, l) in data.into_iter().enumerate() {
        b.lines.insert(at + i, l);
      }
      b.y = at;
      b.x = 0;
    } else {
      let mut chars = Vec::new();
      for (i, line) in data.iter().enumerate() {
        if i > 0 {
          chars.push('\n');
        }
        chars.extend(line.iter().copied());
      }
      let mut y = b.y;
      let mut x = (b.x + (if after { 1 } else { 0 })).min(b.lines[y].len());
      for c in chars {
        if c == '\n' {
          let tail = b.lines[y].split_off(x);
          y += 1;
          b.lines.insert(y, tail);
          x = 0;
        } else {
          b.lines[y].insert(x, c);
          x += 1;
        }
      }
      b.y = y;
      b.x = x;
    }
    b.changed();
  }
  fn undo(&mut self) {
    self.buf_mut().undo();
    self.msg("Undo");
  }
  fn redo(&mut self) {
    self.buf_mut().redo();
    self.msg("Redo");
  }
  fn move_left(&mut self) {
    let b = self.buf_mut();
    if b.x > 0 {
      b.x -= 1;
      if b.dirty {
        b.last_change = SystemTime::now();
      }
    }
  }
  fn move_right(&mut self) {
    let b = self.buf_mut();
    if b.x + 1 < b.len() {
      b.x += 1;
      if b.dirty {
        b.last_change = SystemTime::now();
      }
    }
  }
  fn vertical(&mut self, delta: isize) {
    let mode = self.mode;
    let b = self.buf_mut();
    if !b.has_want || b.x != b.last_vx {
      b.want = b.x;
    } // desired column survives short lines
    b.has_want = true;
    let y = (b.y as isize + delta)
      .clamp(0, b.lines.len().saturating_sub(1) as isize) as usize;
    b.y = y;
    let max_x = if mode == Mode::Insert {
      b.len()
    } else {
      b.len().saturating_sub(1)
    };
    b.x = b.want.min(max_x);
    b.last_vx = b.x;
    if b.dirty {
      b.last_change = SystemTime::now();
    }
  }
  fn word_forward(&mut self) {
    let mut y = self.buf().y;
    let mut x = self.buf().x;
    let lines = &self.buf().lines;
    let total = lines.len();
    for _ in 0..(total + 1) {
      while y < total && x >= lines[y].len() {
        y += 1;
        x = 0;
      }
      if y >= total {
        y = total - 1;
        x = lines[y].len();
        break;
      }
      while x < lines[y].len()
        && (lines[y][x].is_alphanumeric() || lines[y][x] == '_')
      {
        x += 1;
      }
      while x < lines[y].len()
        && !lines[y][x].is_alphanumeric()
        && lines[y][x] != '_'
      {
        x += 1;
      }
      if x < lines[y].len() {
        break;
      }
      y += 1;
      x = 0;
    }
    self.move_to(y, x);
  }
  fn word_backward(&mut self) {
    let mut y = self.buf().y;
    let mut x = self.buf().x;
    if x > 0 {
      x -= 1;
    } else if y > 0 {
      y -= 1;
      x = self.buf().lines[y].len().saturating_sub(1);
    }
    loop {
      let l = &self.buf().lines[y];
      while x > 0 && !l[x].is_alphanumeric() && l[x] != '_' {
        x -= 1;
      }
      while x > 0 && (l[x - 1].is_alphanumeric() || l[x - 1] == '_') {
        x -= 1;
      }
      if x > 0 || y == 0 {
        break;
      }
      y -= 1;
      x = self.buf().lines[y].len().saturating_sub(1);
    }
    self.move_to(y, x);
  }
  fn enter_insert(&mut self) {
    self.mode = Mode::Insert;
    self.buf_mut().last_insert_snapshot = false;
    self.msg("-- INSERT --");
  }
  fn enter_insert_grouped(&mut self) {
    self.mode = Mode::Insert;
    self.buf_mut().last_insert_snapshot = true;
    self.msg("-- INSERT --");
  }
  fn change_line(&mut self) {
    let y = self.buf().y;
    self.save_undo();
    let b = self.buf_mut();
    b.yank = vec![b.lines[y].clone()];
    b.yank_linewise = true;
    b.lines[y].clear();
    b.x = 0;
    b.changed();
    self.enter_insert_grouped();
  }
  fn change_word(&mut self, inner: bool) {
    let y = self.buf().y;
    let line = &self.buf().lines[y];
    if line.is_empty() {
      self.enter_insert();
      return;
    }
    let x = self.buf().x.min(line.len() - 1);
    let mut a = x;
    let mut z = x + 1;
    if inner {
      while a > 0 && (line[a - 1].is_alphanumeric() || line[a - 1] == '_') {
        a -= 1;
      }
      while z < line.len() && (line[z].is_alphanumeric() || line[z] == '_') {
        z += 1;
      }
    } else {
      while z < line.len() && (line[z].is_alphanumeric() || line[z] == '_') {
        z += 1;
      }
    }
    if z > a {
      self.save_undo();
      let b = self.buf_mut();
      b.yank = vec![b.lines[y][a..z].to_vec()];
      b.yank_linewise = false;
      b.lines[y].drain(a..z);
      b.x = a;
      b.changed();
      self.enter_insert_grouped();
      return;
    }
    self.enter_insert();
  }
  fn search(&mut self, reverse: bool) {
    if self.search.is_empty() {
      self.msg("No previous search pattern");
      return;
    }
    let re = match Regex::new(&self.search) {
      Ok(r) => r,
      Err(e) => {
        self.msg(format!("Invalid regex: {e}"));
        return;
      }
    };
    let lines = self.buf().lines.clone();
    let y0 = self.buf().y;
    let x0 = self.buf().x;
    let mut all = String::new();
    let mut cursor = 0usize;
    for (y, line) in lines.iter().enumerate() {
      if y < y0 {
        for c in line {
          all.push(*c);
        }
        all.push('\n');
        cursor = all.len();
      } else if y == y0 {
        for c in line.iter().take(x0) {
          all.push(*c);
        }
        cursor = all.len();
        for c in line.iter().skip(x0) {
          all.push(*c);
        }
        if y + 1 < lines.len() {
          all.push('\n');
        }
      } else {
        for c in line {
          all.push(*c);
        }
        if y + 1 < lines.len() {
          all.push('\n');
        }
      }
    }
    let char_len = lines[y0].get(x0).map(|c| c.len_utf8()).unwrap_or(0);
    let start = (cursor + char_len).min(all.len());
    let found = if reverse {
      re.find_iter(&all[..cursor])
        .last()
        .map(|m| (m.start(), m.end()))
        .or_else(|| {
          re.find_iter(&all[cursor..])
            .last()
            .map(|m| (cursor + m.start(), cursor + m.end()))
        })
    } else {
      re.find_at(&all, start)
        .map(|m| (m.start(), m.end()))
        .or_else(|| re.find(&all[..start]).map(|m| (m.start(), m.end())))
    };
    if let Some((pos, _)) = found {
      let before = &all[..pos];
      let y = before.bytes().filter(|b| *b == b'\n').count();
      let x = before.rsplit('\n').next().unwrap_or("").chars().count();
      self.move_to(y, x);
      self.msg(format!("/{}/", self.search));
    } else {
      self.msg(format!("Pattern not found: {}", self.search));
    }
  }
  fn search_word(&mut self, reverse: bool) {
    let line = &self.buf().lines[self.buf().y];
    if line.is_empty() {
      return;
    }
    let mut x = self.buf().x.min(line.len() - 1);
    if !line[x].is_alphanumeric() && line[x] != '_' {
      self.msg("Cursor is not on a word");
      return;
    }
    let mut a = x;
    let mut z = x + 1;
    while a > 0 && (line[a - 1].is_alphanumeric() || line[a - 1] == '_') {
      a -= 1;
    }
    while z < line.len() && (line[z].is_alphanumeric() || line[z] == '_') {
      z += 1;
    }
    let word: String = line[a..z].iter().collect();
    self.search = regex::escape(&word);
    self.show_search = true;
    self.search(reverse);
  }
  fn save_file(&mut self, name: Option<&str>, force: bool) -> bool {
    let target = match name {
      Some(s) if !s.is_empty() => PathBuf::from(s),
      _ => match self.buf().path.clone() {
        Some(p) => p,
        None => {
          self.msg("No filename: use :w FILE");
          return false;
        }
      },
    };
    let target = if target.exists()
      || fs::symlink_metadata(&target)
        .map(|m| m.file_type().is_symlink())
        .unwrap_or(false)
    {
      match fs::canonicalize(&target) {
        Ok(p) => p,
        Err(e) => {
          self.msg(format!("Cannot resolve target path: {e}"));
          return false;
        }
      }
    } else {
      let parent = target
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."));
      match (fs::canonicalize(parent), target.file_name()) {
        (Ok(p), Some(n)) => p.join(n),
        _ => target.clone(),
      }
    };
    let (
      readonly,
      buffer_path,
      base,
      content,
      old_recovery,
      old_lock,
      recovery_blocked,
      old_recovery_stamp,
    ) = {
      let b = self.buf();
      (
        b.readonly,
        b.path.clone().map(|p| fs::canonicalize(&p).unwrap_or(p)),
        b.base,
        to_file_bytes(&serialize(&b.lines, b.eol, b.final_nl), b.raw),
        b.recovery.clone(),
        b.lock.clone(),
        b.recovery_blocked,
        b.recovery.as_ref().and_then(|p| fingerprint(p).ok()),
      )
    };
    if readonly && !force {
      self.msg("Read-only file; use :w! to force");
      return false;
    }
    let target_exists = target.exists();
    let now = if target_exists {
      match fingerprint(&target) {
        Ok(fp) => Some(fp),
        Err(e) => {
          self.msg(format!("Cannot safely fingerprint target: {e}"));
          return false;
        }
      }
    } else {
      None
    };
    let same_target = buffer_path.as_ref().is_some_and(|p| p == &target);
    let external_conflict =
      same_target && (base != now || (base.is_none() && target_exists));
    if external_conflict && !force {
      self.msg("File changed externally (or disappeared); inspect it, then use :w! to overwrite");
      return false;
    }
    if same_target
      && !self.buf().dirty
      && base.is_some()
      && base == now
      && !force
    {
      self.msg("Already up to date; no write needed");
      return true;
    }
    if external_conflict && force {
      let question = if target_exists {
        "The original changed outside KVI. A file~ backup will be kept. Overwrite the external version anyway? [y/N] "
      } else {
        "The original disappeared outside KVI. Recreate it from this buffer? [y/N] "
      };
      let answer = self.prompt(question);
      if !answer.eq_ignore_ascii_case("y") {
        self.msg("Overwrite cancelled; external state preserved");
        return false;
      }
    }
    if !same_target && target.exists() {
      let answer=self.prompt(&format!("Target {} already exists. Overwrite it? A backup will be created if possible. [y/N] ",target.display()));
      if !answer.eq_ignore_ascii_case("y") {
        self.msg("Write cancelled; target preserved");
        return false;
      }
    }
    let new_recovery = recovery_path(&target);
    if old_recovery.as_ref() != Some(&new_recovery)
      && path_entry_exists(&new_recovery)
    {
      self.msg(format!("Target has an existing recovery file {}; inspect it before overwriting",new_recovery.display()));
      return false;
    }
    if recovery_blocked
      && old_recovery.as_ref().is_some_and(|p| path_entry_exists(p))
    {
      let answer=self.prompt("A previous recovery file is being preserved. Saving this buffer will discard it. Continue? [y/N] ");
      if !answer.eq_ignore_ascii_case("y") {
        self.msg("Save cancelled; recovery file preserved");
        return false;
      }
    }
    let new_lock = if old_recovery.as_ref() == Some(&new_recovery) {
      old_lock
        .clone()
        .filter(|l| l.exists())
        .or_else(|| acquire_lock(&target))
    } else {
      match acquire_lock(&target) {
        Some(l) => Some(l),
        None => {
          self.msg("Target is locked by another KVI instance or recovery lock cannot be acquired");
          return false;
        }
      }
    };
    let lock_path = append_suffix(&new_recovery, ".lock");
    if same_target && new_lock.is_none() && lock_path.exists() {
      self.msg("Another KVI instance may own this file; refusing to overwrite its live buffer");
      return false;
    }
    if same_target && old_lock.is_none() && new_lock.is_none() && !force {
      self.msg("Cannot verify exclusive editing lock; use :w! only after checking other KVI instances");
      return false;
    }
    if target.exists() {
      let backup = backup_path(&target);
      if path_entry_exists(&backup) {
        if let Some(l) = &new_lock {
          if old_lock.as_ref() != Some(l) {
            let _ = fs::remove_file(l);
          }
        }
        self.msg(format!("All backup names appear occupied; refusing to overwrite any existing backup ({})",backup.display()));
        return false;
      }
      let (old, backup_fp) = match read_stable(&target) {
        Ok(v) => v,
        Err(e) => {
          if let Some(l) = &new_lock {
            if old_lock.as_ref() != Some(l) {
              let _ = fs::remove_file(l);
            }
          }
          self
            .msg(format!("Cannot read original consistently for backup: {e}"));
          return false;
        }
      };
      if Some(backup_fp) != now {
        if let Some(l) = &new_lock {
          if old_lock.as_ref() != Some(l) {
            let _ = fs::remove_file(l);
          }
        }
        self.msg("Target changed while backup was prepared; original and backup preserved");
        return false;
      }
      let old_permissions = match fs::metadata(&target) {
        Ok(m) => m.permissions(),
        Err(e) => {
          if let Some(l) = &new_lock {
            if old_lock.as_ref() != Some(l) {
              let _ = fs::remove_file(l);
            }
          }
          self.msg(format!("Cannot read original permissions for backup: {e}"));
          return false;
        }
      };
      if let Err(e) =
        atomic_write_with_permissions(&backup, &old, old_permissions)
      {
        if let Some(l) = &new_lock {
          if old_lock.as_ref() != Some(l) {
            let _ = fs::remove_file(l);
          }
        }
        self.msg(format!(
          "Cannot create backup {} without replacing an existing file: {e}",
          backup.display()
        ));
        return false;
      }
    }
    if same_target && !force && fingerprint(&target).ok() != base {
      if let Some(l) = &new_lock {
        if old_lock.as_ref() != Some(l) {
          let _ = fs::remove_file(l);
        }
      }
      self.msg("File changed during save preparation; original preserved, retry after inspection");
      return false;
    }
    let expected = if target_exists { now } else { None };
    let expect_missing = !target_exists;
    if let Err(e) =
      atomic_write_checked(&target, &content, expected, expect_missing)
    {
      if let Some(l) = &new_lock {
        if old_lock.as_ref() != Some(l) {
          let _ = fs::remove_file(l);
        }
      }
      self.msg(format!("Write failed; buffer retained: {e}"));
      return false;
    }
    let fp = fingerprint(&target).ok();
    prune_backups(&target);
    {
      let b = self.buf_mut();
      b.path = Some(target.clone());
      b.recovery = Some(new_recovery.clone());
      b.lock = new_lock.clone();
      b.base = fp;
      b.dirty = false;
      b.readonly = false;
      b.recovery_blocked = false;
      b.recovery_base = None;
      b.changes = 0;
      b.last_insert_snapshot = false;
    }
    let mut recovery_warning = false;
    if let Some(r) = old_recovery {
      if path_entry_exists(&r) {
        if old_recovery_stamp.is_some()
          && fingerprint(&r).ok() == old_recovery_stamp
        {
          if fs::remove_file(&r).is_err() {
            recovery_warning = true;
            if r == new_recovery {
              self.buf_mut().recovery_blocked = true;
              self.buf_mut().recovery_base = old_recovery_stamp;
            }
          }
        } else {
          recovery_warning = true;
          if r == new_recovery {
            self.buf_mut().recovery_blocked = true;
            self.buf_mut().recovery_base = fingerprint(&r).ok();
          }
        }
      }
    }
    if let Some(l) = old_lock {
      if Some(l.clone()) != new_lock {
        let _ = fs::remove_file(l);
      }
    }
    self.msg(if recovery_warning {
      format!(
        "\"{}\" written; WARNING: changed recovery file preserved",
        target.display()
      )
    } else if new_lock.is_none() {
      format!(
        "\"{}\" written; WARNING: recovery lock unavailable",
        target.display()
      )
    } else {
      format!(
        "\"{}\" written; previous version kept in ~/.kvi/file_backups",
        target.display()
      )
    });
    true
  }
  fn acquire_recovery_lock(&mut self) {
    for b in &mut self.buffers {
      if b.recovery.is_some() {
        if let Some(path) = &b.path {
          b.lock = acquire_lock(path);
          if b.lock.is_none() {
            self.status=format!("Recovery autosave unavailable for {} (another editor or stale lock)",path.display());
          }
        }
      }
    }
  }
  fn autosave(&mut self) {
    for b in &mut self.buffers {
      let big = b.lines.len() > 100_000;
      let idle = b.last_change.elapsed().unwrap_or_default()
        >= (if big {
          Duration::from_secs(15)
        } else {
          AUTOSAVE_IDLE
        });
      if b.dirty
        && (b.changes >= (if big { 100 } else { AUTOSAVE_EVERY }) || idle)
      {
        if b.lock.is_some() {
          if let Err(e) = b.autosave() {
            self.status = format!("Recovery save failed: {e}");
          }
        } else if self.status.is_empty() {
          self.status =
            "Warning: this buffer has no recovery lock; autosave disabled"
              .into();
        }
      }
    }
  }

  // Reads and validates the recovery file of the current buffer.
  // Returns None silently when there is none; sets recovery_blocked + a message when it must be preserved untouched.
  fn read_recovery(
    &mut self,
  ) -> Option<(PathBuf, Recovery, Fingerprint, bool)> {
    let path = self.buf().recovery.clone()?;
    let meta = fs::symlink_metadata(&path).ok()?;
    if !meta.file_type().is_file() {
      self.buf_mut().recovery_blocked = true;
      self.msg("Recovery path is not a regular file (possibly a symlink); preserved for manual inspection");
      return None;
    }
    let lock_path = append_suffix(&path, ".lock");
    if self.buf().lock.is_none() && lock_path.exists() {
      self.buf_mut().recovery_blocked = true;
      self.msg("A recovery lock exists and may belong to a live KVI process; recovery was not opened to avoid racing it");
      return None;
    }
    let (bytes, stamp) = match read_stable(&path) {
      Ok(v) => v,
      Err(e) => {
        self.buf_mut().recovery_blocked = true;
        self.msg(format!(
          "Recovery file cannot be read consistently: {e}; preserved"
        ));
        return None;
      }
    };
    let r = match decode_recovery(&bytes) {
      Ok(r) => r,
      Err(e) => {
        self.buf_mut().recovery_blocked = true;
        self.msg(format!(
          "Recovery file is invalid: {e}; preserved at {}",
          path.display()
        ));
        return None;
      }
    };
    let current_path = self.buf().path.clone();
    let current = current_path.as_ref().and_then(|p| fingerprint(p).ok());
    let current_exists =
      current_path.as_ref().is_some_and(|p| path_entry_exists(p));
    // Compare CONTENT (length + hash), not timestamps: a plain `touch` must not make a valid recovery look foreign.
    let matches = match r.original {
      Some(fp) => current.is_some_and(|c| c.len == fp.len && c.hash == fp.hash),
      None => !current_exists,
    };
    Some((path, r, stamp, matches))
  }
  fn apply_recovery(
    &mut self,
    r: Recovery,
    stamp: Fingerprint,
    base: Option<Fingerprint>,
  ) {
    let b = self.buf_mut();
    b.push_undo(); // `u` brings back the text as it was before the recovery was applied
    b.lines = r.lines;
    b.x = r.cursor_x;
    b.y = r.cursor_y;
    b.base = base;
    b.eol = r.eol;
    b.final_nl = r.final_nl;
    b.raw = r.raw;
    b.dirty = true;
    b.recovery_blocked = false;
    b.recovery_base = Some(stamp);
    b.last_insert_snapshot = false;
    b.clamp();
    b.x = b.x.min(b.len().saturating_sub(1));
  }
  // Startup / :e path: never asks anything.
  fn auto_recover(&mut self) {
    let Some((_path, r, stamp, matches)) = self.read_recovery() else {
      return;
    };
    if !matches {
      self.buf_mut().recovery_blocked = true;
      self.msg("Unsaved recovery data exists, but the file changed since it was saved. Nothing was loaded or deleted; review it with :recover");
      return;
    }
    let base = self.buf().base;
    self.apply_recovery(r, stamp, base);
    self.msg("Recovered unsaved changes from a previous session (file on disk untouched). :w keeps them, u undoes the recovery, :q! discards");
  }
  fn startup_recovery(&mut self) {
    for i in 0..self.buffers.len() {
      self.current = i;
      self.auto_recover();
    }
    self.current = 0;
    let own: Vec<PathBuf> = self
      .buffers
      .iter()
      .filter_map(|b| b.recovery.clone())
      .collect();
    let others = pending_recoveries()
      .into_iter()
      .filter(|(p, _)| !own.contains(p))
      .count();
    if others > 0 {
      let note = format!(
        "{others} other file(s) have unsaved recovery data (:recover to list)"
      );
      if self.status.is_empty() || self.status.starts_with("KVI ready") {
        self.msg(note);
      }
    }
  }
  fn recover_cmd(&mut self) {
    let has = self
      .buf()
      .recovery
      .as_ref()
      .is_some_and(|p| path_entry_exists(p));
    if has {
      self.offer_recovery();
      return;
    }
    let list = pending_recoveries();
    if list.is_empty() {
      self.msg("No pending recovery data");
      return;
    }
    let names = list
      .iter()
      .map(|(_, o)| o.clone())
      .collect::<Vec<_>>()
      .join(" | ");
    self.msg(format!("Pending recovery ({}): {names} -- open a file with :e FILE to load its recovery",list.len()));
  }
  // Explicit :recover for the current buffer: shows the facts and asks before replacing anything.
  fn offer_recovery(&mut self) {
    let Some((path, r, recovery_stamp, matches)) = self.read_recovery() else {
      return;
    };
    let current_path = self.buf().path.clone();
    let current = current_path.as_ref().and_then(|p| fingerprint(p).ok());
    let recovery_time = timestamp_secs(&path);
    let original_time = r
      .original
      .map(|f| (f.modified / 1_000_000_000).to_string())
      .unwrap_or_else(|| "no original".into());
    let current_time = current_path
      .as_ref()
      .map(|p| timestamp_secs(p))
      .unwrap_or_else(|| "no original".into());
    let recovery_size = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
    let recorded_size = r
      .original
      .map(|f| f.len.to_string())
      .unwrap_or_else(|| "none".into());
    let current_size = current
      .map(|f| f.len.to_string())
      .unwrap_or_else(|| "missing/unreadable".into());
    let replacing = if self.buf().dirty {
      " This will REPLACE the current buffer, including its unsaved edits (u can undo it)."
    } else {
      ""
    };
    self.confirm=Some(format!("Recovery {} (mtime {recovery_time}, {recovery_size} bytes); original snapshot (mtime {original_time}, {recorded_size} bytes); current original (mtime {current_time}, {current_size} bytes). {}. Recover into memory?{} [y/N]",path.display(),if matches{"matches recorded version"}else{"DIFFERS from recorded version or is missing"},replacing));
    self.render();
    let answer = read_key().unwrap_or(Key::Escape);
    self.confirm = None;
    if matches!(answer, Key::Char('y' | 'Y')) {
      if !fs::symlink_metadata(&path)
        .map(|m| m.file_type().is_file())
        .unwrap_or(false)
        || fingerprint(&path).ok() != Some(recovery_stamp)
      {
        self.buf_mut().recovery_blocked = true;
        self.msg("Recovery file changed while confirmation was pending; nothing restored");
        return;
      }
      let base = if matches { current } else { r.original };
      self.apply_recovery(r, recovery_stamp, base);
      self.msg("Recovered into memory only. Original untouched; save explicitly when ready.");
    } else {
      self.buf_mut().recovery_blocked = true;
      self.msg("Recovery left untouched. It will not be overwritten by autosave; use :recover or :recover-as FILE.");
    }
  }
  fn insert_tab(&mut self) {
    if self.expandtab && !needs_hard_tabs(self.buf().path.as_deref()) {
      let ts = tabstop();
      let col = display_col(&self.buf().lines[self.buf().y], self.buf().x);
      let n = ts - (col % ts); // spaces up to the next tab stop
      self.save_undo_edit();
      let b = self.buf_mut();
      for _ in 0..n {
        b.lines[b.y].insert(b.x, ' ');
        b.x += 1;
      }
      b.changed();
    } else {
      self.insert_char('\t');
    }
  }
  fn read_hex(&mut self, digits: usize) -> Option<u32> {
    let mut v = 0u32;
    for _ in 0..digits {
      match read_key() {
        Ok(Key::Char(c)) => match c.to_digit(16) {
          Some(d) => v = v * 16 + d,
          None => return None,
        },
        _ => return None,
      }
    }
    Some(v)
  }
  // Ctrl-V: insert the next key literally (Tab, ^M, ^@ ...), or xHH for a byte, uHHHH for a code point.
  fn insert_literal(&mut self) {
    self.msg("^V  (key, xHH byte, uHHHH)");
    self.render();
    let k = read_key().unwrap_or(Key::Escape);
    let raw = self.buf().raw;
    let ch = match k {
      Key::Ctrl(c) => Some(((c as u8) & 0x1f) as char),
      Key::Char('\t') => Some('\t'),
      Key::Enter => Some('\r'),
      Key::Escape => Some('\x1b'),
      Key::Backspace => Some('\x7f'),
      Key::Char('x') | Key::Char('X') => self.read_hex(2).map(|v| {
        let b = v as u8;
        if b >= 0x80 && raw {
          raw_char(b)
        } else {
          b as char
        }
      }),
      Key::Char('u') | Key::Char('U') => {
        self.read_hex(4).and_then(char::from_u32)
      }
      Key::Char(c) => Some(c),
      _ => None,
    };
    self.msg("");
    if let Some(c) = ch {
      self.insert_char(c);
    }
  }
  fn set_syntax(&mut self, on: bool) {
    self.syntax = on && cfg!(feature = "syntax");
    for b in &mut self.buffers {
      b.syn.reset();
    }
  }
  fn settings_line(&self) -> String {
    format!(
      "tabstop={} {} {} {} {} columns={} syntax={} ai_auto={}",
      tabstop(),
      if self.expandtab {
        "expandtab"
      } else {
        "noexpandtab"
      },
      if self.number { "number" } else { "nonumber" },
      if self.wrap { "wrap" } else { "nowrap" },
      if self.bar { "bar" } else { "nobar" },
      self
        .columns
        .map(|c| c.to_string())
        .unwrap_or_else(|| "auto".to_string()),
      if self.syntax { "on" } else { "off" },
      if self.ai_auto { "on" } else { "off" }
    )
  }
  // :set  |  :set tabstop=N  expandtab  noexpandtab  number  nonumber  syntax  nosyntax   (session only; :saveconfig persists)
  fn set_cmd(&mut self, args: &[&str]) {
    if args.is_empty() {
      let s = self.settings_line();
      self.msg(s);
      return;
    }
    let mut notes: Vec<String> = Vec::new();
    for a in args {
      let a = *a;
      let (key, val) = match a.split_once('=') {
        Some((k, v)) => (k, Some(v)),
        None => (a, None),
      };
      match (canonical(key), val) {
        ("tabstop", Some(v)) => match v.parse::<usize>() {
          Ok(n) if (1..=16).contains(&n) => set_tabstop(n),
          _ => notes.push(format!("tabstop must be 1-16, got {v}")),
        },
        ("expandtab", None) => self.expandtab = true,
        ("noexpandtab" | "noet", None) => self.expandtab = false,
        ("number", None) => self.number = true,
        ("nonumber" | "nonu", None) => self.number = false,
        ("syntax", None) => {
          if cfg!(feature = "syntax") {
            self.set_syntax(true);
          } else {
            notes.push("this build has no syntax support".to_string());
          }
        }
        ("wrap", None) => self.wrap = true,
        ("nowrap", None) => self.wrap = false,
        ("bar", None) => self.bar = true,
        ("nobar", None) => self.bar = false,
        ("columns", Some(v)) => {
          if v == "auto" {
            self.columns = None;
          } else {
            match v.parse::<usize>() {
              Ok(n) if (20..=500).contains(&n) => self.columns = Some(n),
              _ => {
                notes.push(format!("columns must be auto or 20-500, got {v}"))
              }
            }
          }
        }
        ("ai_auto", None) => self.ai_auto = true,
        ("noai_auto", None) => self.ai_auto = false,
        ("ai_delay", Some(v)) => match v.parse::<f64>() {
          Ok(n) if (0.2..=600.0).contains(&n) => self.ai_delay = n,
          _ => notes.push(format!("ai_delay must be 0.2-600 seconds, got {v}")),
        },
        ("ai_min_interval", Some(v)) => match v.parse::<f64>() {
          Ok(n) if (0.0..=3600.0).contains(&n) => self.ai_min_interval = n,
          _ => notes
            .push(format!("ai_min_interval must be 0-3600 seconds, got {v}")),
        },
        ("nosyntax", None) => self.set_syntax(false),
        _ => notes.push(format!("unknown option: {a}")),
      }
    }
    let s = if notes.is_empty() {
      self.settings_line()
    } else {
      notes.join("; ")
    };
    self.msg(s);
  }
  // Reads ~/.kvi/config at startup. Returns a warning to show, never fails the editor.
  fn load_config(&mut self) -> Option<String> {
    let p = config_path()?;
    let text = match fs::read_to_string(&p) {
      Ok(t) => t,
      Err(e) if e.kind() == io::ErrorKind::NotFound => return None,
      Err(e) => return Some(format!("config {}: {e}", p.display())),
    };
    let mut warn: Vec<String> = Vec::new();
    for (n, raw) in text.lines().enumerate() {
      let line = raw.trim();
      if line.is_empty() || line.starts_with('#') {
        continue;
      }
      let (k, v) = match line.split_once('=') {
        Some((k, v)) => (k.trim(), v.trim()),
        None => match line.split_once(char::is_whitespace) {
          Some((k, v)) => (k.trim(), v.trim()),
          None => (line, ""),
        },
      };
      match canonical(k) {
        "tabstop" => match v.parse::<usize>() {
          Ok(x) if (1..=16).contains(&x) => set_tabstop(x),
          _ => warn.push(format!("line {}: tabstop must be 1-16", n + 1)),
        },
        "expandtab" => match parse_bool(v) {
          Some(b) => self.expandtab = b,
          None => warn.push(format!("line {}: expandtab needs on/off", n + 1)),
        },
        "number" => match parse_bool(v) {
          Some(b) => self.number = b,
          None => warn.push(format!("line {}: number needs on/off", n + 1)),
        },
        "syntax" => match parse_bool(v) {
          Some(b) => self.syntax = b && cfg!(feature = "syntax"),
          None => warn.push(format!("line {}: syntax needs on/off", n + 1)),
        },
        "wrap" => match parse_bool(v) {
          Some(b) => self.wrap = b,
          None => warn.push(format!("line {}: wrap needs on/off", n + 1)),
        },
        "bar" => match parse_bool(v) {
          Some(b) => self.bar = b,
          None => warn.push(format!("line {}: bar needs on/off", n + 1)),
        },
        "columns" => {
          if v.eq_ignore_ascii_case("auto") {
            self.columns = None;
          } else {
            match v.parse::<usize>() {
              Ok(x) if (20..=500).contains(&x) => self.columns = Some(x),
              _ => warn.push(format!(
                "line {}: columns must be auto or 20-500",
                n + 1
              )),
            }
          }
        }
        "max_file_mb" => match v.parse::<u64>() {
          Ok(x) if x > 0 => {}
          _ => warn.push(format!(
            "line {}: max_file_mb must be a positive number",
            n + 1
          )),
        },
        "syntax_max_lines" => match v.parse::<usize>() {
          Ok(x) if (1000..=100_000_000).contains(&x) => {
            SYNTAX_MAX_LINES.store(x, Ordering::Relaxed)
          }
          _ => warn.push(format!(
            "line {}: syntax_max_lines must be 1000-100000000",
            n + 1
          )),
        },
        "chunk_mb" => match v.parse::<u64>() {
          Ok(x) if (1..=1024).contains(&x) => {
            CHUNK_MB.store(x, Ordering::Relaxed)
          }
          _ => warn.push(format!("line {}: chunk_mb must be 1-1024", n + 1)),
        },
        "ai_provider" => match v.to_ascii_lowercase().as_str() {
          "openai" | "anthropic" | "gemini" => {
            self.ai_provider = v.to_ascii_lowercase()
          }
          "auto" | "" => self.ai_provider = String::new(),
          _ => warn.push(format!(
            "line {}: ai_provider must be openai, anthropic or gemini",
            n + 1
          )),
        },
        "ai_key_env" => self.ai_key_env = v.to_string(),
        "ai_auto" => match parse_bool(v) {
          Some(b) => self.ai_auto = b,
          None => warn.push(format!("line {}: ai_auto needs on/off", n + 1)),
        },
        "ai_delay" => match v.parse::<f64>() {
          Ok(x) if (0.2..=600.0).contains(&x) => self.ai_delay = x,
          _ => warn
            .push(format!("line {}: ai_delay must be 0.2-600 seconds", n + 1)),
        },
        "ai_min_interval" => match v.parse::<f64>() {
          Ok(x) if (0.0..=3600.0).contains(&x) => self.ai_min_interval = x,
          _ => warn.push(format!(
            "line {}: ai_min_interval must be 0-3600 seconds",
            n + 1
          )),
        },
        "ai_url" => self.ai_url = v.to_string(),
        "ai_model" => self.ai_model = v.to_string(),
        "ai_tokens" => match v.parse::<usize>() {
          Ok(x) if (1..=4096).contains(&x) => self.ai_tokens = x,
          _ => warn.push(format!("line {}: ai_tokens must be 1-4096", n + 1)),
        },
        _ => warn.push(format!("line {}: unknown option {k}", n + 1)),
      }
    }
    if warn.is_empty() {
      None
    } else {
      Some(format!("config: {}", warn.join("; ")))
    }
  }
  // Rewrites only the lines of the four :set options; your comments and every other line (ai_*) are kept.
  fn save_config(&self) -> Result<PathBuf, String> {
    let p =
      config_path().ok_or("HOME is not set; cannot locate the config file")?;
    if let Some(d) = p.parent() {
      private_dir(d).ok_or("cannot create the config directory")?;
    }
    let existing = match fs::read_to_string(&p) {
      Ok(s) => s,
      Err(e) if e.kind() == io::ErrorKind::NotFound => String::new(),
      Err(e) => {
        return Err(format!(
          "cannot read the existing config (left untouched): {e}"
        ))
      }
    };
    let wanted = [
      ("tabstop", tabstop().to_string()),
      ("expandtab", onoff(self.expandtab)),
      ("number", onoff(self.number)),
      ("wrap", onoff(self.wrap)),
      ("bar", onoff(self.bar)),
      (
        "columns",
        self
          .columns
          .map(|c| c.to_string())
          .unwrap_or_else(|| "auto".to_string()),
      ),
      ("syntax", onoff(self.syntax)),
      ("ai_auto", onoff(self.ai_auto)),
      ("ai_delay", self.ai_delay.to_string()),
      ("ai_min_interval", self.ai_min_interval.to_string()),
    ];
    let mut done = [false; 10];
    let mut out = String::new();
    if existing.is_empty() {
      out.push_str("# KVI configuration (written by :saveconfig)\n# tabstop=1..16  expandtab=on|off  number=on|off  wrap=on|off  bar=on|off  columns=auto|20..500  syntax=on|off\n# max_file_mb=N (files above it open in the read-only viewer)\n# ai_url=http://127.0.0.1:8080/v1/chat/completions  ai_model=NAME  ai_tokens=128\n");
    }
    for line in existing.lines() {
      let t = line.trim_start();
      let mut handled = false;
      if !t.starts_with('#') {
        let key = t
          .split(|c: char| c == '=' || c.is_whitespace())
          .next()
          .unwrap_or("");
        for (k, (name, val)) in wanted.iter().enumerate() {
          if canonical(key) == *name {
            if !done[k] {
              out.push_str(&format!("{name}={val}\n"));
              done[k] = true;
            }
            handled = true;
            break;
          }
        }
      }
      if !handled {
        out.push_str(line);
        out.push('\n');
      }
    }
    for (k, (name, val)) in wanted.iter().enumerate() {
      if !done[k] {
        out.push_str(&format!("{name}={val}\n"));
      }
    }
    atomic_write_mode(&p, out.as_bytes(), true, None, false, None, None)
      .map_err(|e| e.to_string())?;
    Ok(p)
  }
  // ---- AI completion (Ctrl-N in Insert mode) ----
  fn ai_request(&mut self) {
    self.ai_request_inner(false);
  }
  // Automatic requests never nag: configuration problems are reported once per session.
  fn ai_fail(&mut self, auto: bool, m: String) {
    if auto {
      if self.ai_notified {
        return;
      }
      self.ai_notified = true;
    }
    self.msg(m);
  }
  fn ai_request_inner(&mut self, auto: bool) {
    if self.ai_rx.is_some() {
      if !auto {
        self.msg("AI: a request is already running");
      }
      return;
    }
    if self.ai_url.is_empty() && self.ai_provider.is_empty() {
      self.ai_fail(auto,"AI is not configured: set ai_provider=openai|anthropic|gemini (plus ai_model) or ai_url in ~/.kvi/config (see kvi --config-demo)".to_string());
      return;
    }
    let kind = ai_kind(&self.ai_provider, &self.ai_url);
    if self.ai_model.is_empty() && kind != AiKind::OpenAi {
      self.ai_fail(
        auto,
        "AI: ai_model is required for this provider".to_string(),
      );
      return;
    }
    let template = if self.ai_url.is_empty() {
      ai_default_url(kind).to_string()
    } else {
      self.ai_url.clone()
    };
    let url = template.replace("{model}", &self.ai_model);
    let key = ai_key(kind, &self.ai_key_env);
    if key.is_none() && url.starts_with("https://") && !is_local_url(&url) {
      let var = if self.ai_key_env.is_empty() {
        ai_default_env(kind).to_string()
      } else {
        self.ai_key_env.clone()
      };
      self.ai_fail(auto,format!("AI: no API key found; export {var} (or KVI_AI_KEY) before starting kvi"));
      return;
    }
    let (prefix, suffix, name, ctx) = {
      let b = self.buf();
      let keep = |l: &Vec<char>| -> String {
        l.iter().filter(|c| raw_byte(**c).is_none()).collect()
      };
      let start = b.y.saturating_sub(150);
      let end = (b.y + 50).min(b.lines.len().saturating_sub(1));
      let mut prefix = String::new();
      for l in &b.lines[start..b.y] {
        prefix.push_str(&keep(l));
        prefix.push('\n');
      }
      let line = &b.lines[b.y];
      let x = b.x.min(line.len());
      prefix.push_str(
        &line[..x]
          .iter()
          .filter(|c| raw_byte(**c).is_none())
          .collect::<String>(),
      );
      let mut suffix: String = line[x..]
        .iter()
        .filter(|c| raw_byte(**c).is_none())
        .collect();
      suffix.push('\n');
      for l in &b.lines[b.y + 1..end + 1] {
        suffix.push_str(&keep(l));
        suffix.push('\n');
      }
      let skip = prefix.chars().count().saturating_sub(6000);
      let prefix: String = prefix.chars().skip(skip).collect();
      let suffix: String = suffix.chars().take(2000).collect();
      let name = b
        .path
        .as_ref()
        .and_then(|p| p.file_name())
        .map(|n| n.to_string_lossy().to_string())
        .unwrap_or_else(|| "untitled".to_string());
      (prefix, suffix, name, (self.current, b.y, x, line_sig(line)))
    };
    let body = ai_build(
      kind,
      &url,
      &self.ai_model,
      self.ai_tokens,
      &name,
      &prefix,
      &suffix,
    );
    let headers = ai_headers(kind, key.as_deref());
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
      let r = ai_post(&url, &headers, &body).and_then(|resp| {
        extract_ai_text(kind, &resp).ok_or_else(|| {
          format!(
            "unexpected response: {}",
            resp.chars().take(160).collect::<String>()
          )
        })
      });
      let _ = tx.send(r.map(|t| ai_clean(&t)));
    });
    self.ai_rx = Some(rx);
    self.ai_ctx = Some(ctx);
    self.ai_auto_req = auto;
    if !auto {
      self.msg("AI: thinking... (keep typing to cancel)");
    }
  }
  // Automatic suggestions: called on every idle tick of the main loop.
  fn ai_auto_tick(&mut self) {
    let due = ai_auto_due(
      self.ai_auto,
      self.mode == Mode::Insert,
      self.ai_rx.is_some(),
      self.ai_suggestion.is_some(),
      self.ai_edited,
      self.ai_last_key.elapsed().as_secs_f64(),
      self.ai_delay,
      self.ai_last_req.map(|t| t.elapsed().as_secs_f64()),
      self.ai_min_interval,
    );
    if !due {
      return;
    }
    let ok = {
      let b = self.buf();
      let line = &b.lines[b.y];
      let x = b.x.min(line.len());
      let at_end = line[x..].iter().all(|c| c.is_whitespace());
      let has_text = line[..x].iter().any(|c| !c.is_whitespace())
        || (b.y > 0 && b.lines[b.y - 1].iter().any(|c| !c.is_whitespace()));
      !b.readonly && !b.raw && at_end && has_text
    };
    if !ok {
      return;
    }
    self.ai_edited = false;
    self.ai_last_req = Some(std::time::Instant::now());
    self.ai_request_inner(true);
  }
  // Called from the main loop; returns true when the screen needs a redraw.
  fn poll_ai(&mut self) -> bool {
    let Some(rx) = &self.ai_rx else { return false };
    let r = match rx.try_recv() {
      Ok(r) => r,
      Err(std::sync::mpsc::TryRecvError::Empty) => return false,
      Err(_) => Err("AI worker stopped unexpectedly".to_string()),
    };
    self.ai_rx = None;
    let ctx = self.ai_ctx.take();
    let was_auto = std::mem::replace(&mut self.ai_auto_req, false);
    match r {
      Err(e) => self.ai_fail(was_auto, format!("AI error: {e}")),
      Ok(t) if t.trim().is_empty() => {
        if !was_auto {
          self.msg("AI: empty suggestion");
        }
      }
      Ok(t) => {
        let same = ctx.is_some_and(|(bi, y, x, h)| {
          let b = self.buf();
          bi == self.current
            && y < b.lines.len()
            && b.y == y
            && b.x.min(b.lines[y].len()) == x
            && line_sig(&b.lines[y]) == h
        }) && (!was_auto || self.mode == Mode::Insert);
        if !same {
          if !was_auto {
            self.msg(
              "AI: suggestion discarded (cursor or line changed meanwhile)",
            );
          }
        } else if was_auto {
          // automatic suggestion: shown as gray text after the cursor
          self.ai_suggestion = Some(t);
          self.ai_ghost = true;
        } else {
          let first = t.lines().next().unwrap_or("").trim().to_string();
          let n = t.lines().count();
          let more = if n > 1 {
            format!(" (+{} lines)", n - 1)
          } else {
            String::new()
          };
          self.msg(format!(
            "AI: {first}{more}  [Ctrl-Y accept, Ctrl-E dismiss]"
          ));
          self.ai_suggestion = Some(t);
        }
      }
    }
    true
  }
  fn ai_accept(&mut self) {
    if let Some(t) = self.ai_suggestion.take() {
      self.ai_ghost = false;
      self.paste_text(&t);
      self.msg("AI: inserted (u undoes it)");
    }
  }
  fn ai_dismiss(&mut self) {
    self.ai_suggestion = None;
    self.ai_ghost = false;
    self.msg("");
  }
  fn layout(&self) -> Layout {
    let (w, h) = terminal_size();
    let content = h.saturating_sub(2).max(1);
    let maxw = match self.columns {
      Some(c) => c.min(w),
      None => w,
    }
    .max(4);
    let digits = self.buffers[self.current].lines.len().to_string().len();
    let nw = if self.number { digits + 1 } else { 0 };
    let gutter = PAD + nw;
    let tw = maxw.saturating_sub(gutter).max(1);
    Layout {
      w,
      h,
      content,
      maxw,
      gutter,
      tw,
      wrap: self.wrap,
    }
  }
  // Screen cell -> (line, char index), following the same wrapping the renderer uses.
  fn screen_to_pos(&self, sx: usize, sy: usize) -> Option<(usize, usize)> {
    let lay = self.layout();
    let b = self.buf();
    let mut li = b.row_off;
    let mut sg = b.sub_off;
    let mut row = 0usize;
    loop {
      if li >= b.lines.len() || row > lay.content {
        return None;
      }
      let line = &b.lines[li];
      let br = if lay.wrap {
        wrap_breaks(line, lay.tw)
      } else {
        vec![b.col_off]
      };
      if sg < br.len() {
        if row == sy {
          let start = br[sg];
          let end = if lay.wrap {
            br.get(sg + 1).copied().unwrap_or(line.len())
          } else {
            line.len()
          };
          let target = sx.saturating_sub(lay.gutter);
          let mut col = 0usize;
          let mut idx = start;
          while idx < end {
            let c = line[idx];
            let mut cw = cell_width(c, col);
            if c == '\t' {
              cw = cw.min(lay.tw.saturating_sub(col)).max(1);
            }
            if target < col + cw {
              break;
            }
            col += cw;
            idx += 1;
          }
          if idx >= end && end > start && end < line.len() {
            idx = end - 1;
          }
          return Some((li, idx.min(line.len())));
        }
        row += 1;
        sg += 1;
      }
      if sg >= br.len() {
        li += 1;
        sg = 0;
      }
    }
  }
  // Read-only viewer for big files: chunk-cached pread access, no size limit, no syntax parsing.
  fn view_large(&mut self, path: &Path) -> io::Result<()> {
    let file = File::open(path)?;
    let len = file.metadata()?.len();
    let mut pg = Pager::new(file, len);
    let _ = pg.ensure_chunk(0);
    if len > 0 {
      let _ = pg.ensure_chunk((len - 1) / pg.chunk as u64);
    }
    let name = path
      .file_name()
      .map(|n| n.to_string_lossy().to_string())
      .unwrap_or_default();
    let mut re: Option<regex::bytes::Regex> = None;
    let mut dir = Dir::Fwd;
    let mut message = if len > max_open_bytes() {
      format!("{name} is {}: read-only viewer (/ ? search, n N, :120 line, :50% , x hex, q quit). Raise max_file_mb in ~/.kvi/config to edit it.",human_bytes(len))
    } else {
      format!("{name}: read-only viewer (/ ? search, n N, :120 line, :50% , x hex, q quit)")
    };
    let mut last_progress = std::time::Instant::now();
    loop {
      let (w, h) = terminal_size();
      let size = (w, h);
      let rows_n = h.saturating_sub(2).max(1);
      let mut o = String::from("\x1b[?25l");
      if pg.hex {
        let rows = pg.hex_rows(pg.top, rows_n)?;
        for r in 0..rows_n {
          let _ = write!(o, "\x1b[{};1H{}\x1b[K", r + 1, BASE);
          match rows.get(r) {
            Some((off, bytes)) => o.push_str(&hex_row(*off, bytes, w)),
            None => {
              o.push_str(fg(Hl::Comment));
              o.push('~');
            }
          }
        }
      } else {
        let lines = pg.lines_from(pg.top, rows_n)?;
        for r in 0..rows_n {
          let _ = write!(o, "\x1b[{};1H{}\x1b[K", r + 1, BASE);
          match lines.get(r) {
            Some(l) => o.push_str(&pager_text(l, pg.left, w, re.as_ref())),
            None => {
              o.push_str(fg(Hl::Comment));
              o.push('~');
            }
          }
        }
      }
      let pct = if pg.len == 0 {
        100
      } else {
        (pg.top as u128 * 100 / pg.len as u128) as usize
      };
      let status = format!(
        " {} | {} / {} | {}% | {} viewer, read-only ",
        name,
        human_bytes(pg.top),
        human_bytes(pg.len),
        pct,
        if pg.hex { "hex" } else { "text" }
      );
      let mut sline: String = status.chars().take(w).collect();
      let missing = w.saturating_sub(sline.chars().count());
      for _ in 0..missing {
        sline.push(' ');
      }
      let _ = write!(
        o,
        "\x1b[{};1H{}\x1b[48;5;238m\x1b[38;5;251m{}{}",
        rows_n + 1,
        BASE,
        sline,
        BASE
      );
      let _ = write!(
        o,
        "\x1b[{};1H{}\x1b[K{}",
        rows_n + 2,
        BASE,
        truncate_middle(&message, w)
      );
      out(&o);
      let key = loop {
        match wait_for_input(300) {
          Ok(true) => break read_key()?,
          Ok(false) => {
            if terminal_size() != size {
              break Key::Ctrl('L');
            }
          }
          Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
          Err(e) => return Err(e),
        }
      };
      message.clear();
      let page = rows_n.saturating_sub(1).max(1);
      let mut progress = |scanned: u64| {
        if last_progress.elapsed() >= Duration::from_millis(400) {
          last_progress = std::time::Instant::now();
          out(&format!(
            "\x1b[{};1H{}\x1b[KSearching... {} scanned (any key cancels)",
            h,
            BASE,
            human_bytes(scanned)
          ));
        }
      };
      match key {
        Key::Char('q') | Key::Escape | Key::Ctrl('C') | Key::Ctrl('Q') => break,
        Key::Char('j') | Key::Down | Key::Enter => pg.scroll(1, true)?,
        Key::Char('k') | Key::Up => pg.scroll(1, false)?,
        Key::Char(' ') | Key::PageDown | Key::Ctrl('F') => {
          pg.scroll(page, true)?
        }
        Key::Char('b') | Key::PageUp | Key::Ctrl('B') => {
          pg.scroll(page, false)?
        }
        Key::Char('d') | Key::Ctrl('D') => {
          pg.scroll((page / 2).max(1), true)?
        }
        Key::Char('u') | Key::Ctrl('U') => {
          pg.scroll((page / 2).max(1), false)?
        }
        Key::Char('g') | Key::Home => pg.top = 0,
        Key::Char('G') | Key::End => pg.goto_end(rows_n)?,
        Key::Char('h') | Key::Left => pg.left = pg.left.saturating_sub(8),
        Key::Char('l') | Key::Right => pg.left += 8,
        Key::Char('x') => pg.toggle_hex()?,
        Key::Mouse { wheel, .. } => {
          if wheel != 0 {
            pg.scroll(3, wheel > 0)?;
          }
        }
        Key::Char('/') | Key::Char('?') => {
          let fwd = key == Key::Char('/');
          let p = self.prompt(if fwd { "/" } else { "?" });
          if !p.is_empty() {
            match regex::bytes::Regex::new(&format!("(?m){p}")) {
              Ok(r) => re = Some(r),
              Err(e) => {
                message = format!("Bad pattern: {e}");
                continue;
              }
            }
          }
          dir = if fwd { Dir::Fwd } else { Dir::Back };
          message = match re.as_ref() {
            Some(r) => pager_search(&mut pg, r, dir, true, &mut progress),
            None => "No previous search pattern".to_string(),
          };
        }
        Key::Char('n') | Key::Char('N') => {
          let d = if key == Key::Char('n') {
            dir
          } else if dir == Dir::Fwd {
            Dir::Back
          } else {
            Dir::Fwd
          };
          message = match re.as_ref() {
            Some(r) => pager_search(&mut pg, r, d, false, &mut progress),
            None => "No previous search pattern".to_string(),
          };
        }
        Key::Char(':') => {
          let c = self.prompt(":");
          let c = c.trim();
          if matches!(c, "q" | "q!" | "quit") {
            break;
          }
          if c.is_empty() {
          } else if c == "$" {
            pg.goto_end(rows_n)?;
          } else if let Some(p) = c
            .strip_suffix('%')
            .and_then(|v| v.trim().parse::<u64>().ok())
          {
            pg.goto_percent(p.min(100), rows_n)?;
          } else if let Some(n) = c
            .strip_prefix("0x")
            .and_then(|v| u64::from_str_radix(v, 16).ok())
            .or_else(|| c.parse::<u64>().ok())
          {
            message = pg.goto_number(n);
          } else {
            message="viewer commands: :120 (line, or byte offset in hex view), :0x1F00, :50% (percent), :$ (end), :q".to_string();
          }
        }
        _ => {}
      }
    }
    Ok(())
  }
  // Bracketed paste: literal text, ONE undo step, never interpreted as commands.
  fn paste_text(&mut self, text: &str) {
    if text.is_empty()
      || matches!(self.mode, Mode::Visual | Mode::VisualLine | Mode::Command)
    {
      return;
    }
    self.save_undo();
    let insert_mode = self.mode == Mode::Insert;
    let b = self.buf_mut();
    b.last_insert_snapshot = false;
    let y0 = b.y;
    let x0 = b.x.min(b.lines[y0].len());
    let tail = b.lines[y0].split_off(x0);
    let mut new_lines: Vec<Vec<char>> = Vec::new();
    let mut first = true;
    for part in text.split('\n') {
      let chars = part.chars().filter(|c| *c == '\t' || !c.is_control());
      if first {
        b.lines[y0].extend(chars);
        first = false;
      } else {
        new_lines.push(chars.collect());
      }
    }
    let n = new_lines.len();
    let (y, x) = if let Some(last) = new_lines.last_mut() {
      let x = last.len();
      last.extend(tail);
      (y0 + n, x)
    } else {
      let x = b.lines[y0].len();
      b.lines[y0].extend(tail);
      (y0, x)
    };
    drop(b.lines.splice(y0 + 1..y0 + 1, new_lines));
    b.y = y;
    b.x = if insert_mode { x } else { x.saturating_sub(1) };
    b.clamp();
    b.changed();
  }
  fn recover_as(&mut self, name: &str) {
    let Some(rp) = self.buf().recovery.clone() else {
      self.msg("No recovery file for this buffer");
      return;
    };
    if !fs::symlink_metadata(&rp)
      .map(|m| m.file_type().is_file())
      .unwrap_or(false)
    {
      self.msg("Recovery path is not a regular file; export refused");
      return;
    }
    let (bytes, recovery_stamp) = match read_stable(&rp) {
      Ok(v) => v,
      Err(e) => {
        self.msg(format!("Cannot read recovery consistently: {e}"));
        return;
      }
    };
    let r = match decode_recovery(&bytes) {
      Ok(v) => v,
      Err(e) => {
        self.msg(format!("Invalid recovery: {e}"));
        return;
      }
    };
    let s = serialize(&r.lines, r.eol, r.final_nl);
    if !fs::symlink_metadata(&rp)
      .map(|m| m.file_type().is_file())
      .unwrap_or(false)
      || fingerprint(&rp).ok() != Some(recovery_stamp)
    {
      self.msg("Recovery changed during export; no file written");
      return;
    }
    let p = normalize_path(Path::new(name));
    if path_entry_exists(&p) {
      self.msg(
        "Recovery destination exists or is a symlink; choose a new filename",
      );
      return;
    }
    match atomic_write_private_new(&p, &to_file_bytes(&s, r.raw)) {
      Ok(()) => self.msg(format!(
        "Recovery exported to {}; original and .kvi preserved",
        p.display()
      )),
      Err(e) => self.msg(format!("Export failed: {e}")),
    }
  }
  fn prompt(&mut self, prefix: &str) -> String {
    let s = self.prompt_inner(prefix);
    self.prev.clear();
    s
  }
  fn prompt_inner(&mut self, prefix: &str) -> String {
    self.command.clear();
    self.history_index = self.history.len();
    self.mode = Mode::Command;
    loop {
      self.render_prompt(prefix);
      match read_key() {
        Ok(Key::Escape) => {
          self.mode = Mode::Normal;
          self.command.clear();
          return String::new();
        }
        Ok(Key::Enter) => {
          let s = self.command.clone();
          if !s.is_empty() {
            let entry = format!("{prefix}{s}");
            if self.history.last() != Some(&entry) {
              self.history.push(entry);
            }
            if self.history.len() > 100 {
              self.history.remove(0);
            }
          }
          self.history_index = self.history.len();
          self.mode = Mode::Normal;
          self.command.clear();
          return s;
        }
        Ok(Key::Backspace) => {
          self.command.pop();
        }
        Ok(Key::Paste) => {
          for c in take_paste().chars() {
            if c == '\n' {
              self.command.push(' ');
            } else if !c.is_control() {
              self.command.push(c);
            }
          }
        }
        Ok(Key::Up) => {
          let mut i = self.history_index;
          while i > 0 {
            i -= 1;
            if let Some(v) =
              self.history.get(i).and_then(|s| s.strip_prefix(prefix))
            {
              self.command = v.to_string();
              self.history_index = i;
              break;
            }
          }
        }
        Ok(Key::Down) => {
          let mut i = self.history_index + 1;
          while i < self.history.len() {
            if let Some(v) = self.history[i].strip_prefix(prefix) {
              self.command = v.to_string();
              self.history_index = i;
              break;
            }
            i += 1;
          }
          if i >= self.history.len() {
            self.command.clear();
            self.history_index = self.history.len();
          }
        }
        Ok(Key::Char(c)) if !c.is_control() => self.command.push(c),
        _ => {}
      }
    }
  }
  fn command(&mut self, raw: &str) {
    let s = raw.trim();
    if s.is_empty() {
      return;
    }
    if let Ok(n) = s.parse::<usize>() {
      self.move_to(n.saturating_sub(1), 0);
      return;
    }
    if s == "$" {
      let y = self.buf().lines.len() - 1;
      let x = self.buf().lines[y].len().saturating_sub(1);
      self.move_to(y, x);
      return;
    }
    let mut it = s.split_whitespace();
    let cmd = it.next().unwrap_or("");
    match cmd{
            "w"|"write"=>{let n=command_arg(s,cmd);self.save_file(n.as_deref(),false);},"w!"=>{let n=command_arg(s,cmd);self.save_file(n.as_deref(),true);},
            "wq"|"x"=>{let n=command_arg(s,cmd);if self.save_file(n.as_deref(),false){self.quit(false);}},"wq!"|"x!"=>{let n=command_arg(s,cmd);if self.save_file(n.as_deref(),true){self.quit(false);}},
            "q"|"quit"=>self.quit(false),"q!"|"quit!"=>self.quit(true),
            "e"|"edit"=>{if let Some(n)=command_arg(s,cmd){self.open_buffer(PathBuf::from(n));}else{self.msg("Usage: :e FILE (opens a separate buffer; current changes are retained)");}},
            "n"|"next"=>{if self.current+1<self.buffers.len(){let i=self.current+1;self.switch_buffer(i)}else{self.msg("No next file")}},
            "N"|"Next"|"prev"|"previous"=>{if self.current>0{let i=self.current-1;self.switch_buffer(i)}else{self.msg("No previous file")}},
            "first"|"rewind"=>self.switch_buffer(0),
            "last"=>{let i=self.buffers.len()-1;self.switch_buffer(i)},
            "bn"|"bnext"=>{let i=(self.current+1)%self.buffers.len();self.switch_buffer(i)},"bp"|"bprev"=>{let i=(self.current+self.buffers.len()-1)%self.buffers.len();self.switch_buffer(i)},
            "buffer"=>if let Some(n)=it.next().and_then(|v|v.parse::<usize>().ok()){if n>0&&n<=self.buffers.len(){self.switch_buffer(n-1)}else{self.msg("Invalid buffer number")}},
            "ls"|"buffers"=>{let s=self.buffers.iter().enumerate().map(|(i,b)|format!("{}{} {}{}",if i==self.current{"%"}else{" "},i+1,if b.dirty{"+"}else{" "},b.path.as_ref().map(|p|p.display().to_string()).unwrap_or_else(||"[No Name]".into()))).collect::<Vec<_>>().join(" | ");self.msg(s);},
            "set"=>{let args:Vec<&str>=it.collect();self.set_cmd(&args);},
            "noh"|"nohlsearch"=>{self.show_search=false;self.msg("Search highlighting cleared");},
            "help"|"h"=>self.msg("hjkl/arrows w/b 0/^/$ gg/G | dd/dw/d0/d$/dgg/dG cw/cc/ciw/c$ v/V | / ? n N * # | :w :q :e :bn :bp :ls :recover :syntax | full help: kvi --help"),
            "recover"=>self.recover_cmd(),"recover-discard"=>{let rp=self.buf().recovery.clone();if let Some(rp)=rp{let lock=append_suffix(&rp,".lock");if self.buf().lock.is_none()&&lock.exists(){self.msg("Cannot discard recovery while another KVI instance may be active");}else if path_entry_exists(&rp){let stamp=match fingerprint(&rp){Ok(v)=>v,Err(e)=>{self.msg(format!("Cannot verify recovery before deletion: {e}; preserved"));return;}};let answer=self.prompt(&format!("Permanently delete recovery {}? [y/N] ",rp.display()));if answer.eq_ignore_ascii_case("y"){if !fs::symlink_metadata(&rp).map(|m|m.file_type().is_file()).unwrap_or(false)||fingerprint(&rp).ok()!=Some(stamp){self.msg("Recovery changed while confirmation was pending; preserved");}else{match fs::remove_file(&rp){Ok(())=>{self.buf_mut().recovery_blocked=false;self.buf_mut().recovery_base=None;self.msg("Recovery file discarded explicitly");},Err(e)=>self.msg(format!("Cannot discard recovery: {e}"))}}}else{self.msg("Recovery preserved");}}else{self.msg("No recovery file");}}},"recover-as"=>if let Some(dest)=command_arg(s,cmd){let answer=self.prompt(&format!("Export recovery to {dest}? Original will remain untouched [y/N] "));if answer.eq_ignore_ascii_case("y"){self.recover_as(&dest)}else{self.msg("Recovery export cancelled; .kvi preserved");}}else{self.msg("Usage: :recover-as FILE")},
            "saveconfig"|"mkconfig"=>match self.save_config(){Ok(p)=>self.msg(format!("Settings saved to {}",p.display())),Err(e)=>self.msg(format!("Cannot save settings: {e}"))},
            "syntax"|"syn"=>match it.next(){
                Some("on")=>{if cfg!(feature="syntax"){self.set_syntax(true);self.msg("Syntax highlighting on")}else{self.msg("This build has no syntax support (rebuild with --features syntax)")}},
                Some("info")=>{
                    let m=if !self.syntax{"syntax is off; use :syntax on first".to_string()}else{match self.buf().syn.syntax_name(){Some(n)=>format!("syntax: {n}"),None=>"syntax: none detected for this file (plain text)".to_string()}};
                    self.msg(m);
                },
                Some("off")=>{self.set_syntax(false);self.msg("Syntax highlighting off")},
                _=>self.msg(format!("Usage: :syntax on|off (currently {})",if self.syntax{"on"}else{"off"})),
            },
            "readonly"=>{self.buf_mut().readonly=true;self.msg("Buffer marked read-only")},
            "writable"=>{self.buf_mut().readonly=false;self.msg("Buffer marked writable in editor")},
            ""=>{},_ if s.starts_with("s/")||s.starts_with("%s/")=>self.substitute(s),_=>self.msg(format!("Not an editor command: {cmd}")),
        }
  }
  fn substitute(&mut self, s: &str) {
    let (all, rest) = if let Some(v) = s.strip_prefix("%s/") {
      (true, v)
    } else if let Some(v) = s.strip_prefix("s/") {
      (false, v)
    } else {
      self.msg("Usage: :s/regex/replacement/g or :%s/regex/replacement/g");
      return;
    };
    let mut p = rest.splitn(3, '/');
    let pat = p.next().unwrap_or("");
    let rep = p.next().unwrap_or("");
    let flags = p.next().unwrap_or("");
    let re = match Regex::new(pat) {
      Ok(r) => r,
      Err(e) => {
        self.msg(format!("Invalid regex: {e}"));
        return;
      }
    };
    let global = flags.contains('g');
    let start = if all { 0 } else { self.buf().y };
    let end = if all {
      self.buf().lines.len()
    } else {
      start + 1
    };
    let mut updates = Vec::new();
    for y in start..end {
      let src: String = self.buf().lines[y].iter().collect();
      let replaced = if global {
        re.replace_all(&src, rep).into_owned()
      } else {
        re.replace(&src, rep).into_owned()
      };
      if replaced != src {
        updates.push((y, replaced.chars().collect::<Vec<char>>()));
      }
    }
    if updates.is_empty() {
      self.msg("Pattern not found");
      return;
    }
    self.save_undo();
    let b = self.buf_mut();
    for (y, line) in updates {
      b.lines[y] = line;
    }
    b.changed();
    self.msg(if all {
      "Substitution complete (whole buffer)"
    } else {
      "Substitution complete (current line)"
    });
  }
  fn open_buffer(&mut self, path: PathBuf) {
    let path = normalize_path(&path);
    if is_too_big(&path) {
      let r = self.view_large(&path);
      self.prev.clear();
      if let Err(e) = r {
        self.msg(format!("viewer: {e}"));
      }
      return;
    }
    match Buffer::open(path.clone()) {
      Ok(b) => {
        if self.buffers.iter().any(|x| x.path.as_ref() == Some(&path)) {
          let i = self
            .buffers
            .iter()
            .position(|x| x.path.as_ref() == Some(&path))
            .unwrap();
          self.switch_buffer(i);
        } else {
          self.buffers.push(b);
          let idx = self.buffers.len() - 1;
          if let Some(p) = self.buffers[idx].path.clone() {
            self.buffers[idx].lock = acquire_lock(&p);
            if self.buffers[idx].lock.is_none() {
              self.msg("Warning: recovery lock unavailable for this buffer");
            }
          }
          self.switch_buffer(idx);
          self.auto_recover();
        }
      }
      Err(e) => self.msg(format!("Cannot open {}: {e}", path.display())),
    }
  }
  fn switch_buffer(&mut self, i: usize) {
    if i >= self.buffers.len() {
      return;
    }
    self.current = i;
    let dirty = if self.buf().dirty {
      " [modified; retained]"
    } else {
      ""
    };
    let path = self.current_path();
    self.msg(format!("Buffer {}: {}{}", i + 1, path, dirty));
  }
  fn quit(&mut self, force: bool) {
    if !force && self.buffers.iter().any(|b| b.dirty) {
      self.msg("Unsaved buffers. Save them, or use :q! to discard explicitly");
      return;
    }
    if force && self.buffers.iter().any(|b| b.dirty) {
      self.msg("Discard unsaved buffer changes and exit? Their recovery data will be deleted. [y/N]");
      let answer=self.prompt("Confirm :q! (discards unsaved changes and their recovery data) [y/N]: ");
      if !answer.eq_ignore_ascii_case("y") {
        self.msg("Quit cancelled; buffers and recovery files preserved");
        return;
      }
    }
    self.force_quit = force;
    self.running = false;
  }

  fn delete_range(
    &mut self,
    mut ay: usize,
    mut ax: usize,
    mut by: usize,
    mut bx: usize,
  ) {
    if (ay, ax) > (by, bx) {
      std::mem::swap(&mut ay, &mut by);
      std::mem::swap(&mut ax, &mut bx);
    }

    let n = self.buf().lines.len();
    if ay >= n || by >= n {
      return;
    }

    let mut yank = Vec::new();

    for y in ay..=by {
      let line = &self.buf().lines[y];

      let start = if y == ay { ax.min(line.len()) } else { 0 };

      let end = if y == by {
        (bx + 1).min(line.len())
      } else {
        line.len()
      };

      yank.push(line[start..end.max(start)].to_vec());
    }

    self.save_undo();

    let b = self.buf_mut();
    b.yank = yank;
    b.yank_linewise = false;

    if ay == by {
      let end = (bx + 1).min(b.lines[ay].len());
      b.lines[ay].drain(ax.min(end)..end);
    } else {
      // Capturar la parte final antes de modificar la primera línea.
      let keep = ax.min(b.lines[ay].len());
      let last_len = b.lines[by].len();
      let tail_start = (bx + 1).min(last_len);
      let tail = b.lines[by][tail_start..].to_vec();

      // Unir la primera línea con la parte no eliminada de la última.
      b.lines[ay].truncate(keep);
      b.lines[ay].extend(tail);

      // Eliminar las líneas intermedias y la última original.
      b.lines.drain(ay + 1..=by);
    }

    b.y = ay;
    let new_len = b.lines[ay].len();
    b.x = ax.min(new_len.saturating_sub(1));

    b.changed();
  }

  fn delete_range_exclusive(
    &mut self,
    sy: usize,
    sx: usize,
    ey: usize,
    ex: usize,
  ) {
    if sy >= self.buf().lines.len()
      || ey >= self.buf().lines.len()
      || (sy, sx) >= (ey, ex)
    {
      return;
    }
    self.save_undo();
    let b = self.buf_mut();
    let mut yank = Vec::new();
    for y in sy..=ey {
      let l = &b.lines[y];
      let a = if y == sy { sx.min(l.len()) } else { 0 };
      let z = if y == ey { ex.min(l.len()) } else { l.len() };
      yank.push(l[a..z.max(a)].to_vec());
    }
    b.yank = yank;
    b.yank_linewise = false;
    if sy == ey {
      let end = ex.min(b.lines[sy].len());
      b.lines[sy].drain(sx..end);
    } else {
      let start = sx.min(b.lines[sy].len());
      b.lines[sy].truncate(start);
      let tail = b.lines[ey][ex.min(b.lines[ey].len())..].to_vec();
      b.lines[sy].extend(tail);
      b.lines.drain(sy + 1..=ey);
    }
    b.y = sy;
    b.x = sx.min(b.lines[sy].len().saturating_sub(1));
    b.changed();
  }
  fn delete_to_mouse(&mut self, x: usize, y: usize) {
    if let Some((ty, tx)) = self.screen_to_pos(x, y) {
      let (y0, x0) = (self.buf().y, self.buf().x);
      self.delete_range(y0, x0, ty, tx);
    }
  }
  fn operator_delete(&mut self, motion: char) {
    let y = self.buf().y;
    let x = self.buf().x;
    match motion {
      'w' => {
        let lines = &self.buf().lines;
        let mut clone_y = y;
        let mut clone_x = x;
        while clone_y < lines.len()
          && clone_x < lines[clone_y].len()
          && (lines[clone_y][clone_x].is_alphanumeric()
            || lines[clone_y][clone_x] == '_')
        {
          clone_x += 1;
        }
        while clone_y < lines.len() {
          while clone_x < lines[clone_y].len()
            && !lines[clone_y][clone_x].is_alphanumeric()
            && lines[clone_y][clone_x] != '_'
          {
            clone_x += 1;
          }
          if clone_x < lines[clone_y].len() {
            break;
          }
          clone_y += 1;
          clone_x = 0;
        }
        if clone_y >= lines.len() {
          clone_y = lines.len() - 1;
          clone_x = lines[clone_y].len();
        }
        self.delete_range_exclusive(y, x, clone_y, clone_x);
      }
      '0' => {
        if x > 0 {
          self.save_undo_edit();
          let b = self.buf_mut();
          b.yank = vec![b.lines[y][..x].to_vec()];
          b.yank_linewise = false;
          b.lines[y].drain(..x);
          b.x = 0;
          b.changed();
        }
      }
      '$' => {
        self.save_undo();
        let b = self.buf_mut();
        b.yank = vec![b.lines[y][x..].to_vec()];
        b.yank_linewise = false;
        b.lines[y].truncate(x);
        b.x = b.x.min(b.len().saturating_sub(1));
        b.changed();
      }
      'G' => {
        let end = self.buf().lines.len() - 1;
        self.delete_lines(y, end)
      }
      'g' => self.delete_lines(0, y),
      _ => self.msg("Unsupported d motion"),
    }
  }
  fn visual_yank_delete(&mut self, delete: bool) {
    let Some((ay, ax)) = self.visual_anchor else {
      return;
    };
    let (cy, cx) = (self.buf().y, self.buf().x);
    let (sy, sx) = if (ay, ax) <= (cy, cx) {
      (ay, ax)
    } else {
      (cy, cx)
    };
    let (ey, ex) = if (ay, ax) <= (cy, cx) {
      (cy, cx)
    } else {
      (ay, ax)
    };
    if self.mode == Mode::VisualLine {
      let selected = self.buf().lines[sy..=ey].to_vec();
      self.buf_mut().yank = selected;
      self.buf_mut().yank_linewise = true;
      if delete {
        self.delete_lines(sy, ey);
      }
    } else {
      let mut selected = Vec::new();
      for y in sy..=ey {
        let l = &self.buf().lines[y];
        let a = if y == sy { sx } else { 0 };
        let z = if y == ey {
          (ex + 1).min(l.len())
        } else {
          l.len()
        };
        selected.push(l[a.min(l.len())..z.max(a.min(l.len()))].to_vec());
      }
      self.buf_mut().yank = selected;
      self.buf_mut().yank_linewise = false;
      if delete {
        self.save_undo();
        let b = self.buf_mut();
        if sy == ey {
          let end = (ex + 1).min(b.lines[sy].len());
          b.lines[sy].drain(sx..end);
        } else {
          b.lines[sy].truncate(sx);
          let tail = b.lines[ey][(ex + 1).min(b.lines[ey].len())..].to_vec();
          b.lines[sy].extend(tail);
          b.lines.drain(sy + 1..=ey);
        }
        b.y = sy;
        b.x = sx.min(b.lines[sy].len().saturating_sub(1));
        b.changed();
      }
    }
    self.mode = Mode::Normal;
    self.visual_anchor = None;
    self.msg(if delete {
      "Selection deleted"
    } else {
      "Selection yanked"
    });
  }
  // ---- Motions shared by Normal and Visual mode ----
  // Returns true when `k` was a cursor motion (and has been applied).
  fn motion(&mut self, k: Key) -> bool {
    match k {
      Key::Up | Key::Char('k') => self.vertical(-1),
      Key::Down | Key::Char('j') => self.vertical(1),
      Key::Left | Key::Char('h') => self.move_left(),
      Key::Right | Key::Char('l') => self.move_right(),
      Key::Home | Key::Char('0') => {
        let b = self.buf_mut();
        b.x = 0;
        b.has_want = false;
      }
      Key::End | Key::Char('$') => {
        let b = self.buf_mut();
        b.x = b.len().saturating_sub(1);
        // like Vim: after $, j/k stay at the end of each line
        b.want = usize::MAX;
        b.has_want = true;
        b.last_vx = b.x;
      }
      Key::Char('^') => {
        let b = self.buf_mut();
        b.x = b.lines[b.y]
          .iter()
          .position(|c| !c.is_whitespace())
          .unwrap_or(0);
        b.has_want = false;
      }
      Key::PageUp | Key::Ctrl('B') => self.scroll_page(-1, false),
      Key::PageDown | Key::Ctrl('F') => self.scroll_page(1, false),
      Key::Ctrl('U') => self.scroll_page(-1, true),
      Key::Ctrl('D') => self.scroll_page(1, true),
      Key::Char('w') => self.word_forward(),
      Key::Char('b') => self.word_backward(),
      Key::Char('e') => self.word_end(),
      Key::Char('}') => self.paragraph(true),
      Key::Char('{') => self.paragraph(false),
      Key::Char('G') => {
        let y = self.buf().lines.len() - 1;
        self.move_to(y, 0);
      }
      Key::Char('H') => {
        let y = self.buf().row_off;
        self.move_to(y, 0)
      }
      Key::Char('M') => {
        let content = self.layout().content;
        let y = (self.buf().row_off + content / 2).min(self.buf().lines.len() - 1);
        self.move_to(y, 0)
      }
      Key::Char('L') => {
        let content = self.layout().content;
        let y = (self.buf().row_off + content.saturating_sub(1))
          .min(self.buf().lines.len() - 1);
        self.move_to(y, 0)
      }
      Key::Char('n') => self.search(false),
      Key::Char('N') => self.search(true),
      Key::Char('*') => self.search_word(false),
      Key::Char('#') => self.search_word(true),
      _ => return false,
    }
    true
  }
  // PageUp/PageDown (full page) and Ctrl-U/Ctrl-D (half page): the view and the cursor move
  // together, so the cursor keeps its place on screen instead of jumping to the bottom edge.
  fn scroll_page(&mut self, dir: isize, half: bool) {
    let content = self.layout().content;
    let n = if half {
      (content / 2).max(1)
    } else {
      content.saturating_sub(2).max(1)
    };
    let last = self.buf().lines.len() - 1;
    let (y, x) = (self.buf().y, self.buf().x);
    let ny = if dir < 0 {
      y.saturating_sub(n)
    } else {
      (y + n).min(last)
    };
    {
      let b = self.buf_mut();
      b.row_off = if dir < 0 {
        b.row_off.saturating_sub(n)
      } else {
        (b.row_off + n).min(last)
      };
      b.sub_off = 0;
    }
    if ny == y {
      return;
    }
    let want = if self.buf().has_want { self.buf().want } else { x };
    self.move_to(ny, want);
    let b = self.buf_mut();
    b.want = want;
    b.has_want = true;
    b.last_vx = b.x;
  }
  // `e`: end of the current/next word (word chars and punctuation runs are separate words).
  fn word_end(&mut self) {
    let (y, x) = {
      let b = self.buf();
      let lines = &b.lines;
      let total = lines.len();
      let class = |c: char| {
        if c.is_whitespace() {
          0u8
        } else if c.is_alphanumeric() || c == '_' {
          1
        } else {
          2
        }
      };
      let step = |y: &mut usize, x: &mut usize| -> bool {
        if *x + 1 < lines[*y].len() {
          *x += 1;
          return true;
        }
        let mut ny = *y + 1;
        while ny < total && lines[ny].is_empty() {
          ny += 1;
        }
        if ny < total {
          *y = ny;
          *x = 0;
          true
        } else {
          false
        }
      };
      let (mut y, mut x) = (b.y, b.x);
      if !step(&mut y, &mut x) {
        return;
      }
      while class(lines[y][x]) == 0 {
        if !step(&mut y, &mut x) {
          break;
        }
      }
      let c0 = class(lines[y][x]);
      if c0 != 0 {
        while x + 1 < lines[y].len() && class(lines[y][x + 1]) == c0 {
          x += 1;
        }
      }
      (y, x)
    };
    self.move_to(y, x);
  }
  // `}` / `{`: next / previous blank line after a block of text.
  fn paragraph(&mut self, forward: bool) {
    let y = {
      let lines = &self.buf().lines;
      let last = lines.len() - 1;
      let blank = |i: usize| lines[i].iter().all(|c| c.is_whitespace());
      let mut y = self.buf().y;
      if forward {
        while y < last && blank(y) {
          y += 1;
        }
        while y < last && !blank(y) {
          y += 1;
        }
      } else {
        while y > 0 && blank(y) {
          y -= 1;
        }
        while y > 0 && !blank(y) {
          y -= 1;
        }
      }
      y
    };
    self.move_to(y, 0);
  }
  fn exit_visual(&mut self) {
    self.mode = Mode::Normal;
    self.visual_anchor = None;
    self.pending = None;
    let b = self.buf_mut();
    b.x = b.x.min(b.len().saturating_sub(1));
    self.msg("");
  }
  fn handle_visual(&mut self, k: Key) {
    if let Some(p) = self.pending.take() {
      match (p, k) {
        ('g', Key::Char('g')) => self.move_to(0, 0),
        _ => {}
      }
      return;
    }
    if self.motion(k) {
      return;
    }
    match k {
      Key::Escape => self.exit_visual(),
      Key::Char('g') => self.pending = Some('g'),
      Key::Char('v') => {
        if self.mode == Mode::Visual {
          self.exit_visual();
        } else {
          self.mode = Mode::Visual;
          self.msg("-- VISUAL --");
        }
      }
      Key::Char('V') => {
        if self.mode == Mode::VisualLine {
          self.exit_visual();
        } else {
          self.mode = Mode::VisualLine;
          self.msg("-- VISUAL LINE --");
        }
      }
      // o: jump to the other end of the selection
      Key::Char('o') => {
        if let Some((ay, ax)) = self.visual_anchor {
          let cur = (self.buf().y, self.buf().x);
          self.visual_anchor = Some(cur);
          self.move_to(ay, ax);
        }
      }
      Key::Char('y') => self.visual_yank_delete(false),
      Key::Char('d') | Key::Char('x') | Key::Delete => {
        self.visual_yank_delete(true)
      }
      Key::Char('c') | Key::Char('s') => {
        let linewise = self.mode == Mode::VisualLine;
        let (top, count) = match self.visual_anchor {
          Some((ay, _)) => {
            let cy = self.buf().y;
            (ay.min(cy), ay.max(cy) - ay.min(cy) + 1)
          }
          None => (self.buf().y, 1),
        };
        let all = count >= self.buf().lines.len();
        self.visual_yank_delete(true);
        if linewise {
          // the deleted lines become one empty line to type into (Vim's V..c)
          let b = self.buf_mut();
          if !all {
            let y = top.min(b.lines.len());
            b.lines.insert(y, vec![]);
            b.y = y;
          }
          b.x = 0;
          b.changed();
        }
        self.enter_insert_grouped();
      }
      Key::Char('p') => {
        self.exit_visual();
        self.paste(true);
      }
      Key::Char('P') => {
        self.exit_visual();
        self.paste(false);
      }
      Key::Char('~') | Key::Char('u') | Key::Char('U') => {
        let Some((ay, ax)) = self.visual_anchor else {
          return;
        };
        let cur = (self.buf().y, self.buf().x);
        let ((sy, sx), (ey, ex)) =
          if (ay, ax) <= cur { ((ay, ax), cur) } else { (cur, (ay, ax)) };
        let linewise = self.mode == Mode::VisualLine;
        self.save_undo();
        let b = self.buf_mut();
        for y in sy..=ey {
          let l = &mut b.lines[y];
          let a = if linewise || y > sy { 0 } else { sx.min(l.len()) };
          let z = if linewise || y < ey { l.len() } else { (ex + 1).min(l.len()) };
          for c in l[a..z.max(a)].iter_mut() {
            *c = match k {
              Key::Char('u') => c.to_lowercase().next().unwrap_or(*c),
              Key::Char('U') => c.to_uppercase().next().unwrap_or(*c),
              _ if c.is_lowercase() => c.to_uppercase().next().unwrap_or(*c),
              _ => c.to_lowercase().next().unwrap_or(*c),
            };
          }
        }
        b.y = sy;
        b.x = if linewise { 0 } else { sx };
        b.changed();
        self.exit_visual();
      }
      Key::Mouse {
        button,
        x,
        y,
        release,
        wheel,
      } => self.mouse(button, x, y, release, wheel),
      _ => {}
    }
  }
  fn handle_normal(&mut self, k: Key) {
    if let Some(p) = self.pending.take() {
      match (p, k) {
        ('d', Key::Char('d')) => {
          let y = self.buf().y;
          self.delete_lines(y, y)
        }
        ('c', Key::Char('c')) => self.change_line(),
        ('c', Key::Char('w')) => self.change_word(false),
        ('c', Key::Char('$')) => {
          self.operator_delete('$');
          self.enter_insert_grouped();
        }
        ('c', Key::Char('i')) => self.pending = Some('I'),
        ('I', Key::Char('w')) => self.change_word(true),
        ('d', Key::Char('g')) => self.pending = Some('G'),
        ('G', Key::Char('g')) => {
          let y = self.buf().y;
          self.delete_lines(0, y)
        }
        ('y', Key::Char('y')) => {
          let y = self.buf().y;
          let line = self.buf().lines[y].clone();
          self.buf_mut().yank = vec![line];
          self.buf_mut().yank_linewise = true;
          self.msg("Line yanked");
        }
        ('d', Key::Char(m)) => self.operator_delete(m),
        (
          'd',
          Key::Mouse {
            button,
            x,
            y,
            release,
            wheel,
          },
        ) => {
          if !release && wheel == 0 && button & 3 == 0 {
            self.delete_to_mouse(x, y)
          }
        }
        ('g', Key::Char('g')) => self.move_to(0, 0),
        ('r', Key::Char(c)) => {
          let (x, y) = (self.buf().x, self.buf().y);
          if x < self.buf().len() {
            self.save_undo();
            self.buf_mut().lines[y][x] = c;
            self.buf_mut().changed();
          }
        }
        ('m', Key::Char(c)) => {
          let pos = (self.buf().y, self.buf().x);
          self.buf_mut().marks.insert(c, pos);
          self.msg(format!("Mark {c} set"));
        }
        ('\'', Key::Char(c)) => {
          if let Some(&(y, x)) = self.buf().marks.get(&c) {
            self.move_to(y, x)
          } else {
            self.msg("Unknown mark")
          }
        }
        _ => self.msg("Unknown operator/motion"),
      };
      return;
    }
    if self.motion(k) {
      return;
    }
    match k {
      Key::Char('i') => {
        self.mode = Mode::Insert;
        self.buf_mut().last_insert_snapshot = false;
        self.msg("-- INSERT --");
      }
      Key::Char('a') => {
        if self.buf().x < self.buf().len() {
          self.buf_mut().x += 1;
        }
        self.mode = Mode::Insert;
        self.buf_mut().last_insert_snapshot = false;
        self.msg("-- INSERT --");
      }
      Key::Char('A') => {
        let b = self.buf_mut();
        b.x = b.len();
        self.mode = Mode::Insert;
        self.buf_mut().last_insert_snapshot = false;
      }
      Key::Char('I') => {
        let b = self.buf_mut();
        b.x = b.lines[b.y]
          .iter()
          .position(|c| !c.is_whitespace())
          .unwrap_or(0);
        self.mode = Mode::Insert;
      }
      Key::Char('o') => {
        self.save_undo();
        let b = self.buf_mut();
        let was_last = b.y + 1 == b.lines.len();
        b.y += 1;
        b.x = 0;
        b.lines.insert(b.y, vec![]);
        if was_last {
          b.final_nl = true;
        }
        b.changed();
        self.mode = Mode::Insert;
        self.buf_mut().last_insert_snapshot = true;
      }
      Key::Char('O') => {
        self.save_undo();
        let b = self.buf_mut();
        b.lines.insert(b.y, vec![]);
        b.x = 0;
        b.changed();
        self.mode = Mode::Insert;
        self.buf_mut().last_insert_snapshot = true;
      }
      Key::Char('x') => self.delete_char(),
      Key::Char('s') => {
        self.delete_char();
        self.enter_insert_grouped();
      }
      Key::Delete => self.delete_char(),
      Key::Char('D') => self.operator_delete('$'),
      Key::Char('C') => {
        self.operator_delete('$');
        self.enter_insert_grouped();
      }
      Key::Char('S') => self.change_line(),
      Key::Char('d') => self.pending = Some('d'),
      Key::Char('c') => self.pending = Some('c'),
      Key::Char('y') => self.pending = Some('y'),
      Key::Char('g') => self.pending = Some('g'),
      Key::Char('r') => self.pending = Some('r'),
      Key::Char('m') => self.pending = Some('m'),
      Key::Char('\'') => self.pending = Some('\''),
      Key::Char('p') => self.paste(true),
      Key::Char('P') => self.paste(false),
      Key::Char('u') => self.undo(),
      Key::Ctrl('R') => self.redo(),
      Key::Char('v') => {
        self.mode = Mode::Visual;
        self.visual_anchor = Some((self.buf().y, self.buf().x));
        self.msg("-- VISUAL --");
      }
      Key::Char('V') => {
        self.mode = Mode::VisualLine;
        self.visual_anchor = Some((self.buf().y, 0));
        self.msg("-- VISUAL LINE --");
      }
      Key::Char('/') => {
        let p = self.prompt("/");
        if !p.is_empty() {
          self.search = p;
          self.show_search = true;
          self.search(false);
        }
      }
      Key::Char('?') => {
        let p = self.prompt("?");
        if !p.is_empty() {
          self.search = p;
          self.show_search = true;
          self.search(true);
        }
      }
      Key::Char(':') => {
        let c = self.prompt(":");
        self.command(&c);
      }
      Key::Char('.') => self.repeat_last_change(),
      Key::Char('J') => {
        let y = self.buf().y;
        if y + 1 < self.buf().lines.len() {
          self.save_undo();
          let b = self.buf_mut();
          let n = b.lines.remove(y + 1);
          if !b.lines[y].is_empty() && !n.is_empty() {
            b.lines[y].push(' ');
          }
          b.lines[y].extend(n);
          b.changed();
        }
      }
      Key::Char('~') => {
        let (x, y) = (self.buf().x, self.buf().y);
        if x < self.buf().len() {
          self.save_undo();
          let c = &mut self.buf_mut().lines[y][x];
          *c = if c.is_lowercase() {
            c.to_uppercase().next().unwrap_or(*c)
          } else {
            c.to_lowercase().next().unwrap_or(*c)
          };
          self.buf_mut().changed();
        }
      }
      Key::Mouse {
        button,
        x,
        y,
        release,
        wheel,
      } => self.mouse(button, x, y, release, wheel),
      Key::Escape => {
        self.pending = None;
      }
      _ => {}
    }
  }
  fn mouse(
    &mut self,
    button: u16,
    x: usize,
    y: usize,
    release: bool,
    wheel: i8,
  ) {
    let content = self.layout().content;
    if wheel != 0 {
      let target = (self.buf().y as isize + wheel as isize)
        .clamp(0, self.buf().lines.len().saturating_sub(1) as isize)
        as usize;
      let x = self.buf().x;
      self.move_to(target, x);
      return;
    }
    if !release && button & 3 == 0 && y < content {
      if let Some((yy, xx)) = self.screen_to_pos(x, y) {
        self.move_to(yy, xx);
      }
    }
  }
  fn handle_insert(&mut self, k: Key) {
    match k {
      Key::Escape => {
        self.mode = Mode::Normal;
        let b = self.buf_mut();
        b.last_insert_snapshot = false;
        b.x = b.x.min(b.len().saturating_sub(1));
        b.clamp();
        self.msg("");
      }
      Key::Enter => self.newline(),
      Key::Backspace => self.backspace(),
      Key::Delete => self.delete_char(),
      Key::Left => self.move_left(),
      Key::Right => {
        let b = self.buf_mut();
        if b.x < b.len() {
          b.x += 1;
        }
      }
      Key::Up => self.vertical(-1),
      Key::Down => self.vertical(1),
      Key::Home => self.buf_mut().x = 0,
      Key::End => {
        let b = self.buf_mut();
        b.x = b.len();
      }
      Key::PageUp | Key::PageDown => self.handle_normal(k),
      Key::Char('\t') => {
        if self.ai_ghost && self.ai_suggestion.is_some() {
          self.ai_accept();
        } else {
          self.insert_tab();
        }
      }
      Key::Ctrl('S') => {
        self.save_file(None, false);
      }
      Key::Mouse {
        button,
        x,
        y,
        release,
        wheel,
      } => self.mouse(button, x, y, release, wheel),
      Key::Ctrl('V') => self.insert_literal(),
      Key::Ctrl('N') => self.ai_request(),
      Key::Ctrl('Y') => self.ai_accept(),
      Key::Ctrl('E') => self.ai_dismiss(),
      Key::Insert => {
        self.overwrite = !self.overwrite;
        self.msg(if self.overwrite {
          "-- REPLACE --"
        } else {
          "-- INSERT --"
        });
      }
      Key::Char(c) if !c.is_control() => {
        if self.overwrite && self.buf().x < self.buf().len() {
          self.save_undo_edit();
          let b = self.buf_mut();
          b.lines[b.y][b.x] = c;
          b.x += 1;
          b.changed();
        } else {
          self.insert_char(c);
        }
      }
      _ => {}
    }
  }
  fn handle_key(&mut self, k: Key) {
    match self.mode {
      Mode::Normal => self.handle_normal(k),
      Mode::Insert => self.handle_insert(k),
      Mode::Visual | Mode::VisualLine => self.handle_visual(k),
      Mode::Command => {}
    }
  }
  fn input(&mut self, k: Key) {
    if self.replaying {
      self.handle_key(k);
      return;
    }
    if self.mode == Mode::Insert {
      if !self.recording.is_empty()
        && matches!(k,Key::Char(c) if !c.is_control())
        || (!self.recording.is_empty()
          && matches!(
            k,
            Key::Enter
              | Key::Backspace
              | Key::Delete
              | Key::Escape
              | Key::Char('\t')
          ))
      {
        self.recording.push(k);
      }
    } else if self.mode == Mode::Normal {
      let starts = matches!(
        k,
        Key::Char(
          'i'
            | 'a'
            | 'A'
            | 'I'
            | 'o'
            | 'O'
            | 'x'
            | 's'
            | 'D'
            | 'C'
            | 'S'
            | 'd'
            | 'c'
            | 'p'
            | 'P'
            | 'J'
            | '~'
            | 'r'
        )
      );
      if self.recording.is_empty() {
        if starts {
          self.recording.push(k);
        }
      } else {
        self.recording.push(k);
      }
    }
    self.handle_key(k);
    if self.mode == Mode::Normal
      && self.pending.is_none()
      && !self.recording.is_empty()
    {
      self.last_change = std::mem::take(&mut self.recording);
    }
  }
  fn repeat_last_change(&mut self) {
    if self.last_change.is_empty() {
      self.msg("No previous change to repeat");
      return;
    }
    let seq = self.last_change.clone();
    self.replaying = true;
    for k in seq {
      self.handle_key(k);
    }
    self.replaying = false;
  }
  fn render_prompt(&self, prefix: &str) {
    let (w, h) = terminal_size();
    let mut s = String::new();
    let _ = write!(
      s,
      "\x1b[{};1H\x1b[2K{}{}\x1b[{};{}H",
      h,
      prefix,
      self.command,
      h,
      (prefix.chars().count() + self.command.chars().count() + 1)
        .min(w)
        .max(1)
    );
    out(&s);
  }

  fn render(&mut self) {
    let lay = self.layout();
    let (w, h) = (lay.w, lay.h);
    let (content, maxw, gutter, tw, wrap) =
      (lay.content, lay.maxw, lay.gutter, lay.tw, lay.wrap);
    let number = self.number;
    let bar = self.bar;
    let nw = gutter - PAD;
    {
      let b = self.buf_mut();
      if b.row_off >= b.lines.len() {
        b.row_off = b.lines.len() - 1;
      }
      if b.y >= b.lines.len() {
        b.y = b.lines.len() - 1;
      }
      if wrap {
        b.col_off = 0;
        let hrow = wrap_breaks(&b.lines[b.row_off], tw).len();
        if b.sub_off >= hrow {
          b.sub_off = hrow - 1;
        }
        let y = b.y;
        let brc = wrap_breaks(&b.lines[y], tw);
        let cs = brc
          .partition_point(|&s| s <= b.x.min(b.lines[y].len()))
          .saturating_sub(1);
        if y < b.row_off || (y == b.row_off && cs < b.sub_off) {
          b.row_off = y;
          b.sub_off = cs;
        } else {
          let mut below = y - b.row_off >= content;
          if !below {
            let mut rows = 0usize;
            let mut li = b.row_off;
            while li < y {
              let hh = wrap_breaks(&b.lines[li], tw).len();
              rows += if li == b.row_off { hh - b.sub_off } else { hh };
              li += 1;
            }
            rows += if y == b.row_off {
              cs + 1 - b.sub_off
            } else {
              cs + 1
            };
            below = rows > content;
          }
          if below {
            // scroll so that the cursor's screen row becomes the last one
            let mut remaining = content;
            if cs + 1 >= remaining {
              b.row_off = y;
              b.sub_off = cs + 1 - remaining;
            } else {
              remaining -= cs + 1;
              let mut li = y;
              loop {
                if li == 0 {
                  b.row_off = 0;
                  b.sub_off = 0;
                  break;
                }
                li -= 1;
                let hh = wrap_breaks(&b.lines[li], tw).len();
                if hh >= remaining {
                  b.row_off = li;
                  b.sub_off = hh - remaining;
                  break;
                }
                remaining -= hh;
              }
            }
          }
        }
      } else {
        b.sub_off = 0;
        if b.y < b.row_off {
          b.row_off = b.y;
        }
        if b.y >= b.row_off + content {
          b.row_off = b.y - content + 1;
        }
        if b.x < b.col_off {
          b.col_off = b.x;
        }
        let line = &b.lines[b.y];
        if row_col(line, b.col_off, b.x, usize::MAX) >= tw {
          let mut acc = 0usize;
          let mut s = b.x;
          while s > 0 {
            let cwid = cell_width(line[s - 1], 0).max(1);
            if acc + cwid > tw.saturating_sub(1) {
              break;
            }
            acc += cwid;
            s -= 1;
          }
          b.col_off = s;
        }
      }
    }
    if self.syntax {
      let b = self.buf_mut();
      let end = (b.row_off + content).min(b.lines.len().saturating_sub(1));
      let path = b.path.clone();
      b.syn.update(path.as_deref(), &b.lines, end);
    }
    let search_re = if self.show_search && !self.search.is_empty() {
      Regex::new(&self.search).ok()
    } else {
      None
    };
    let mode = self.mode;
    let ghost: Option<&String> = if self.ai_ghost && mode == Mode::Insert {
      self.ai_suggestion.as_ref()
    } else {
      None
    };
    let b = &self.buffers[self.current];
    let bounds = self
      .visual_anchor
      .filter(|_| mode == Mode::Visual || mode == Mode::VisualLine)
      .map(|(ay, ax)| {
        let cur = (b.y, b.x);
        if (ay, ax) <= cur {
          ((ay, ax), cur)
        } else {
          (cur, (ay, ax))
        }
      });
    // One string per screen row; only rows that changed are sent to the terminal.
    let seg_starts = |line: &[char]| -> Vec<usize> {
      if wrap {
        wrap_breaks(line, tw)
      } else {
        vec![b.col_off]
      }
    };
    let mut rows: Vec<String> = Vec::with_capacity(h);
    let mut li = b.row_off;
    let mut sg = b.sub_off;
    let mut br: Vec<usize> = if li < b.lines.len() {
      seg_starts(&b.lines[li][..])
    } else {
      Vec::new()
    };
    let mut marks: Vec<bool> = Vec::new();
    let mut marks_for = usize::MAX;
    let mut pending: std::collections::VecDeque<String> =
      std::collections::VecDeque::new();
    for _row in 0..content {
      if let Some(gl) = pending.pop_front() {
        // extra lines of a multi-line suggestion, shown below the cursor line (virtual rows)
        let mut r = String::with_capacity(w + 32);
        r.push_str(BASE);
        r.push_str("\x1b[K");
        r.push(' ');
        for _ in 0..nw {
          r.push(' ');
        }
        let (g, gused) = ghost_line(&gl, 0, tw);
        r.push_str(&g);
        if bar && gused < tw {
          let _ = write!(r, "\x1b[{}G{} {}", maxw, BAR_BG, BASE);
        }
        rows.push(r);
        continue;
      }
      let mut r = String::with_capacity(w + 32);
      r.push_str(BASE);
      r.push_str("\x1b[K");
      let mut used = 0usize;
      let mut extra: Vec<String> = Vec::new();
      if li >= b.lines.len() {
        r.push(' ');
        r.push_str(fg(Hl::Comment));
        r.push('~');
      } else {
        let line = &b.lines[li];
        r.push(' '); // left margin (Vim: foldcolumn=1)
        if number {
          if sg == 0 {
            let _ = write!(
              r,
              "\x1b[38;5;243m{:>width$} {}",
              li + 1,
              fg(Hl::Text),
              width = nw.saturating_sub(1)
            );
          } else {
            for _ in 0..nw {
              r.push(' ');
            }
          }
        }
        if marks_for != li {
          marks_for = li;
          marks.clear();
          if let Some(re) = &search_re {
            marks = vec![false; line.len()];
            let text: String = line.iter().collect();
            for m in re.find_iter(&text) {
              let a = text[..m.start()].chars().count();
              let z = text[..m.end()].chars().count();
              for q in a..z.min(marks.len()) {
                marks[q] = true;
              }
            }
          }
        }
        let classes: Option<&[Hl]> =
          if self.syntax { b.syn.line(li) } else { None };
        let start = br[sg.min(br.len() - 1)];
        let end = if wrap {
          br.get(sg + 1).copied().unwrap_or(line.len())
        } else {
          line.len()
        };
        // Current SGR state of the row. Escapes are only emitted when the state changes, so a
        // selected (or search-highlighted) run costs one escape, not ~30 bytes per character.
        // That per-character overhead is what made scrolling in Visual mode lag.
        let mut sty = Sty::Plain(Hl::Text);
        // Selection range of this line as [sel_a, sel_z) in char indices (empty if none).
        let (sel_a, sel_z) = match bounds {
          Some((a, z)) if li >= a.0 && li <= z.0 => {
            if mode == Mode::VisualLine {
              (0, usize::MAX)
            } else {
              let sa = if li == a.0 { a.1 } else { 0 };
              let sz = if li == z.0 { z.1 + 1 } else { usize::MAX };
              (sa, sz)
            }
          }
          _ => (0, 0),
        };
        let mut col = 0usize;
        for idx in start..end {
          let c = line[idx];
          let mut cw = cell_width(c, col);
          if c == '\t' {
            cw = cw.min(tw.saturating_sub(col)).max(1);
          }
          if !wrap && col + cw > tw {
            break;
          }
          let selected = idx >= sel_a && idx < sel_z;
          let hit = marks.get(idx).copied().unwrap_or(false);
          let special = if c == '\t' { None } else { display_repr(c) };
          let want = if selected {
            Sty::Sel
          } else if hit {
            Sty::Hit
          } else if special.is_some() {
            Sty::Plain(Hl::Const)
          } else {
            Sty::Plain(
              classes
                .and_then(|cl| cl.get(idx))
                .copied()
                .unwrap_or(Hl::Text),
            )
          };
          if want != sty {
            match want {
              Sty::Sel => {
                r.push_str(BASE);
                r.push_str("\x1b[7m");
              }
              Sty::Hit => {
                r.push_str(BASE);
                r.push_str("\x1b[43;30m");
              }
              Sty::Plain(k) => {
                if !matches!(sty, Sty::Plain(_)) {
                  r.push_str(BASE);
                }
                if k != Hl::Text || matches!(sty, Sty::Plain(_)) {
                  r.push_str(fg(k));
                }
              }
            }
            sty = want;
          }
          if c == '\t' {
            for _ in 0..cw {
              r.push(' ');
            }
          } else if let Some(s) = special {
            r.push_str(&s);
          } else {
            r.push(c);
          }
          col += cw;
        }
        // An empty selected line still shows one selected cell, as in Vim.
        if line.is_empty() && sel_a < sel_z && sel_a == 0 && col < tw {
          if sty != Sty::Sel {
            r.push_str(BASE);
            r.push_str("\x1b[7m");
          }
          r.push(' ');
          col += 1;
          sty = Sty::Sel;
        }
        if !matches!(sty, Sty::Plain(_)) {
          r.push_str(BASE);
        }
        if li == b.y && sg + 1 >= br.len() {
          if let Some(g) = ghost {
            let mut parts = g.split('\n');
            if let Some(first) = parts.next() {
              let (s, u) = ghost_line(first, col, tw);
              r.push_str(&s);
              col += u;
            }
            for (n, l) in parts.enumerate() {
              if n >= MAX_GHOST_ROWS {
                break;
              }
              extra.push(l.to_string());
            }
          }
        }
        used = col;
      }
      // Faint bar in the last column (Vim: colorcolumn). Text that reaches that column hides it,
      // so a row without the bar means "this line goes on".
      if bar && used < tw {
        let _ = write!(r, "\x1b[{}G{} {}", maxw, BAR_BG, BASE);
      }
      rows.push(r);
      pending.extend(extra);
      if li < b.lines.len() {
        sg += 1;
        if sg >= br.len() {
          li += 1;
          sg = 0;
          br = if li < b.lines.len() {
            seg_starts(&b.lines[li][..])
          } else {
            Vec::new()
          };
        }
      }
    }
    let mode_name = match mode {
      Mode::Normal => "NORMAL",
      Mode::Insert => {
        if self.overwrite {
          "REPLACE"
        } else {
          "INSERT"
        }
      }
      Mode::Command => "COMMAND",
      Mode::Visual => "VISUAL",
      Mode::VisualLine => "V-LINE",
    };
    let status = format!(
      " {}{}{}{} | {} | {}:{} | buf {}/{} | kvi {} ",
      self.current_path(),
      if b.dirty { " [+]" } else { "" },
      if b.raw { " [binary]" } else { "" },
      if b.undo_off { " [no undo]" } else { "" },
      mode_name,
      b.y + 1,
      b.x + 1,
      self.current + 1,
      self.buffers.len(),
      VERSION
    );
    let mut sline: String = status.chars().take(w).collect();
    let pad = w.saturating_sub(sline.chars().count());
    for _ in 0..pad {
      sline.push(' ');
    }
    let mut r = String::from(BASE);
    r.push_str("\x1b[48;5;238m\x1b[38;5;251m");
    r.push_str(&sline);
    r.push_str(BASE);
    rows.push(r);
    let message = self.confirm.as_deref().unwrap_or(&self.status);
    let mut r = String::from(BASE);
    r.push_str("\x1b[K");
    r.push_str(&truncate_middle(message, w));
    rows.push(r);
    // cursor position
    let y = b.y.min(b.lines.len() - 1);
    let crow;
    let ccol;
    {
      let line = &b.lines[y];
      if wrap {
        let brc = wrap_breaks(line, tw);
        let cs = brc
          .partition_point(|&s| s <= b.x.min(line.len()))
          .saturating_sub(1);
        let mut rr = 0usize;
        let mut l2 = b.row_off;
        while l2 < y {
          let hh = wrap_breaks(&b.lines[l2], tw).len();
          rr += if l2 == b.row_off {
            hh.saturating_sub(b.sub_off)
          } else {
            hh
          };
          l2 += 1;
        }
        rr += if y == b.row_off {
          cs.saturating_sub(b.sub_off)
        } else {
          cs
        };
        crow = rr;
        ccol = row_col(line, brc[cs], b.x, tw);
      } else {
        crow = y.saturating_sub(b.row_off);
        ccol = row_col(line, b.col_off, b.x, usize::MAX);
      }
    }
    let cursor = (
      (crow + 1).min(content),
      (gutter + ccol + 1).min(maxw).max(1),
    );
    let size = (w, h);
    let resized = self.prev_size != size;
    let stale = resized || self.prev.len() != rows.len();
    let mut body = String::new();
    let mut changed = resized;
    for (i, r) in rows.iter().enumerate() {
      if stale || self.prev[i] != *r {
        let _ = write!(body, "\x1b[{};1H{}", i + 1, r);
        changed = true;
      }
    }
    let mut o = String::new();
    if changed {
      o.push_str("\x1b[?25l");
    }
    if resized {
      o.push_str(BASE);
      o.push_str("\x1b[2J");
    }
    o.push_str(&body);
    if changed || cursor != self.prev_cursor {
      let _ = write!(o, "\x1b[{};{}H", cursor.0, cursor.1);
    }
    if changed {
      o.push_str("\x1b[?25h");
    }
    if !o.is_empty() {
      out(&o);
    }
    self.prev = rows;
    self.prev_size = size;
    self.prev_cursor = cursor;
  }
}

const HELP_TEXT: &str = r#"KVI @VERSION@ - a small, fast, Vim-like terminal editor (part of uutils-extra, made for Kyanite Linux)

USAGE
  kvi [OPTIONS] [+LINE] [FILE ...]

OPTIONS
  -h, --help        Show this help and exit.
  -V, --version     Show the version and exit.
  -b, --binary      Open every file byte-exact (binary mode). This happens automatically for files
                    with NUL bytes, invalid UTF-8 or mixed line endings; -b forces it for any file.
  --view            Open the files in the read-only large-file viewer, whatever their size.
  --syntax          Start with syntax highlighting on (needs a build with --features syntax).
  --config-demo     Print a complete, commented demo configuration file and exit.
  --config-path     Print the path where KVI looks for its configuration file and exit.
  +LINE             Put the cursor on LINE of the first file.
  FILE ...          Any number of files. Each one is a buffer: :n next, :N previous, :ls list.

CONFIGURATION FILE
  Location : ~/.kvi/config   (or $KVI_HOME/config; `kvi --config-path` prints the exact path)
  Create it: mkdir -p ~/.kvi && kvi --config-demo > ~/.kvi/config
  Format   : key=value lines, # starts a comment. `kvi --config-demo` lists every option with its
             default value; options without a default are included commented out.
  Options  :
    tabstop=2              Width of a tab and of the Tab key (1-16).
    expandtab=on           Tab inserts spaces (off: real tab). Makefile and *.go always use real tabs.
    number=off             Line numbers.
    wrap=on                Wrap long lines (off: horizontal scrolling).
    bar=on                 Faint bar in the last column; text that reaches it hides it, so a row
                           without the bar means the line ended there.
    columns=auto           Text width: auto = terminal width (87 if it cannot be detected), or 20-500.
    syntax=off             Syntax highlighting.
    syntax_max_lines=200000  No highlighting beyond this line (keeps huge files fast).
    max_file_mb=auto       Largest file opened in the editor; bigger ones open in the viewer.
                           auto = 1/24 of the free RAM, between 32 and 256 MB.
    chunk_mb=4             Viewer cache chunk size in MB (1-1024).
    ai_provider=           openai | anthropic | gemini (empty: detect from ai_url).
    ai_url=                Endpoint (empty: the provider's official one; {model} is replaced).
    ai_model=              Model name (required for anthropic and gemini).
    ai_tokens=256          Maximum tokens of one suggestion.
    ai_key_env=            Name of the environment variable holding the API key.
    ai_auto=off            Automatic AI suggestions, shown as gray text while you type.
    ai_delay=1.5           Seconds without typing before a suggestion is requested (0.2-600).
    ai_min_interval=3      Minimum seconds between two automatic requests (0-3600).
  Inside the editor: :set shows the settings, :set tabstop=4 / expandtab / noexpandtab / number /
  nonumber / wrap / nowrap / bar / nobar / columns=87 / columns=auto / syntax / nosyntax change them
  for the session, and :saveconfig writes them to the file (comments and other lines are kept).

NORMAL MODE
  Move     h j k l and arrows, w b e, 0 ^ $, { }, gg G, H M L, PageUp PageDown (Ctrl-F Ctrl-B),
           Ctrl-D Ctrl-U (half page), mouse click and wheel
  Insert   i a A I o O      Esc returns to Normal mode
  Edit     x dd dw d0 d$ dgg dG, cw cc ciw c$, C D s S r J, u (undo), Ctrl-R (redo), . (repeat)
  Copy     yy p P, v (select) V (select lines) then y or d
  Search   / ? n N * #  (regular expressions), m' marks
  Other    : starts a command

VISUAL MODE (v characters, V lines)
  Move     every Normal-mode motion: h j k l, w b e, 0 ^ $, { }, gg G, H M L, PageUp PageDown,
           Ctrl-D Ctrl-U Ctrl-F Ctrl-B, n N * #, mouse click and wheel
  Act      y (yank)  d x (delete)  c s (change)  p P (paste)  ~ u U (toggle/lower/upper case)
  Other    o (go to the other end)  v V (switch kind, or leave)  Esc (leave)

INSERT MODE
  Arrows Home End PageUp PageDown Backspace Delete Insert (overwrite) Ctrl-S (save)
  Tab         spaces up to the next tab stop (see tabstop / expandtab)
  Ctrl-V      next key literally: Ctrl-V Tab, Ctrl-V Enter (^M), Ctrl-V xHH (byte), Ctrl-V uHHHH
  Ctrl-N      ask the AI for a completion; Ctrl-Y accepts it, Ctrl-E (or any other key) dismisses
  Gray text   with ai_auto=on a gray suggestion appears by itself after you pause (ai_delay) with the
              cursor at the end of a line: Tab or Ctrl-Y accepts it, any other key dismisses it.
              Ctrl-N / Ctrl-Y / Ctrl-E keep working the same whatever ai_auto is.
  Pasting is bracketed: pasted text is inserted literally as ONE undo step.

COMMANDS
  :w [FILE]  :w! [FILE]  :q  :q!  :wq  :x  :e FILE  :ls  :readonly  :writable
  :n  :N  :first  :last  :bn  :bp  :buffer N         Several files
  :s/re/new/g  :%s/re/new/g  :noh                    Substitute and clear highlighting
  :set ...   :saveconfig                             Settings (see above)
  :syntax on|off|info                                Highlighting; info names the detected syntax
  :recover  :recover-as FILE  :recover-discard       Crash recovery (see below)
  :120 (any number)                                  Go to that line
  :help                                              Short reminder

LAYOUT
  Lines wrap at the text width with a 1-column left margin (like Vim's foldcolumn=1) and the faint
  bar in the last column (like colorcolumn). Set columns=N to use a narrower text area.

BINARY FILES
  Opened byte-exact and written back identically: no line-ending or encoding changes, no refusal.
  The status line shows [binary]; control bytes appear as ^@ ^M ^[ and invalid bytes as <ff>.

LARGE FILES (GB to TB)
  Files above the editing limit (or any file with --view) open in a read-only viewer that never loads
  the file: it keeps the first chunk, the last chunk and a few chunks around the cursor in memory,
  and reads everything else from disk when needed.
    j k Space b d u   scroll          g G   start / end            h l   scroll sideways
    / ? pattern       search forward / backward (regular expression, matches are highlighted)
    n N               next / previous match, continuing from where you are (any key cancels a scan)
    :120  :0x1F00  :50%  :$   go to line 120 / byte offset / percent / end (in hex view :120 is a byte offset)
    x                 hex view      q   quit the viewer
  No syntax highlighting and no line numbers are shown in the viewer (offsets and percentages are).
  Editing needs the file in memory, so it is limited by max_file_mb.

SYNTAX HIGHLIGHTING
  Built with --features syntax. Off by default; --syntax or :syntax on or syntax=on enables it.
  Palette: habamax. Highlighting stops after syntax_max_lines lines so huge files stay responsive.

AI COMPLETION
  Works with OpenAI and any OpenAI-compatible server, Anthropic Claude and Google Gemini.
  https endpoints use the system `curl`; plain http (for example a local server) works without it.
  The API key is read from the environment, never from the config file: KVI_AI_KEY (overrides all),
  the variable named by ai_key_env, or OPENAI_API_KEY / ANTHROPIC_API_KEY / GEMINI_API_KEY.
  About 150 lines before and 50 after the cursor are sent to the endpoint you configured.
  Automatic suggestions (ai_auto=on) make one request per typing pause, at most one every
  ai_min_interval seconds; raise ai_delay and ai_min_interval to use the API less. They are skipped
  in binary and read-only buffers. :set ai_auto / :set noai_auto toggle them for the session.

FILES, SAFETY AND RECOVERY
  ~/.kvi/config                            configuration
  ~/.kvi/file_backups/recovery|backups|metadata   everything else (nothing is left next to your files
                                           except short-lived .NAME.kvi-tmp-* atomic-write temporaries)
  Saving is atomic, detects external changes and keeps the previous version in backups/ (newest 20,
  older ones are pruned only after 7 days). Unsaved work is autosaved; when you open a file whose
  recovery matches it, the recovery loads into the buffer marked modified (u returns to the disk text).
  If the file changed meanwhile nothing is loaded or deleted: use :recover. :q! deletes the recovery
  data of the buffers you explicitly discard.

ENVIRONMENT
  KVI_HOME          Directory used instead of ~/.kvi
  KVI_MAX_FILE_MB   Overrides max_file_mb
  KVI_AI_KEY        API key for AI completion
"#;
const DEMO_CONFIG: &str = r#"# ===========================================================================
# KVI configuration file
# ===========================================================================
# Put this file at:   ~/.kvi/config        (or $KVI_HOME/config)
# Create it with:     mkdir -p ~/.kvi && kvi --config-demo > ~/.kvi/config
# `kvi --config-path` prints the exact location on your system.
#
# Format: one key=value per line. Lines starting with # are comments.
# Uncommented lines show the built-in DEFAULT value. Commented lines (#key=value) are options
# that have no fixed default or that you will rarely need: remove the leading # to enable them.
# Inside the editor, :set changes a setting for the session and :saveconfig writes
# tabstop, expandtab, number, wrap, bar, columns and syntax back to this file,
# keeping your comments and every other line.

# ---------------------------------------------------------------- Editing
# Width of a tab character and of the Tab key, 1 to 16.
tabstop=2
# on: the Tab key inserts spaces. off: it inserts a real tab.
# (Makefile and *.go files always get real tabs.)
expandtab=on
# Show line numbers.
number=off

# ---------------------------------------------------------------- Layout
# on: long lines wrap at the text width. off: scroll horizontally instead.
wrap=on
# Faint bar in the last column. Text that reaches that column hides it,
# so a row without the bar means the line ended there.
bar=on
# Text width: auto = the terminal width (87 when it cannot be detected), or a number from 20 to 500.
columns=auto

# ---------------------------------------------------------------- Syntax highlighting
# Needs a binary built with --features syntax. --syntax on the command line also enables it.
syntax=off
# No highlighting beyond this line number, so that huge files stay fast.
syntax_max_lines=200000

# ---------------------------------------------------------------- Large files
# Files bigger than this (in MB) open in the read-only viewer instead of the editor.
# Default: automatic, 1/24 of the free RAM clamped between 32 and 256 MB.
# The environment variable KVI_MAX_FILE_MB overrides it.
#max_file_mb=128
# Viewer cache chunk size in MB, 1 to 1024. The viewer keeps the first chunk, the last chunk
# and a few recently used ones in memory.
chunk_mb=4

# ---------------------------------------------------------------- AI completion
# Insert mode: Ctrl-N asks for a completion, Ctrl-Y accepts it, Ctrl-E dismisses it.
# Provider: openai (also every OpenAI-compatible server), anthropic or gemini.
# Empty: detected from ai_url.
#ai_provider=openai
# Endpoint. Empty: the provider's official URL. {model} is replaced by ai_model.
#ai_url=https://api.openai.com/v1/chat/completions
#ai_url=https://api.anthropic.com/v1/messages
#ai_url=https://generativelanguage.googleapis.com/v1beta/models/{model}:generateContent
#ai_url=http://127.0.0.1:8080/v1/chat/completions
# Model name (required for anthropic and gemini).
#ai_model=YOUR_MODEL_NAME
# Maximum tokens of one suggestion (raise it for models that "think" before answering).
ai_tokens=256
# Name of the environment variable that holds your API key. Default: OPENAI_API_KEY,
# ANTHROPIC_API_KEY or GEMINI_API_KEY, according to the provider (KVI_AI_KEY overrides all).
# Never write the key itself in this file.
#ai_key_env=MY_API_KEY

# ---------------------------------------------------------------- Automatic AI suggestions (gray text)
# Like most AI plugins, KVI can suggest by itself while you type in Insert mode (with the cursor at the end
# of a line): after you pause, the suggestion appears in gray; Tab or Ctrl-Y accepts it, any other key
# dismisses it. The manual keys Ctrl-N / Ctrl-Y / Ctrl-E work the same whatever these settings are.
# Needs the AI settings above (provider or URL, model, key).
ai_auto=off
# Seconds you must stop typing before a suggestion is requested (0.2 to 600).
ai_delay=1.5
# Minimum seconds between two automatic requests, to limit how much the API is used (0 to 3600).
ai_min_interval=3
"#;
fn print_help() {
  print!("{}", HELP_TEXT.replace("@VERSION@", VERSION));
}
fn parse_args() -> (Vec<PathBuf>, usize, bool) {
  let mut files = Vec::new();
  let mut line = 1;
  let mut syntax = false;
  for a in env::args().skip(1) {
    if a == "--help" || a == "-h" {
      print_help();
      process::exit(0);
    }
    if a == "--version" || a == "-V" {
      println!("kvi {VERSION}");
      process::exit(0);
    }
    if a == "--config-demo" {
      print!("{}", DEMO_CONFIG);
      process::exit(0);
    }
    if a == "--config-path" {
      match config_path() {
        Some(p) => println!("{}", p.display()),
        None => println!("(HOME is not set: set KVI_HOME)"),
      }
      process::exit(0);
    }
    if a == "--view" {
      FORCE_VIEW.store(true, Ordering::Relaxed);
      continue;
    }
    if a == "-b" || a == "--binary" {
      FORCE_BINARY.store(true, Ordering::Relaxed);
      continue;
    }
    if a == "--syntax" {
      syntax = true;
      continue;
    }
    if let Some(n) = a.strip_prefix('+') {
      if let Ok(v) = n.parse::<usize>() {
        line = v.max(1);
        continue;
      }
    }
    if a.starts_with('-') {
      eprintln!("kvi: unknown option: {a}");
      process::exit(2);
    }
    files.push(PathBuf::from(a));
  }
  (files, line, syntax)
}
// ---- Editing limit (RAM based) and the unlimited read-only viewer --------------------
// The editor keeps the whole file in memory as chars and every undo step / recovery snapshot is a full copy,
// so editing is bounded by RAM. Bigger files open in the viewer instead of being refused.
static MAX_OPEN_MB: AtomicU64 = AtomicU64::new(0);
fn mem_available_mb() -> Option<u64> {
  let s = fs::read_to_string("/proc/meminfo").ok()?;
  for l in s.lines() {
    if let Some(r) = l.strip_prefix("MemAvailable:") {
      let kb: u64 = r.trim().trim_end_matches("kB").trim().parse().ok()?;
      return Some(kb / 1024);
    }
  }
  None
}
fn config_lookup(key: &str) -> Option<String> {
  let text = fs::read_to_string(config_path()?).ok()?;
  let mut found = None;
  for raw in text.lines() {
    let line = raw.trim();
    if line.starts_with('#') {
      continue;
    }
    if let Some((k, v)) = line.split_once('=') {
      if k.trim() == key {
        found = Some(v.trim().to_string());
      }
    }
  }
  found
}
fn max_open_bytes() -> u64 {
  let cached = MAX_OPEN_MB.load(Ordering::Relaxed);
  if cached != 0 {
    return cached * 1048576;
  }
  let from_env = env::var("KVI_MAX_FILE_MB")
    .ok()
    .and_then(|v| v.trim().parse::<u64>().ok());
  let from_cfg =
    config_lookup("max_file_mb").and_then(|v| v.parse::<u64>().ok());
  let auto = mem_available_mb()
    .map(|m| (m / 24).clamp(32, 256))
    .unwrap_or(128);
  let mb = from_env.or(from_cfg).filter(|m| *m > 0).unwrap_or(auto);
  MAX_OPEN_MB.store(mb, Ordering::Relaxed);
  mb * 1048576
}
fn is_too_big(p: &Path) -> bool {
  fs::metadata(p)
    .map(|m| {
      m.is_file()
        && (FORCE_VIEW.load(Ordering::Relaxed) || m.len() > max_open_bytes())
    })
    .unwrap_or(false)
}

const PAGER_BUF: usize = 64 * 1024;
const PAGER_LINE_CAP: usize = 32 * 1024;
const CHECKPOINT_STRIDE: u64 = 64 * 1024 * 1024;
static SYNTAX_MAX_LINES: AtomicUsize = AtomicUsize::new(200_000);
static CHUNK_MB: AtomicU64 = AtomicU64::new(4);
static FORCE_VIEW: AtomicBool = AtomicBool::new(false);
fn syntax_max_lines() -> usize {
  SYNTAX_MAX_LINES.load(Ordering::Relaxed)
}
fn chunk_bytes() -> usize {
  (CHUNK_MB.load(Ordering::Relaxed).max(1) * 1048576) as usize
}
#[derive(Clone, Copy, PartialEq, Eq)]
enum Dir {
  Fwd,
  Back,
}
fn human_bytes(n: u64) -> String {
  let units = ["B", "KB", "MB", "GB", "TB", "PB"];
  let mut v = n as f64;
  let mut u = 0usize;
  while v >= 1024.0 && u < units.len() - 1 {
    v /= 1024.0;
    u += 1;
  }
  if u == 0 {
    format!("{n} B")
  } else {
    format!("{v:.1} {}", units[u])
  }
}

// The viewer never loads the file. It keeps a few big chunks in memory: the FIRST chunk and the LAST chunk
// (pinned, so `g` and `G` are instant) plus the most recently used ones around the cursor. Long scans
// (search, line jumps) read straight from disk so they do not flush that cache.
struct Pager {
  file: File,
  len: u64,
  top: u64,
  left: usize,
  hex: bool,
  chunk: usize,
  cache: std::cell::RefCell<Vec<(u64, Vec<u8>)>>, // (chunk index, bytes); front = most recently used
  checkpoints: std::cell::RefCell<Vec<(u64, u64)>>, // (1-based line number, byte offset), ascending
}
impl Pager {
  fn new(file: File, len: u64) -> Pager {
    Pager {
      file,
      len,
      top: 0,
      left: 0,
      hex: false,
      chunk: chunk_bytes(),
      cache: std::cell::RefCell::new(Vec::new()),
      checkpoints: std::cell::RefCell::new(vec![(1, 0)]),
    }
  }
  fn read_raw(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
    use std::os::unix::fs::FileExt;
    loop {
      match self.file.read_at(buf, off) {
        Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
        r => return r,
      }
    }
  }
  fn ensure_chunk(&self, idx: u64) -> io::Result<()> {
    {
      let mut c = self.cache.borrow_mut();
      if let Some(p) = c.iter().position(|(i, _)| *i == idx) {
        if p > 0 {
          let e = c.remove(p);
          c.insert(0, e);
        }
        return Ok(());
      }
    }
    let ch = self.chunk as u64;
    let start = idx * ch;
    let want = (self.len.saturating_sub(start)).min(ch) as usize;
    let mut data = vec![0u8; want];
    let mut got = 0usize;
    while got < want {
      let n = self.read_raw(start + got as u64, &mut data[got..])?;
      if n == 0 {
        break;
      }
      got += n;
    }
    data.truncate(got);
    let last_idx = self.len.saturating_sub(1) / ch;
    let mut c = self.cache.borrow_mut();
    c.insert(0, (idx, data));
    while c.len() > 6 {
      match c.iter().rposition(|(i, _)| *i != 0 && *i != last_idx) {
        Some(p) => {
          c.remove(p);
        }
        None => break,
      }
    }
    Ok(())
  }
  // Cached read; may return less than asked (end of the chunk), callers loop.
  fn read_at(&self, off: u64, buf: &mut [u8]) -> io::Result<usize> {
    if off >= self.len || buf.is_empty() {
      return Ok(0);
    }
    let ch = self.chunk as u64;
    let idx = off / ch;
    let within = (off % ch) as usize;
    self.ensure_chunk(idx)?;
    let cache = self.cache.borrow();
    let data = match cache.iter().find(|(i, _)| *i == idx) {
      Some((_, d)) => d,
      None => return Ok(0),
    };
    if within >= data.len() {
      return Ok(0);
    }
    let n = (data.len() - within).min(buf.len());
    buf[..n].copy_from_slice(&data[within..within + n]);
    Ok(n)
  }
  fn next_line_start(&self, mut off: u64) -> io::Result<u64> {
    let mut buf = vec![0u8; PAGER_BUF];
    while off < self.len {
      let n = self.read_at(off, &mut buf)?;
      if n == 0 {
        break;
      }
      if let Some(i) = buf[..n].iter().position(|&b| b == b'\n') {
        return Ok(off + i as u64 + 1);
      }
      off += n as u64;
    }
    Ok(self.len)
  }
  // Offset of the last '\n' strictly before `end`.
  fn rfind_newline_before(&self, end: u64) -> io::Result<Option<u64>> {
    let mut buf = vec![0u8; PAGER_BUF];
    let mut end = end.min(self.len);
    while end > 0 {
      let start = end.saturating_sub(PAGER_BUF as u64);
      let want = (end - start) as usize;
      let mut got = 0usize;
      while got < want {
        let n = self.read_at(start + got as u64, &mut buf[got..want])?;
        if n == 0 {
          break;
        }
        got += n;
      }
      if let Some(i) = buf[..got].iter().rposition(|&b| b == b'\n') {
        return Ok(Some(start + i as u64));
      }
      end = start;
    }
    Ok(None)
  }
  fn line_start_containing(&self, pos: u64) -> io::Result<u64> {
    Ok(match self.rfind_newline_before(pos)? {
      Some(i) => i + 1,
      None => 0,
    })
  }
  fn prev_line_start(&self, off: u64) -> io::Result<u64> {
    if off == 0 {
      Ok(0)
    } else {
      self.line_start_containing(off - 1)
    }
  }
  fn last_line_start(&self) -> io::Result<u64> {
    if self.len == 0 {
      return Ok(0);
    }
    let mut last = [0u8; 1];
    self.read_at(self.len - 1, &mut last)?;
    if last[0] == b'\n' {
      self.line_start_containing(self.len - 1)
    } else {
      self.line_start_containing(self.len)
    }
  }
  fn lines_from(&self, from: u64, count: usize) -> io::Result<Vec<Vec<u8>>> {
    let mut out: Vec<Vec<u8>> = Vec::new();
    let mut cur: Vec<u8> = Vec::new();
    let mut off = from;
    let mut buf = vec![0u8; PAGER_BUF];
    'scan: while off < self.len && out.len() < count {
      let n = self.read_at(off, &mut buf)?;
      if n == 0 {
        break;
      }
      for &b in &buf[..n] {
        if b == b'\n' {
          out.push(std::mem::take(&mut cur));
          if out.len() >= count {
            break 'scan;
          }
        } else if cur.len() < PAGER_LINE_CAP {
          cur.push(b);
        }
      }
      off += n as u64;
    }
    if out.len() < count && !cur.is_empty() {
      out.push(cur);
    }
    Ok(out)
  }
  fn hex_rows(
    &self,
    from: u64,
    count: usize,
  ) -> io::Result<Vec<(u64, Vec<u8>)>> {
    let mut buf = vec![0u8; count * 16];
    let mut got = 0usize;
    while got < buf.len() {
      let n = self.read_at(from + got as u64, &mut buf[got..])?;
      if n == 0 {
        break;
      }
      got += n;
    }
    Ok(
      buf[..got]
        .chunks(16)
        .enumerate()
        .map(|(i, c)| (from + (i * 16) as u64, c.to_vec()))
        .collect(),
    )
  }
  fn max_top_hex(&self) -> u64 {
    (self.len.saturating_sub(1) / 16) * 16
  }
  fn step(&self, top: u64, down: bool) -> io::Result<u64> {
    if self.hex {
      return Ok(if down {
        (top + 16).min(self.max_top_hex())
      } else {
        top.saturating_sub(16)
      });
    }
    if down {
      let n = self.next_line_start(top)?;
      Ok(if n >= self.len { top } else { n })
    } else {
      self.prev_line_start(top)
    }
  }
  fn scroll(&mut self, count: usize, down: bool) -> io::Result<()> {
    for _ in 0..count {
      let t = self.step(self.top, down)?;
      if t == self.top {
        break;
      }
      self.top = t;
    }
    Ok(())
  }
  fn goto_end(&mut self, rows: usize) -> io::Result<()> {
    if self.hex {
      self.top = self
        .max_top_hex()
        .saturating_sub((rows.saturating_sub(1) * 16) as u64);
    } else {
      let mut t = self.last_line_start()?;
      for _ in 1..rows {
        if t == 0 {
          break;
        }
        t = self.prev_line_start(t)?;
      }
      self.top = t;
    }
    Ok(())
  }
  fn goto_percent(&mut self, pct: u64, rows: usize) -> io::Result<()> {
    if pct >= 100 {
      return self.goto_end(rows);
    }
    let off = ((self.len as u128 * pct as u128) / 100) as u64;
    self.top = if self.hex {
      off - off % 16
    } else {
      self.line_start_containing(off)?
    };
    Ok(())
  }
  fn toggle_hex(&mut self) -> io::Result<()> {
    if self.hex {
      self.hex = false;
      self.top = self.line_start_containing(self.top)?;
    } else {
      self.hex = true;
      self.top -= self.top % 16;
    }
    Ok(())
  }
  fn scan_size(&self) -> usize {
    (self.chunk * 2).max(1 << 20)
  }
  // 1-based line number -> byte offset of its start. Scans from the nearest checkpoint (one is recorded
  // every 64 MiB while scanning), so repeated jumps get cheaper. Any key interrupts.
  fn offset_of_line(&self, line: u64) -> io::Result<Option<u64>> {
    if line <= 1 {
      return Ok(Some(0));
    }
    let (mut cur_line, mut off, append_ok) = {
      let cps = self.checkpoints.borrow();
      let p = cps.partition_point(|&(l, _)| l <= line);
      let (l, o) = cps[p - 1];
      (l, o, p == cps.len())
    };
    let mut last_cp = off;
    let mut buf = vec![0u8; self.scan_size()];
    while off < self.len {
      if wait_for_input(0).unwrap_or(false) {
        let _ = read_key();
        return Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"));
      }
      let n = self.read_raw(off, &mut buf)?;
      if n == 0 {
        break;
      }
      for (i, &b) in buf[..n].iter().enumerate() {
        if b == b'\n' {
          cur_line += 1;
          let pos = off + i as u64 + 1;
          if cur_line == line {
            return Ok(if pos < self.len { Some(pos) } else { None });
          }
          if append_ok && pos < self.len && pos - last_cp >= CHECKPOINT_STRIDE {
            self.checkpoints.borrow_mut().push((cur_line, pos));
            last_cp = pos;
          }
        }
      }
      off += n as u64;
    }
    Ok(None)
  }
  fn goto_number(&mut self, n: u64) -> String {
    if self.hex {
      self.top = (n.min(self.len.saturating_sub(1)) / 16) * 16;
      return String::new();
    }
    match self.offset_of_line(n) {
      Ok(Some(o)) => {
        self.top = o;
        String::new()
      }
      Ok(None) => format!("Line {n} is past the end of the file"),
      Err(e) => {
        if e.kind() == io::ErrorKind::Interrupted {
          "Interrupted".to_string()
        } else {
          format!("read error: {e}")
        }
      }
    }
  }
  // Forward regex search over raw bytes in line-aligned blocks; any key interrupts. `progress` gets the bytes scanned.
  fn search_forward(
    &self,
    re: &regex::bytes::Regex,
    from: u64,
    progress: &mut dyn FnMut(u64),
  ) -> io::Result<Option<u64>> {
    let mut off = from;
    let mut buf = vec![0u8; self.scan_size()];
    while off < self.len {
      if wait_for_input(0).unwrap_or(false) {
        let _ = read_key();
        return Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"));
      }
      let mut got = 0usize;
      while got < buf.len() {
        let n = self.read_raw(off + got as u64, &mut buf[got..])?;
        if n == 0 {
          break;
        }
        got += n;
      }
      if got == 0 {
        break;
      }
      let mut end = got;
      if off + (got as u64) < self.len {
        if let Some(i) = buf[..got].iter().rposition(|&b| b == b'\n') {
          end = i + 1;
        }
      }
      if let Some(m) = re.find(&buf[..end]) {
        return Ok(Some(off + m.start() as u64));
      }
      off += end as u64;
      progress(off - from);
    }
    Ok(None)
  }
  // Backward search: blocks are read from the end towards the start; the last match before `before` wins.
  fn search_backward(
    &self,
    re: &regex::bytes::Regex,
    before: u64,
    progress: &mut dyn FnMut(u64),
  ) -> io::Result<Option<u64>> {
    let scan = self.scan_size() as u64;
    let origin = before.min(self.len);
    let mut end = origin;
    let mut buf = vec![0u8; scan as usize];
    while end > 0 {
      if wait_for_input(0).unwrap_or(false) {
        let _ = read_key();
        return Err(io::Error::new(io::ErrorKind::Interrupted, "interrupted"));
      }
      let start = end.saturating_sub(scan);
      let want = (end - start) as usize;
      let mut got = 0usize;
      while got < want {
        let n = self.read_raw(start + got as u64, &mut buf[got..want])?;
        if n == 0 {
          break;
        }
        got += n;
      }
      // the partial first line of this block belongs to the previous (earlier) block
      let mut data_start = 0usize;
      if start > 0 {
        if let Some(i) = buf[..got].iter().position(|&b| b == b'\n') {
          data_start = i + 1;
        }
      }
      if data_start >= got {
        data_start = 0;
      }
      if let Some(m) = re.find_iter(&buf[data_start..got]).last() {
        return Ok(Some(start + data_start as u64 + m.start() as u64));
      }
      end = if data_start > 0 {
        start + data_start as u64
      } else {
        start
      };
      progress(origin - end);
    }
    Ok(None)
  }
}
fn pager_search(
  pg: &mut Pager,
  re: &regex::bytes::Regex,
  dir: Dir,
  include_current: bool,
  progress: &mut dyn FnMut(u64),
) -> String {
  let res = match dir {
    Dir::Fwd => {
      let from = if include_current {
        Ok(pg.top)
      } else if pg.hex {
        Ok(pg.top + 16)
      } else {
        pg.next_line_start(pg.top)
      };
      match from {
        Ok(f) => pg.search_forward(re, f, progress),
        Err(e) => Err(e),
      }
    }
    Dir::Back => pg.search_backward(re, pg.top, progress),
  };
  match res {
    Ok(Some(off)) => {
      if pg.hex {
        pg.top = off - off % 16;
        String::new()
      } else {
        match pg.line_start_containing(off) {
          Ok(s) => {
            pg.top = s;
            String::new()
          }
          Err(e) => format!("read error: {e}"),
        }
      }
    }
    Ok(None) => match dir {
      Dir::Fwd => "Pattern not found until the end of the file".to_string(),
      Dir::Back => "Pattern not found before this point".to_string(),
    },
    Err(e) => {
      if e.kind() == io::ErrorKind::Interrupted {
        "Search interrupted".to_string()
      } else {
        format!("search error: {e}")
      }
    }
  }
}
fn pager_text(
  bytes: &[u8],
  left: usize,
  width: usize,
  re: Option<&regex::bytes::Regex>,
) -> String {
  let marks: Vec<bool> = match re {
    Some(r) => {
      let mut m = vec![false; bytes.len()];
      for x in r.find_iter(bytes) {
        for k in x.start()..x.end().min(m.len()) {
          m[k] = true;
        }
      }
      m
    }
    None => Vec::new(),
  };
  let (text, _) = decode_raw(bytes);
  let mut o = String::new();
  let mut col = 0usize;
  let mut special = false;
  let mut hl = false;
  let mut boff = 0usize;
  for (idx, c) in text.chars().enumerate() {
    let blen = if raw_byte(c).is_some() {
      1
    } else {
      c.len_utf8()
    };
    let marked = marks.get(boff).copied().unwrap_or(false);
    boff += blen;
    if idx < left {
      continue;
    }
    let cw = cell_width(c, col);
    if col + cw > width {
      break;
    }
    if marked != hl {
      if marked {
        o.push_str("\x1b[43;30m");
      } else {
        o.push_str(BASE);
        special = false;
      }
      hl = marked;
    }
    if let Some(s) = display_repr(c) {
      if !hl {
        o.push_str(fg(Hl::Const));
        special = true;
      }
      o.push_str(&s);
    } else {
      if special && !hl {
        o.push_str(fg(Hl::Text));
        special = false;
      }
      if c == '\t' {
        for _ in 0..cw {
          o.push(' ');
        }
      } else {
        o.push(c);
      }
    }
    col += cw;
  }
  if hl {
    o.push_str(BASE);
  } else if special {
    o.push_str(fg(Hl::Text));
  }
  o
}
fn hex_row(off: u64, bytes: &[u8], width: usize) -> String {
  let mut s = format!("{off:08x} ");
  for i in 0..16 {
    if i == 8 {
      s.push(' ');
    }
    match bytes.get(i) {
      Some(b) => {
        let _ = write!(s, " {b:02x}");
      }
      None => s.push_str("   "),
    }
  }
  s.push_str("  |");
  for &b in bytes {
    s.push(if (0x20..0x7f).contains(&b) {
      b as char
    } else {
      '.'
    });
  }
  s.push('|');
  s.chars().take(width).collect()
}

fn run() -> io::Result<()> {
  unsafe {
    libc::setlocale(libc::LC_CTYPE, b"\0".as_ptr() as *const libc::c_char);
  }
  let (files, line, syntax) = parse_args();
  let big: Vec<PathBuf> =
    files.iter().filter(|p| is_too_big(p)).cloned().collect();
  let files: Vec<PathBuf> =
    files.into_iter().filter(|p| !is_too_big(p)).collect();
  let only_big = files.is_empty() && !big.is_empty();
  let mut ed = Editor::new(files, line);
  let cfg_note = ed.load_config();
  ed.syntax = ed.syntax || (syntax && cfg!(feature = "syntax"));
  let mut terminal = Terminal::new()?;
  out("\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1006h\x1b[?2004h");
  ed.acquire_recovery_lock();
  ed.startup_recovery();
  if syntax && !cfg!(feature = "syntax") {
    ed.msg("This build has no syntax support (rebuild with --features syntax)");
  }
  if let Some(n) = cfg_note {
    if ed.status.starts_with("KVI ready") {
      ed.msg(n);
    }
  }
  ed.current = 0;

  for p in &big {
    if let Err(e) = ed.view_large(p) {
      ed.msg(format!("viewer: {e}"));
    }
    ed.prev.clear();
  }
  if only_big {
    ed.running = false;
  }
  if ed.buffers.len() > 1 && ed.status.starts_with("KVI ready") {
    let n = ed.buffers.len();
    ed.msg(format!("{n} files: :n next, :N previous, :ls list"));
  }
  let mut last_size = terminal_size();
  let mut last_render = std::time::Instant::now();
  while ed.running {
    // Skip drawing intermediate frames while keys are queued (held j/k, wheel bursts): handle
    // them all, then draw once. Still draw at least every 40 ms so the screen keeps moving.
    if !input_pending()
      || last_render.elapsed() >= Duration::from_millis(40)
    {
      ed.render();
      last_render = std::time::Instant::now();
    }
    let key: Option<Key> = loop {
      let old_status = ed.status.clone();
      ed.autosave();
      if ed.poll_ai() {
        ed.render();
      }
      ed.ai_auto_tick();
      if ed.status != old_status {
        ed.render();
      }
      match wait_for_input(
        if ed.ai_rx.is_some() || (ed.ai_auto && ed.mode == Mode::Insert) {
          100
        } else {
          500
        },
      ) {
        Ok(true) => match read_key() {
          Ok(k) => break Some(k),
          Err(e) => {
            ed.msg(format!("Input error: {e}"));
            break None;
          }
        },
        Ok(false) => {
          let size = terminal_size();
          if size != last_size {
            last_size = size;
            ed.render();
          }
        }
        Err(e) if e.kind() == io::ErrorKind::Interrupted => {}
        Err(e) => {
          ed.msg(format!("Input poll error: {e}"));
          break None;
        }
      }
    };
    let Some(k) = key else {
      break;
    };
    if ed.mode == Mode::Insert {
      ed.ai_edited = true;
      ed.ai_last_key = std::time::Instant::now();
    }
    if k == Key::Escape {
      ed.ai_edited = false;
    }
    if ed.ai_suggestion.is_some()
      && k != Key::Ctrl('Y')
      && !(ed.ai_ghost && k == Key::Char('\t'))
    {
      let was_ghost = ed.ai_ghost;
      ed.ai_suggestion = None;
      ed.ai_ghost = false;
      if !was_ghost {
        ed.msg("");
      }
    }
    match k {
      Key::Ctrl('S') => {
        ed.save_file(None, false);
      }
      Key::Paste => {
        let t = take_paste();
        ed.paste_text(&t);
      }
      Key::Ctrl('Q') | Key::Ctrl('C') => ed.quit(false),
      _ => ed.input(k),
    }
  }
  let discard = ed.force_quit;
  for b in &mut ed.buffers {
    if b.dirty {
      if discard {
        b.discard_own_recovery();
      } else {
        let _ = b.autosave();
      }
    }
  }
  for b in &mut ed.buffers {
    if let Some(l) = b.lock.take() {
      let _ = fs::remove_file(l);
    }
  }
  terminal.restore();
  println!();
  Ok(())
}
pub fn main() {
  if let Err(e) = run() {
    eprintln!("kvi: {e}");
    process::exit(1);
  }
}

#[cfg(test)]
mod tests {
  use super::*;
  fn feed(bytes: &[u8]) {
    INBUF.with(|q| q.borrow_mut().extend(bytes.iter().copied()));
  }
  #[test]
  fn arrows_csi_and_ss3() {
    feed(b"\x1b[A\x1bOB\x1b[C\x1bOD");
    assert_eq!(read_key().unwrap(), Key::Up);
    assert_eq!(read_key().unwrap(), Key::Down);
    assert_eq!(read_key().unwrap(), Key::Right);
    assert_eq!(read_key().unwrap(), Key::Left);
  }
  #[test]
  fn tab_is_a_char() {
    feed(b"\t");
    assert_eq!(read_key().unwrap(), Key::Char('\t'));
  }
  #[test]
  fn esc_does_not_swallow_next_key() {
    feed(b"\x1bj");
    assert_eq!(read_key().unwrap(), Key::Escape);
    assert_eq!(read_key().unwrap(), Key::Char('j'));
  }
  #[test]
  fn sgr_mouse_click_release_and_wheel() {
    feed(b"\x1b[<0;10;5M\x1b[<0;10;5m\x1b[<64;1;1M\x1b[<65;1;1M");
    assert_eq!(
      read_key().unwrap(),
      Key::Mouse {
        button: 0,
        x: 9,
        y: 4,
        release: false,
        wheel: 0
      }
    );
    assert_eq!(
      read_key().unwrap(),
      Key::Mouse {
        button: 0,
        x: 9,
        y: 4,
        release: true,
        wheel: 0
      }
    );
    assert_eq!(
      read_key().unwrap(),
      Key::Mouse {
        button: 64,
        x: 0,
        y: 0,
        release: false,
        wheel: -1
      }
    );
    assert_eq!(
      read_key().unwrap(),
      Key::Mouse {
        button: 65,
        x: 0,
        y: 0,
        release: false,
        wheel: 1
      }
    );
  }
  #[test]
  fn x10_mouse_click() {
    feed(&[0x1b, b'[', b'M', 32, 32 + 10, 32 + 5]);
    assert_eq!(
      read_key().unwrap(),
      Key::Mouse {
        button: 0,
        x: 9,
        y: 4,
        release: false,
        wheel: 0
      }
    );
  }
  #[test]
  fn bracketed_paste_is_literal() {
    feed(b"\x1b[200~dd\r\n\tx:q!\x1b[201~j");
    assert_eq!(read_key().unwrap(), Key::Paste);
    assert_eq!(take_paste(), "dd\n\tx:q!");
    assert_eq!(read_key().unwrap(), Key::Char('j'));
  }
}

#[cfg(test)]
mod binary_tests {
  use super::*;
  fn roundtrip(data: &[u8]) -> (bool, Vec<u8>) {
    let d = split_content(data, false).unwrap();
    let raw = d.raw;
    (
      raw,
      to_file_bytes(&serialize(&d.lines, d.eol, d.final_nl), raw),
    )
  }
  #[test]
  fn nul_and_invalid_utf8_roundtrip_byte_exact() {
    let data: Vec<u8> = vec![
      0x00, 0xff, b'a', b'\n', 0xc3, 0x28, b'\r', b'\n', 0x80, b'z',
    ];
    let (raw, back) = roundtrip(&data);
    assert!(raw);
    assert_eq!(back, data);
  }
  #[test]
  fn no_trailing_newline_is_preserved() {
    let (_, back) = roundtrip(b"\x00abc");
    assert_eq!(back, b"\x00abc".to_vec());
  }
  #[test]
  fn mixed_line_endings_open_raw_and_roundtrip() {
    let data = b"a\r\nb\nc\r\n".to_vec();
    let (raw, back) = roundtrip(&data);
    assert!(raw);
    assert_eq!(back, data);
  }
  #[test]
  fn plain_text_stays_text() {
    let d = split_content(b"a\r\nb\r\n", false).unwrap();
    assert!(!d.raw);
    assert!(d.eol == Eol::Crlf);
    assert!(d.final_nl);
    let d = split_content("héllo\n".as_bytes(), false).unwrap();
    assert!(!d.raw);
  }
  #[test]
  fn dash_b_forces_raw() {
    let d = split_content(b"plain\n", true).unwrap();
    assert!(d.raw);
  }
  #[test]
  fn private_use_collision_is_refused() {
    let mut data = "x".as_bytes().to_vec();
    data.extend_from_slice("\u{F0041}".as_bytes());
    data.push(0xff);
    assert!(split_content(&data, false).is_err());
  }
  #[test]
  fn json_roundtrip_and_extract() {
    assert_eq!(json_escape("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
    let body = r#"{"choices":[{"message":{"role":"assistant","reasoning_content":"x","content":"fn a() {\n}\u00e9"}}]}"#;
    assert_eq!(
      extract_ai_text(AiKind::OpenAi, body).unwrap(),
      "fn a() {\n}é"
    );
  }
  #[test]
  fn chunked_body_is_decoded() {
    assert_eq!(
      dechunk(b"4\r\nWiki\r\n5\r\npedia\r\n0\r\n\r\n"),
      b"Wikipedia".to_vec()
    );
  }
}

#[cfg(test)]
mod layout_tests {
  use super::*;
  fn v(s: &str) -> Vec<char> {
    s.chars().collect()
  }
  #[test]
  fn wrap_breaks_split_at_width() {
    assert_eq!(wrap_breaks(&v("abcdefghij"), 4), vec![0, 4, 8]);
    assert_eq!(wrap_breaks(&Vec::<char>::new(), 4), vec![0]);
  }
  #[test]
  fn exact_fit_does_not_add_an_empty_row() {
    assert_eq!(wrap_breaks(&v("abcd"), 4), vec![0]);
  }
  #[test]
  fn row_col_counts_cells() {
    assert_eq!(row_col(&v("abcdef"), 2, 5, 10), 3);
    assert_eq!(row_col(&v("abc"), 0, 0, 10), 0);
  }
}
#[cfg(test)]
mod pager_tests {
  use super::*;
  fn tmp_pager(tag: &str, data: &[u8], chunk: usize) -> Pager {
    let p =
      env::temp_dir().join(format!("kvi-pager-test-{}-{tag}", process::id()));
    fs::write(&p, data).unwrap();
    let mut pg = Pager::new(File::open(&p).unwrap(), data.len() as u64);
    pg.chunk = chunk;
    pg
  }
  fn noprogress() -> impl FnMut(u64) {
    |_| {}
  }
  #[test]
  fn lines_and_offsets_without_trailing_newline_at_any_chunk_size() {
    for chunk in [3usize, 4, 5, 64] {
      let pg = tmp_pager(&format!("a{chunk}"), b"one\ntwo\nthree", chunk);
      assert_eq!(pg.next_line_start(0).unwrap(), 4);
      assert_eq!(pg.next_line_start(8).unwrap(), 13);
      assert_eq!(pg.prev_line_start(8).unwrap(), 4);
      assert_eq!(pg.prev_line_start(4).unwrap(), 0);
      assert_eq!(pg.last_line_start().unwrap(), 8);
      assert_eq!(
        pg.lines_from(0, 10).unwrap(),
        vec![b"one".to_vec(), b"two".to_vec(), b"three".to_vec()]
      );
      assert_eq!(pg.offset_of_line(3).unwrap(), Some(8));
      assert_eq!(pg.offset_of_line(4).unwrap(), None);
    }
  }
  #[test]
  fn lines_and_offsets_with_trailing_newline() {
    let pg = tmp_pager("b", b"a\nb\n", 3);
    assert_eq!(pg.last_line_start().unwrap(), 2);
    assert_eq!(
      pg.lines_from(0, 10).unwrap(),
      vec![b"a".to_vec(), b"b".to_vec()]
    );
    assert_eq!(pg.offset_of_line(3).unwrap(), None);
  }
  #[test]
  fn cache_keeps_first_and_last_chunk_and_stays_bounded() {
    let data: Vec<u8> = (0..200u8).collect();
    let pg = tmp_pager("c", &data, 10);
    for off in [0u64, 35, 77, 120, 150, 199, 10, 90] {
      let mut b = [0u8; 1];
      assert_eq!(pg.read_at(off, &mut b).unwrap(), 1);
      assert_eq!(b[0], off as u8);
    }
    let c = pg.cache.borrow();
    assert!(c.len() <= 6);
    assert!(c.iter().any(|(i, _)| *i == 0));
    assert!(c.iter().any(|(i, _)| *i == 19));
  }
  #[test]
  fn search_forward_and_backward_cross_blocks() {
    let mut data = Vec::new();
    for _ in 0..100_000 {
      data.extend_from_slice(b"line\n");
    }
    let off1 = data.len() as u64;
    data.extend_from_slice(b"needle\n");
    for _ in 0..300_000 {
      data.extend_from_slice(b"line\n");
    }
    let off2 = data.len() as u64;
    data.extend_from_slice(b"needle\n");
    for _ in 0..200_000 {
      data.extend_from_slice(b"line\n");
    }
    let len = data.len() as u64;
    let pg = tmp_pager("d", &data, 4096);
    let re = regex::bytes::Regex::new("(?m)^needle").unwrap();
    assert_eq!(
      pg.search_forward(&re, 0, &mut noprogress()).unwrap(),
      Some(off1)
    );
    assert_eq!(
      pg.search_forward(&re, off1 + 7, &mut noprogress()).unwrap(),
      Some(off2)
    );
    assert_eq!(
      pg.search_forward(&re, off2 + 7, &mut noprogress()).unwrap(),
      None
    );
    assert_eq!(
      pg.search_backward(&re, len, &mut noprogress()).unwrap(),
      Some(off2)
    );
    assert_eq!(
      pg.search_backward(&re, off2, &mut noprogress()).unwrap(),
      Some(off1)
    );
    assert_eq!(
      pg.search_backward(&re, off1, &mut noprogress()).unwrap(),
      None
    );
  }
  #[test]
  fn percent_and_text_highlighting() {
    let mut pg = tmp_pager("e", b"aaa\nbbb\nccc\nddd\n", 4);
    pg.goto_percent(50, 3).unwrap();
    assert_eq!(pg.top, 8);
    let re = regex::bytes::Regex::new("b+").unwrap();
    let s = pager_text(b"abbc", 0, 20, Some(&re));
    assert!(s.contains("\x1b[43;30mbb"));
  }
}

#[cfg(test)]
mod ai_and_config_tests {
  use super::*;
  #[test]
  fn extracts_text_for_each_provider() {
    let a = r#"{"id":"msg_1","type":"message","role":"assistant","content":[{"type":"text","text":"let x = 1;"}],"stop_reason":"end_turn"}"#;
    assert_eq!(extract_ai_text(AiKind::Anthropic, a).unwrap(), "let x = 1;");
    let g = r#"{"candidates":[{"content":{"parts":[{"text":"foo()"}],"role":"model"},"finishReason":"STOP"}]}"#;
    assert_eq!(extract_ai_text(AiKind::Gemini, g).unwrap(), "foo()");
    assert_eq!(
      extract_api_error(
        r#"{"error":{"code":401,"message":"bad key","status":"X"}}"#
      ),
      "bad key"
    );
  }
  #[test]
  fn provider_detection_and_requests() {
    assert_eq!(
      ai_kind("", "https://api.anthropic.com/v1/messages"),
      AiKind::Anthropic
    );
    assert_eq!(ai_kind("","https://generativelanguage.googleapis.com/v1beta/models/x:generateContent"),AiKind::Gemini);
    assert_eq!(
      ai_kind("", "http://127.0.0.1:8080/v1/chat/completions"),
      AiKind::OpenAi
    );
    assert_eq!(ai_kind("gemini", "http://example"), AiKind::Gemini);
    let b = ai_build(AiKind::Anthropic, "u", "m", 64, "f.rs", "a", "b");
    assert!(b.contains("\"max_tokens\":64") && b.contains("\"system\""));
    let b = ai_build(
      AiKind::OpenAi,
      "https://api.openai.com/v1/chat/completions",
      "m",
      64,
      "f.rs",
      "a",
      "b",
    );
    assert!(b.contains("max_completion_tokens") && !b.contains("temperature"));
    let b = ai_build(AiKind::Gemini, "u", "m", 64, "f.rs", "a", "b");
    assert!(b.contains("maxOutputTokens"));
    let h = ai_headers(AiKind::Anthropic, Some("k"));
    assert!(h.iter().any(|(n, v)| n == "x-api-key" && v == "k"));
    assert_eq!(curl_esc("a\"b\\c\nd"), "a\\\"b\\\\c\\nd");
  }
  #[test]
  fn demo_config_parses_without_warnings_and_matches_defaults() {
    let dir =
      env::temp_dir().join(format!("kvi-config-test-{}", process::id()));
    fs::create_dir_all(&dir).unwrap();
    fs::write(dir.join("config"), DEMO_CONFIG).unwrap();
    env::set_var("KVI_HOME", &dir);
    let mut e = Editor::new(Vec::new(), 1);
    assert_eq!(e.load_config(), None);
    assert_eq!(tabstop(), 2);
    assert!(
      e.expandtab
        && e.wrap
        && e.bar
        && !e.number
        && !e.syntax
        && e.columns.is_none()
    );
    assert_eq!(e.ai_tokens, 256);
  }
  #[test]
  fn help_mentions_every_config_key_of_the_demo() {
    for line in DEMO_CONFIG.lines() {
      let l = line.trim_start_matches('#');
      if let Some((k, _)) = l.split_once('=') {
        if k.chars().all(|c| c.is_ascii_lowercase() || c == '_')
          && !k.is_empty()
        {
          assert!(HELP_TEXT.contains(k), "help does not mention {k}");
        }
      }
    }
  }
}

#[cfg(test)]
mod ghost_tests {
  use super::*;
  #[test]
  fn auto_suggestion_waits_for_the_pause_and_the_interval() {
    // auto, insert, not busy, nothing pending, edited
    assert!(!ai_auto_due(
      true, true, false, false, true, 0.5, 1.5, None, 3.0
    )); // still typing
    assert!(ai_auto_due(
      true, true, false, false, true, 1.5, 1.5, None, 3.0
    )); // paused long enough
    assert!(!ai_auto_due(
      true,
      true,
      false,
      false,
      true,
      2.0,
      1.5,
      Some(1.0),
      3.0
    )); // too soon after the last request
    assert!(ai_auto_due(
      true,
      true,
      false,
      false,
      true,
      2.0,
      1.5,
      Some(3.0),
      3.0
    ));
    assert!(!ai_auto_due(
      false, true, false, false, true, 9.0, 1.5, None, 3.0
    )); // feature off
    assert!(!ai_auto_due(
      true, false, false, false, true, 9.0, 1.5, None, 3.0
    )); // not in Insert mode
    assert!(!ai_auto_due(
      true, true, true, false, true, 9.0, 1.5, None, 3.0
    )); // request already running
    assert!(!ai_auto_due(
      true, true, false, true, true, 9.0, 1.5, None, 3.0
    )); // a suggestion is already showing
    assert!(!ai_auto_due(
      true, true, false, false, false, 9.0, 1.5, None, 3.0
    )); // nothing typed since the last request
  }
  #[test]
  fn ghost_line_is_gray_and_stops_at_the_row_end() {
    let (s, used) = ghost_line("abcdef", 0, 3);
    assert_eq!(used, 3);
    assert!(
      s.starts_with("\x1b[38;5;243m") && s.contains("abc") && !s.contains('d')
    );
    let (_, used) = ghost_line("ab", 5, 10);
    assert_eq!(used, 2);
    let (s, used) = ghost_line("a\u{1b}b", 0, 10); // control characters are never sent to the terminal
    assert_eq!(used, 2);
    assert_eq!(s.matches('\u{1b}').count(), 4); // only our own sequences: 1 gray + 3 in the reset
  }
}
