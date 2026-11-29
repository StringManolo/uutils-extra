// KVI - small, standalone vi-style terminal editor for uutils-extra.

use regex::Regex;
use std::env;
use std::ffi::OsString;
use std::fs::{self, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process;
use std::time::{Duration, SystemTime, UNIX_EPOCH};
use std::fmt::Write as FmtWrite;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const UNDO_LIMIT: usize = 200;
const RECOVERY_MAGIC: &[u8] = b"KVI-RECOVERY-2\n";
const AUTOSAVE_EVERY: u64 = 5;
const AUTOSAVE_IDLE: Duration = Duration::from_secs(2);

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode { Normal, Insert, Command, Visual, VisualLine }
#[derive(Clone, Copy, PartialEq, Eq)]
enum Eol { Lf, Crlf }
impl Eol { fn bytes(self) -> &'static str { match self { Self::Lf => "\n", Self::Crlf => "\r\n" } } }

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Key {
    Char(char), Ctrl(char), Enter, Escape, Backspace, Delete, Insert,
    Up, Down, Left, Right, Home, End, PageUp, PageDown, Unknown, Paste,
    Mouse { button: u16, x: usize, y: usize, release: bool, wheel: i8 },
}

struct Terminal { original: libc::termios, active: bool }
impl Terminal {
    fn new() -> io::Result<Self> {
        let fd = io::stdin().as_raw_fd();
        if unsafe { libc::isatty(fd) } != 1 { return Err(io::Error::new(io::ErrorKind::Other, "stdin is not a terminal")); }
        let mut original: libc::termios = unsafe { std::mem::zeroed() };
        if unsafe { libc::tcgetattr(fd, &mut original) } != 0 { return Err(io::Error::last_os_error()); }
        let mut raw = original;
        unsafe { libc::cfmakeraw(&mut raw); }
        raw.c_cc[libc::VMIN] = 1; raw.c_cc[libc::VTIME] = 0;
        if unsafe { libc::tcsetattr(fd, libc::TCSAFLUSH, &raw) } != 0 { return Err(io::Error::last_os_error()); }
        Ok(Self { original, active: true })
    }
    fn restore(&mut self) {
        if self.active { unsafe { libc::tcsetattr(io::stdin().as_raw_fd(), libc::TCSAFLUSH, &self.original); } self.active = false; out("\x1b[?2004l\x1b[?1000l\x1b[?1006l\x1b[0m\x1b[?25h\x1b[?1049l"); }
    }
}
impl Drop for Terminal { fn drop(&mut self) { self.restore(); } }

fn terminal_size() -> (usize, usize) {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    if unsafe { libc::ioctl(io::stdout().as_raw_fd(), libc::TIOCGWINSZ, &mut ws) } == 0 && ws.ws_col > 0 && ws.ws_row > 0 { (ws.ws_col as usize, ws.ws_row as usize) } else { (80, 24) }
}
fn out(s: &str) { let mut o = io::stdout(); let _ = o.write_all(s.as_bytes()); let _ = o.flush(); }

// ---- Input layer ---------------------------------------------------------------
// All terminal input goes through our own byte queue, filled with libc::read.
// The previous code read through io::stdin(), which Rust buffers internally: bytes could sit in
// that buffer while poll() on the fd said "nothing to read". That broke ESC timeouts, fast mouse
// events and pasted text. Sequences may now arrive split across several reads.
thread_local! {
    static INBUF: std::cell::RefCell<std::collections::VecDeque<u8>> = std::cell::RefCell::new(std::collections::VecDeque::new());
    static PASTE: std::cell::RefCell<String> = std::cell::RefCell::new(String::new());
}
fn take_paste() -> String { PASTE.with(|p| std::mem::take(&mut *p.borrow_mut())) }
fn buffered_byte() -> Option<u8> { INBUF.with(|q| q.borrow_mut().pop_front()) }
fn unread_byte(b: u8) { INBUF.with(|q| q.borrow_mut().push_front(b)); }
fn fill_input(ms: i32) -> io::Result<bool> {
    let mut p = libc::pollfd { fd: libc::STDIN_FILENO, events: libc::POLLIN, revents: 0 };
    let n = unsafe { libc::poll(&mut p, 1, ms) };
    if n < 0 {
        let e = io::Error::last_os_error();
        return if e.kind() == io::ErrorKind::Interrupted { Ok(false) } else { Err(e) };
    }
    if n == 0 || (p.revents & (libc::POLLIN | libc::POLLHUP | libc::POLLERR)) == 0 { return Ok(false); }
    let mut buf = [0u8; 4096];
    let r = unsafe { libc::read(libc::STDIN_FILENO, buf.as_mut_ptr() as *mut libc::c_void, buf.len()) };
    if r < 0 {
        let e = io::Error::last_os_error();
        return if matches!(e.kind(), io::ErrorKind::Interrupted | io::ErrorKind::WouldBlock) { Ok(false) } else { Err(e) };
    }
    if r == 0 { return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "terminal closed")); }
    INBUF.with(|q| q.borrow_mut().extend(buf[..r as usize].iter().copied()));
    Ok(true)
}
fn next_byte(ms: i32) -> io::Result<Option<u8>> {
    if let Some(b) = buffered_byte() { return Ok(Some(b)); }
    if fill_input(ms)? { Ok(buffered_byte()) } else { Ok(None) }
}
fn read_byte() -> io::Result<u8> { loop { if let Some(b) = next_byte(-1)? { return Ok(b); } } }
fn byte_timeout(ms: i32) -> Option<u8> { next_byte(ms).ok().flatten() }
fn wait_for_input(ms: i32) -> io::Result<bool> {
    if INBUF.with(|q| !q.borrow().is_empty()) { return Ok(true); }
    fill_input(ms)
}
fn read_char(first: u8) -> char {
    if first < 0x80 { return first as char; }
    let n = if first & 0xe0 == 0xc0 { 1 } else if first & 0xf0 == 0xe0 { 2 } else if first & 0xf8 == 0xf0 { 3 } else { return '\u{fffd}'; };
    let mut v = vec![first];
    for _ in 0..n { match byte_timeout(200) { Some(b) => v.push(b), None => return '\u{fffd}' } }
    String::from_utf8_lossy(&v).chars().next().unwrap_or('\u{fffd}')
}
fn mouse_key(cb: u16, x: usize, y: usize, release: bool) -> Key {
    if cb & 32 != 0 { return Key::Unknown; } // motion/drag reports are ignored
    let wheel: i8 = if cb & 64 != 0 { if cb & 1 == 0 { -1 } else { 1 } } else { 0 };
    Key::Mouse { button: cb, x, y, release, wheel }
}
fn read_paste() -> io::Result<Key> {
    const END: &[u8] = b"\x1b[201~";
    let mut data: Vec<u8> = Vec::new();
    loop {
        match next_byte(2000)? {
            Some(b) => { data.push(b); if data.ends_with(END) { data.truncate(data.len() - END.len()); break; } }
            None => break, // terminal went silent: keep what arrived
        }
    }
    let text = String::from_utf8_lossy(&data).replace("\r\n", "\n").replace('\r', "\n");
    PASTE.with(|p| *p.borrow_mut() = text);
    Ok(Key::Paste)
}
fn read_csi() -> io::Result<Key> {
    let mut seq: Vec<u8> = Vec::new();
    loop {
        let Some(b) = byte_timeout(100) else { return Ok(Key::Unknown) }; // incomplete sequence
        seq.push(b);
        if (0x40..=0x7e).contains(&b) { break; }
        if seq.len() > 64 { return Ok(Key::Unknown); }
    }
    let last = *seq.last().unwrap();
    if seq.len() == 1 && last == b'M' { // legacy X10 mouse: ESC [ M cb cx cy
        let mut raw = [0u8; 3];
        for slot in raw.iter_mut() { match byte_timeout(100) { Some(b) => *slot = b, None => return Ok(Key::Unknown) } }
        let cb = raw[0].saturating_sub(32) as u16;
        let x = (raw[1].saturating_sub(32) as usize).saturating_sub(1);
        let y = (raw[2].saturating_sub(32) as usize).saturating_sub(1);
        return Ok(mouse_key(cb, x, y, cb & 3 == 3 && cb & 64 == 0));
    }
    if seq.first() == Some(&b'<') { // SGR 1006 mouse: ESC [ < b ; x ; y (M|m)
        let body = String::from_utf8_lossy(&seq[1..seq.len() - 1]).into_owned();
        let mut p = body.split(';');
        if let (Some(a), Some(b), Some(c)) = (p.next(), p.next(), p.next()) {
            if let (Ok(cb), Ok(x), Ok(y)) = (a.parse::<u16>(), b.parse::<usize>(), c.parse::<usize>()) {
                return Ok(mouse_key(cb, x.saturating_sub(1), y.saturating_sub(1), last == b'm'));
            }
        }
        return Ok(Key::Unknown);
    }
    let params = String::from_utf8_lossy(&seq[..seq.len() - 1]).into_owned();
    if last == b'~' && params == "200" { return read_paste(); }
    let first = params.split(';').next().unwrap_or("");
    Ok(match last {
        b'A' => Key::Up, b'B' => Key::Down, b'C' => Key::Right, b'D' => Key::Left,
        b'H' => Key::Home, b'F' => Key::End,
        b'~' => match first { "1" | "7" => Key::Home, "2" => Key::Insert, "3" => Key::Delete, "4" | "8" => Key::End, "5" => Key::PageUp, "6" => Key::PageDown, _ => Key::Unknown },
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
                Some(b'A') => Key::Up, Some(b'B') => Key::Down, Some(b'C') => Key::Right, Some(b'D') => Key::Left,
                Some(b'H') => Key::Home, Some(b'F') => Key::End, _ => Key::Unknown,
            },
            Some(other) => { unread_byte(other); Key::Escape } // Esc followed quickly by a key: keep both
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
pub enum Hl { Text, Comment, Str, Keyword, Type, Ident, Const }
const BASE: &str = "\x1b[0m\x1b[48;5;234m\x1b[38;5;251m";
fn fg(h: Hl) -> &'static str {
    match h {
        Hl::Text => "\x1b[38;5;251m", Hl::Comment => "\x1b[38;5;243m", Hl::Str => "\x1b[38;5;71m", Hl::Keyword => "\x1b[38;5;139m",
        Hl::Type => "\x1b[38;5;67m", Hl::Ident => "\x1b[38;5;109m", Hl::Const => "\x1b[38;5;180m",
    }
}

// ---- Syntax highlighting: optional (cargo feature `syntax`), off by default ----
#[cfg(feature = "syntax")]
mod synhl {
    use super::Hl;
    use std::path::Path;
    use syntect::parsing::{ParseState, Scope, ScopeStack, SyntaxSet};
    const MAX_LINE: usize = 2000;
    struct Tbl { comment: Scope, string: Scope, rules: Vec<(Scope, Hl)> }
    impl Tbl {
        fn new() -> Self {
            // general -> specific: later entries win inside one scope
            let t = [
                ("keyword", Hl::Keyword), ("storage", Hl::Keyword), ("storage.type", Hl::Type), ("entity.name.tag", Hl::Keyword),
                ("entity.name.function", Hl::Ident), ("support.function", Hl::Ident), ("variable.function", Hl::Ident),
                ("entity.name.type", Hl::Type), ("entity.name.class", Hl::Type), ("entity.name.struct", Hl::Type),
                ("entity.name.enum", Hl::Type), ("entity.name.trait", Hl::Type), ("support.type", Hl::Type), ("support.class", Hl::Type),
                ("constant", Hl::Const), ("variable.language", Hl::Const),
            ];
            Tbl {
                comment: Scope::new("comment").unwrap(),
                string: Scope::new("string").unwrap(),
                rules: t.iter().filter_map(|&(s, h)| Scope::new(s).ok().map(|sc| (sc, h))).collect(),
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
                if t.comment.is_prefix_of(*s) { return Hl::Comment; }
                if t.string.is_prefix_of(*s) { return Hl::Str; }
                for (p, h) in &t.rules { if p.is_prefix_of(*s) { res = *h; } }
            }
            res
        })
    }
    fn detect(path: Option<&Path>, first: &str) -> Option<ParseState> {
        SS.with(|ss| {
            let mut syn = None;
            if let Some(p) = path {
                if let Some(name) = p.file_name().and_then(|n| n.to_str()) {
                    syn = ss.find_syntax_by_extension(name); // full file names such as Makefile, .bashrc
                    if syn.is_none() {
                        if let Some(ext) = p.extension().and_then(|e| e.to_str()) {
                            // closest available syntaxes for formats the default set does not ship
                            let ext = match ext { "ts" | "tsx" | "mjs" | "cjs" | "jsx" => "js", "kt" | "kts" => "java", e => e };
                            syn = ss.find_syntax_by_extension(ext);
                        }
                    }
                }
            }
            if syn.is_none() { syn = ss.find_syntax_by_first_line(first); }
            syn.map(|s| ParseState::new(s))
        })
    }
    fn hash_line(l: &[char]) -> u64 {
        let mut h = 0xcbf29ce484222325u64;
        for c in l { h ^= *c as u64; h = h.wrapping_mul(0x100000001b3); }
        h ^ (l.len() as u64)
    }
    fn classify_line(ss: &SyntaxSet, ps: &mut ParseState, st: &mut ScopeStack, line: &[char]) -> Vec<Hl> {
        let mut text: String = line.iter().collect();
        text.push('\n');
        let ops = match ps.parse_line(&text, ss) { Ok(o) => o, Err(_) => return vec![Hl::Text; line.len()] };
        let mut bytes = vec![Hl::Text; text.len()];
        let mut cur = classify(st);
        let mut last = 0usize;
        for (pos, op) in ops {
            let pos = pos.min(text.len()).max(last);
            for slot in &mut bytes[last..pos] { *slot = cur; }
            let _ = st.apply(&op);
            cur = classify(st);
            last = pos;
        }
        for slot in &mut bytes[last..] { *slot = cur; }
        let mut out = Vec::with_capacity(line.len());
        let mut b = 0usize;
        for c in line { out.push(bytes.get(b).copied().unwrap_or(Hl::Text)); b += c.len_utf8(); }
        out
    }
    struct Row { hash: u64, after: (ParseState, ScopeStack), cls: Vec<Hl> }
    // Per-line cache: row i stores the parser state AFTER line i. A line whose text changed invalidates
    // everything below it; unchanged prefixes are never re-parsed. Only lines up to the visible bottom are parsed.
    pub struct SynCache { resolved: bool, start: Option<(ParseState, ScopeStack)>, rows: Vec<Row> }
    impl SynCache {
        pub fn new() -> Self { SynCache { resolved: false, start: None, rows: Vec::new() } }
        pub fn line(&self, i: usize) -> Option<&[Hl]> { self.rows.get(i).map(|r| r.cls.as_slice()) }
        pub fn update(&mut self, path: Option<&Path>, lines: &[Vec<char>], upto: usize) {
            if !self.resolved {
                self.resolved = true;
                let first: String = lines.first().map(|l| l.iter().collect()).unwrap_or_default();
                self.start = detect(path, &first).map(|ps| (ps, ScopeStack::new()));
            }
            let Some(start) = self.start.as_ref() else { return };
            if lines.is_empty() { return; }
            let end = upto.min(lines.len() - 1);
            let mut valid = 0usize;
            while valid <= end && valid < self.rows.len() && self.rows[valid].hash == hash_line(&lines[valid]) { valid += 1; }
            if valid <= end { self.rows.truncate(valid); }
            while self.rows.len() <= end {
                let i = self.rows.len();
                let (mut ps, mut st) = if i == 0 { start.clone() } else { self.rows[i - 1].after.clone() };
                let line = &lines[i];
                let cls = if line.len() > MAX_LINE { vec![Hl::Text; line.len()] } else { SS.with(|ss| classify_line(ss, &mut ps, &mut st, line)) };
                self.rows.push(Row { hash: hash_line(line), after: (ps, st), cls });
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
        pub fn new() -> Self { SynCache }
        pub fn line(&self, _i: usize) -> Option<&[Hl]> { None }
        pub fn update(&mut self, _p: Option<&Path>, _l: &[Vec<char>], _u: usize) {}
    }
}
#[derive(Clone)]
struct Snapshot { lines: Vec<Vec<char>>, final_newline: bool, x: usize, y: usize }
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Fingerprint { len:u64, modified:u128, hash:u64 }
fn hash_bytes(bytes:&[u8])->u64{let mut h=0xcbf29ce484222325u64;for b in bytes{h^=*b as u64;h=h.wrapping_mul(0x100000001b3);}h}
fn read_stable(path:&Path)->io::Result<(Vec<u8>,Fingerprint)> {
    let before=fs::metadata(path)?;
    let bytes=fs::read(path)?;
    let after=fs::metadata(path)?;
    let modified_before=before.modified().unwrap_or(UNIX_EPOCH).duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let modified_after=after.modified().unwrap_or(UNIX_EPOCH).duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    if before.len()!=after.len() || before.dev()!=after.dev() || before.ino()!=after.ino() || modified_before!=modified_after || bytes.len() as u64!=after.len() {
        return Err(io::Error::new(io::ErrorKind::Other,"file changed while being read; retry to avoid using an inconsistent snapshot"));
    }
    let fp=Fingerprint{len:bytes.len() as u64,modified:modified_after,hash:hash_bytes(&bytes)};
    Ok((bytes,fp))
}
fn fingerprint(path:&Path)->io::Result<Fingerprint> { read_stable(path).map(|(_,fp)|fp) }
fn split_content(bytes:&[u8])->io::Result<(Vec<Vec<char>>,Eol,bool)> {
    if bytes.contains(&0) { return Err(io::Error::new(io::ErrorKind::InvalidData,"binary file (NUL byte detected)")); }
    let text=std::str::from_utf8(bytes).map_err(|e|io::Error::new(io::ErrorKind::InvalidData,format!("file is not valid UTF-8: {e}")))?;
    let crlf_count=text.matches("\r\n").count();
    let lf_count=text.matches('\n').count().saturating_sub(crlf_count);
    if crlf_count>0 && lf_count>0 { return Err(io::Error::new(io::ErrorKind::InvalidData,"mixed LF and CRLF line endings; refusing to normalize and potentially alter the file")); }
    let eol=if crlf_count>0 { Eol::Crlf } else { Eol::Lf };
    let final_nl=text.ends_with('\n');
    let mut lines:Vec<Vec<char>>=text.split('\n').map(|s|if eol==Eol::Crlf {s.strip_suffix('\r').unwrap_or(s).chars().collect()} else {s.chars().collect()}).collect();
    if final_nl && lines.len()>1 { lines.pop(); }
    if lines.is_empty(){lines.push(Vec::new());}
    Ok((lines,eol,final_nl))
}
fn serialize(lines:&[Vec<char>],eol:Eol,final_nl:bool)->String {
    let mut s=String::new(); for (i,l) in lines.iter().enumerate(){ for c in l{s.push(*c);} if i+1<lines.len() || final_nl{s.push_str(eol.bytes());} } s
}
fn atomic_write_mode(path:&Path,data:&[u8],private:bool,expected:Option<Fingerprint>,expect_missing:bool,lock_check:Option<&Path>,permissions:Option<fs::Permissions>)->io::Result<()> {
    let parent=path.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let nonce=SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_nanos();
    let mut tmp_name=OsString::from(".");tmp_name.push(path.file_name().unwrap_or_default());let suffix=format!(".kvi-tmp-{}-{nonce}",process::id());tmp_name.push(suffix.as_str());let tmp=parent.join(tmp_name);
    let mut opts=OpenOptions::new();opts.write(true).create_new(true);if private{opts.mode(0o600);}
    let mut f=opts.open(&tmp)?;
    let result:io::Result<()>=(||{f.write_all(data)?;if !private{let perms=permissions.or_else(||fs::metadata(path).ok().map(|m|m.permissions()));if let Some(perms)=perms{fs::set_permissions(&tmp,perms)?;}}f.sync_all()?;drop(f);if let Some(fp)=expected{if fingerprint(path).ok()!=Some(fp){return Err(io::Error::new(io::ErrorKind::Other,"target changed during atomic save"));}}if let Some(lock)=lock_check{let owner=fs::read_to_string(lock).ok().and_then(|s|s.trim().strip_prefix("pid=").and_then(|v|v.parse::<u32>().ok()));if owner!=Some(process::id()){return Err(io::Error::new(io::ErrorKind::PermissionDenied,"recovery lock ownership changed during autosave"));}}if expect_missing{fs::hard_link(&tmp,path)?;fs::remove_file(&tmp)?;}else{fs::rename(&tmp,path)?;}if let Ok(d)=File::open(parent){let _=d.sync_all();}Ok(())})();
    if result.is_err(){let _=fs::remove_file(&tmp);} result
}
fn atomic_write_checked(path:&Path,data:&[u8],expected:Option<Fingerprint>,expect_missing:bool)->io::Result<()>{atomic_write_mode(path,data,false,expected,expect_missing,None,None)}
fn atomic_write_with_permissions(path:&Path,data:&[u8],permissions:fs::Permissions)->io::Result<()>{atomic_write_mode(path,data,false,None,true,None,Some(permissions))}
fn atomic_write_private_locked(path:&Path,data:&[u8],lock:&Path,expected:Option<Fingerprint>,expect_missing:bool)->io::Result<()>{atomic_write_mode(path,data,true,expected,expect_missing,Some(lock),None)}
fn atomic_write_private_new(path:&Path,data:&[u8])->io::Result<()>{atomic_write_mode(path,data,true,None,true,None,None)}

// ---- Central store: ~/.kvi/file_backups/{recovery,backups,metadata} ----------
// Persistent auxiliary data lives here, not next to the user's files. Only the
// short-lived atomic-write temporary stays beside its target (rename needs the same filesystem).
const BACKUPS_KEEP:usize=20;
const BACKUPS_MIN_AGE_SECS:u64=7*24*3600;
fn secs_now()->u64{SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default().as_secs()}
fn kvi_root()->Option<PathBuf>{
    if let Some(v)=env::var_os("KVI_HOME").filter(|v|!v.is_empty()){return Some(PathBuf::from(v).join("file_backups"));}
    let home=env::var_os("HOME").filter(|v|!v.is_empty())?;
    Some(PathBuf::from(home).join(".kvi").join("file_backups"))
}
fn private_dir(d:&Path)->Option<()>{fs::DirBuilder::new().recursive(true).mode(0o700).create(d).ok()}
fn store_dir(kind:&str)->Option<PathBuf>{let d=kvi_root()?.join(kind);private_dir(&d)?;Some(d)}
fn file_id(path:&Path)->String{
    let name:String=path.file_name().unwrap_or_default().to_string_lossy().chars().map(|c|if c.is_ascii_alphanumeric()||c=='.'||c=='-'||c=='_'{c}else{'_'}).take(48).collect();
    format!("{:016x}-{}",hash_bytes(path.as_os_str().as_bytes()),name)
}
fn legacy_recovery_path(path:&Path)->PathBuf {
    let name=path.file_name().unwrap_or_default().to_string_lossy();
    path.parent().unwrap_or(Path::new(".")).join(format!(".{name}.kvi"))
}
fn recovery_path(path:&Path)->PathBuf {
    match store_dir("recovery"){Some(d)=>d.join(format!("{}.kvi",file_id(path))),None=>legacy_recovery_path(path)}
}
fn backup_dir(path:&Path)->Option<PathBuf>{let d=store_dir("backups")?.join(file_id(path));private_dir(&d)?;Some(d)}
fn backup_path(path:&Path)->PathBuf {
    if let Some(dir)=backup_dir(path){
        let now=secs_now();
        for n in 0u32..1000 {
            let candidate=dir.join(format!("{now:012}-{n:03}.bak"));
            if !path_entry_exists(&candidate){return candidate;}
        }
        return dir.join(format!("{now:012}-000.bak"));
    }
    let first=PathBuf::from(format!("{}~",path.to_string_lossy()));
    if !path_entry_exists(&first) { return first; }
    for n in 1u32..=10_000 {
        let candidate=PathBuf::from(format!("{}.~{}~",path.to_string_lossy(),n));
        if !path_entry_exists(&candidate) { return candidate; }
    }
    first
}
// Conservative retention: only our own *.bak files, only beyond the newest BACKUPS_KEEP, and only when older than 7 days.
fn prune_backups(target:&Path){
    let Some(dir)=backup_dir(target) else{return};
    let Ok(rd)=fs::read_dir(&dir) else{return};
    let mut v:Vec<(PathBuf,u64)>=Vec::new();
    for e in rd.flatten(){
        let name=e.file_name().to_string_lossy().to_string();
        if !name.ends_with(".bak"){continue;}
        let Some(ts)=name.split('-').next().and_then(|s|s.parse::<u64>().ok()) else{continue};
        if !e.file_type().map(|t|t.is_file()).unwrap_or(false){continue;}
        v.push((e.path(),ts));
    }
    if v.len()<=BACKUPS_KEEP{return;}
    v.sort();
    let now=secs_now();
    let excess=v.len()-BACKUPS_KEEP;
    for (p,ts) in v.into_iter().take(excess){if now.saturating_sub(ts)>=BACKUPS_MIN_AGE_SECS{let _=fs::remove_file(p);}}
}
// metadata/<id>.path remembers which file a recovery belongs to, so :recover can list recoveries of files that are not open.
fn write_meta(target:&Path,rec:&Path){
    let Some(root)=kvi_root() else{return};
    if !rec.starts_with(&root){return;}
    let (Some(dir),Some(stem))=(store_dir("metadata"),rec.file_stem()) else{return};
    let p=dir.join(format!("{}.path",stem.to_string_lossy()));
    if !path_entry_exists(&p){let _=atomic_write_private_new(&p,target.as_os_str().as_bytes());}
}
fn pending_recoveries()->Vec<(PathBuf,String)>{
    let mut v=Vec::new();
    let Some(root)=kvi_root() else{return v};
    let Ok(rd)=fs::read_dir(root.join("recovery")) else{return v};
    for e in rd.flatten(){
        let p=e.path();
        if p.extension().and_then(|x|x.to_str())!=Some("kvi"){continue;}
        if !e.file_type().map(|t|t.is_file()).unwrap_or(false){continue;}
        let stem=p.file_stem().map(|s|s.to_string_lossy().into_owned()).unwrap_or_default();
        let original=fs::read_to_string(root.join("metadata").join(format!("{stem}.path"))).unwrap_or_else(|_|format!("(unknown file: {stem})"));
        v.push((p,original));
    }
    v.sort();
    v
}
fn normalize_path(path:&Path)->PathBuf{if path.exists(){return fs::canonicalize(path).unwrap_or_else(|_|path.to_path_buf());}let parent=path.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(Path::new("."));if let (Ok(p),Some(n))=(fs::canonicalize(parent),path.file_name()){p.join(n)}else{path.to_path_buf()}}
fn path_entry_exists(path:&Path)->bool{fs::symlink_metadata(path).is_ok()}
fn timestamp_secs(path:&Path)->String{fs::metadata(path).and_then(|m|m.modified()).ok().and_then(|t|t.duration_since(UNIX_EPOCH).ok()).map(|d|d.as_secs().to_string()).unwrap_or_else(||"unknown".into())}

fn append_suffix(path:&Path,suffix:&str)->PathBuf { let mut value=path.as_os_str().to_os_string(); value.push(suffix); PathBuf::from(value) }
fn char_width(c:char)->usize {
    let u=c as u32;
    if (0x0300..=0x036f).contains(&u) || (0x1ab0..=0x1aff).contains(&u) || (0x1dc0..=0x1dff).contains(&u) || (0xfe00..=0xfe0f).contains(&u) { return 0; }
    if (0x1100..=0x115f).contains(&u) || (0x2329..=0x232a).contains(&u) || (0x2e80..=0xa4cf).contains(&u) || (0xac00..=0xd7a3).contains(&u) || (0xf900..=0xfaff).contains(&u) || (0xfe10..=0xfe19).contains(&u) || (0xfe30..=0xfe6f).contains(&u) || (0xff00..=0xff60).contains(&u) || (0xffe0..=0xffe6).contains(&u) || (0x1f300..=0x1faff).contains(&u) { 2 } else { 1 }
}
fn display_col(line:&[char],end:usize)->usize { let mut col=0; for &c in line.iter().take(end) { if c=='\t' { col+=4-(col%4); } else { col+=char_width(c); } } col }
fn screen_char_at(line:&[char],start:usize,screen_x:usize)->usize { let mut col=0; for (i,&c) in line.iter().enumerate().skip(start) { let w=if c=='\t' {4-((display_col(line,i))%4)} else {char_width(c)}; if col+w/2>=screen_x { return i; } col+=w; } line.len() }
fn truncate_middle(s:&str,width:usize)->String { if s.chars().count()<=width { return s.to_string(); } if width<=3 { return ".".repeat(width); } let left=(width-3+1)/2; let right=width-3-left; let a:String=s.chars().take(left).collect(); let b:String=s.chars().rev().take(right).collect::<String>().chars().rev().collect(); format!("{a}...{b}") }
fn command_arg<'a>(s:&'a str,cmd:&str)->Option<String>{let rest=s.strip_prefix(cmd)?;if rest.is_empty()||!rest.chars().next().map(|c|c.is_whitespace()).unwrap_or(false){return None;}let rest=rest.trim();let quoted=(rest.starts_with("\"")&&rest.ends_with("\""))||(rest.starts_with("'")&&rest.ends_with("'"));if rest.len()>=2&&quoted{Some(rest[1..rest.len()-1].to_string())}else if rest.is_empty(){None}else{Some(rest.to_string())}}

struct Recovery { original:Option<Fingerprint>, cursor_x:usize,cursor_y:usize,eol:Eol,final_nl:bool,lines:Vec<Vec<char>> }
fn encode_recovery(r:&Recovery)->Vec<u8> {
    let content=serialize(&r.lines,r.eol,r.final_nl); let mut v=RECOVERY_MAGIC.to_vec();
    let (len,modified,hash)=r.original.map(|f|(f.len,f.modified,f.hash)).unwrap_or((u64::MAX,0,0));
    let metadata=format!("{len}\n{modified}\n{hash}\n{}\n{}\n{}\n{}\n",r.cursor_y,r.cursor_x,if r.eol==Eol::Crlf{"crlf"}else{"lf"},if r.final_nl{1}else{0});
    let mut checked=metadata.as_bytes().to_vec();checked.extend_from_slice(content.as_bytes());let checksum=hash_bytes(&checked);
    v.extend_from_slice(metadata.as_bytes());v.extend_from_slice(format!("{checksum}\n").as_bytes());v.extend_from_slice(content.as_bytes());v
}
fn decode_recovery(bytes:&[u8])->io::Result<Recovery> {
    if !bytes.starts_with(RECOVERY_MAGIC){return Err(io::Error::new(io::ErrorKind::InvalidData,"unknown recovery format"));}
    let rest=&bytes[RECOVERY_MAGIC.len()..]; let mut it=rest.splitn(9,|b|*b==b'\n');
    let parse=|v:Option<&[u8]>|->io::Result<u64>{std::str::from_utf8(v.ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"truncated recovery metadata"))?).map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"invalid recovery metadata"))?.parse().map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"invalid recovery number"))};
    let len_bytes=it.next().ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"truncated recovery metadata"))?;let modified_bytes=it.next().ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"truncated recovery metadata"))?;let hash_bytes_field=it.next().ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"truncated recovery metadata"))?;let y_bytes=it.next().ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"truncated recovery metadata"))?;let x_bytes=it.next().ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"truncated recovery metadata"))?;
    let eol_bytes=it.next().ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"missing recovery line ending"))?;let final_bytes=it.next().ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"missing final-newline metadata"))?;let checksum=parse(it.next())?;let content=it.next().ok_or_else(||io::Error::new(io::ErrorKind::InvalidData,"missing recovery content"))?;
    let len=parse(Some(len_bytes))?;let modified=parse(Some(modified_bytes))? as u128;let hash=parse(Some(hash_bytes_field))?;let y=usize::try_from(parse(Some(y_bytes))?).map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"recovery cursor row exceeds this platform's limits"))?;let x=usize::try_from(parse(Some(x_bytes))?).map_err(|_|io::Error::new(io::ErrorKind::InvalidData,"recovery cursor column exceeds this platform's limits"))?;let final_value=parse(Some(final_bytes))?;if final_value>1{return Err(io::Error::new(io::ErrorKind::InvalidData,"invalid final-newline metadata"));}let final_nl=final_value==1;
    let eol=if eol_bytes==b"crlf"{Eol::Crlf}else if eol_bytes==b"lf"{Eol::Lf}else{return Err(io::Error::new(io::ErrorKind::InvalidData,"invalid recovery line ending"));};
    let mut checked=Vec::new();for field in [len_bytes,modified_bytes,hash_bytes_field,y_bytes,x_bytes,eol_bytes,final_bytes]{checked.extend_from_slice(field);checked.push(b'\n');}checked.extend_from_slice(content);
    if hash_bytes(&checked)!=checksum{return Err(io::Error::new(io::ErrorKind::InvalidData,"recovery checksum mismatch"));}
    let (lines,_,_)=split_content(content)?;
    Ok(Recovery{original:if len==u64::MAX{None}else{Some(Fingerprint{len,modified,hash})},cursor_x:x,cursor_y:y,eol,final_nl,lines})
}

struct Buffer {
    path:Option<PathBuf>, lines:Vec<Vec<char>>, x:usize,y:usize,row_off:usize,col_off:usize,
    dirty:bool,eol:Eol,final_nl:bool,readonly:bool,base:Option<Fingerprint>,
    undo:Vec<Snapshot>,redo:Vec<Snapshot>,yank:Vec<Vec<char>>,yank_linewise:bool,recovery:Option<PathBuf>,marks:std::collections::HashMap<char,(usize,usize)>,
    lock:Option<PathBuf>,recovery_blocked:bool,recovery_base:Option<Fingerprint>,changes:u64,last_change:SystemTime,last_insert_snapshot:bool,want:usize,last_vx:usize,has_want:bool,syn:synhl::SynCache,
}
impl Buffer {
    fn empty(path:Option<PathBuf>)->Self { Self{path,lines:vec![vec![]],x:0,y:0,row_off:0,col_off:0,dirty:false,eol:Eol::Lf,final_nl:false,readonly:false,base:None,undo:vec![],redo:vec![],yank:vec![],yank_linewise:true,recovery:None,marks:std::collections::HashMap::new(),lock:None,recovery_blocked:false,recovery_base:None,changes:0,last_change:SystemTime::now(),last_insert_snapshot:false,want:0,last_vx:0,has_want:false,syn:synhl::SynCache::new()} }
    fn open(path:PathBuf)->io::Result<Self> {
        let path=normalize_path(&path);let mut b=Self::empty(Some(path.clone()));
        if path.exists(){let (bytes,fp)=read_stable(&path)?;let (lines,eol,nl)=split_content(&bytes)?;b.lines=lines;b.eol=eol;b.final_nl=nl;b.base=Some(fp);b.readonly=fs::metadata(&path).map(|m|m.permissions().readonly()).unwrap_or(false);}
        {let central=recovery_path(&path);let legacy=legacy_recovery_path(&path);b.recovery=Some(if !path_entry_exists(&central)&&path_entry_exists(&legacy){legacy}else{central});}
        Ok(b)
    }
    fn snapshot(&self)->Snapshot{Snapshot{lines:self.lines.clone(),final_newline:self.final_nl,x:self.x,y:self.y}}
    fn push_undo(&mut self){self.undo.push(self.snapshot());if self.undo.len()>UNDO_LIMIT{self.undo.remove(0);}self.redo.clear();}
    fn changed(&mut self){self.dirty=true;self.changes=self.changes.saturating_add(1);self.last_change=SystemTime::now();}
    fn len(&self)->usize{self.lines.get(self.y).map(Vec::len).unwrap_or(0)}
    fn clamp(&mut self){if self.lines.is_empty(){self.lines.push(vec![]);}self.y=self.y.min(self.lines.len()-1);self.x=self.x.min(self.len());}
    fn undo(&mut self){if let Some(s)=self.undo.pop(){let current=self.snapshot();self.redo.push(current);self.lines=s.lines;self.final_nl=s.final_newline;self.x=s.x;self.y=s.y;self.clamp();self.dirty=true;self.changes=self.changes.saturating_add(1);self.last_change=SystemTime::now();} }
    fn redo(&mut self){if let Some(s)=self.redo.pop(){let current=self.snapshot();self.undo.push(current);self.lines=s.lines;self.final_nl=s.final_newline;self.x=s.x;self.y=s.y;self.clamp();self.dirty=true;self.changes=self.changes.saturating_add(1);self.last_change=SystemTime::now();} }
    // Used only after an explicit, confirmed :q!. Deletes the recovery file ONLY if it is byte-for-byte the one this session wrote.
    fn discard_own_recovery(&mut self){
        let Some(p)=self.recovery.clone() else{return};
        if self.recovery_blocked{return;}
        let Some(stamp)=self.recovery_base else{return};
        if fs::symlink_metadata(&p).map(|m|m.file_type().is_file()).unwrap_or(false)&&fingerprint(&p).ok()==Some(stamp){let _=fs::remove_file(&p);}
    }
    fn recovery_data(&self)->Option<Vec<u8>>{let p=self.path.as_ref()?;let _=p;Some(encode_recovery(&Recovery{original:self.base,cursor_x:self.x,cursor_y:self.y,eol:self.eol,final_nl:self.final_nl,lines:self.lines.clone()}))}
    fn autosave(&mut self)->io::Result<()> {
        if !self.dirty||self.recovery_blocked{return Ok(());} let Some(path)=&self.recovery else{return Ok(());};
        let exists=path_entry_exists(path);
        if exists&&!fs::symlink_metadata(path).map(|m|m.file_type().is_file()).unwrap_or(false){return Err(io::Error::new(io::ErrorKind::InvalidData,"recovery path is not a regular file; preserved"));}
        let expected= self.recovery_base;
        if exists&&expected.is_none(){return Err(io::Error::new(io::ErrorKind::AlreadyExists,"recovery file appeared outside this editor; preserved instead of overwritten"));}
        if !exists&&expected.is_some(){return Err(io::Error::new(io::ErrorKind::NotFound,"previous recovery file disappeared outside this editor; refusing to recreate over unknown state"));}
        let Some(lock)=&self.lock else{return Err(io::Error::new(io::ErrorKind::PermissionDenied,"recovery lock is unavailable"));};
        let owner=fs::read_to_string(lock).ok().and_then(|s|s.trim().strip_prefix("pid=").and_then(|v|v.parse::<u32>().ok()));if owner!=Some(process::id()){return Err(io::Error::new(io::ErrorKind::PermissionDenied,"recovery lock is missing or owned by another process"));}
        let Some(data)=self.recovery_data() else{return Ok(());}; atomic_write_private_locked(path,&data,lock,expected,!exists)?;self.recovery_base=fingerprint(path).ok();if let Some(t)=&self.path{write_meta(t,path);}self.changes=0;self.last_change=SystemTime::now();Ok(())
    }
}

struct Editor {
    buffers:Vec<Buffer>,current:usize,mode:Mode,status:String,command:String,search:String,
    number:bool,overwrite:bool,pending:Option<char>,visual_anchor:Option<(usize,usize)>,
    history:Vec<String>,history_index:usize,last_change:Vec<Key>,recording:Vec<Key>,replaying:bool,running:bool,
    force_quit:bool,show_search:bool,confirm:Option<String>,prev:Vec<String>,prev_size:(usize,usize),prev_cursor:(usize,usize),syntax:bool,
}
fn acquire_lock(path:&Path)->Option<PathBuf>{
    let lock=append_suffix(&recovery_path(path),".lock");
    for _ in 0..2 {
        match OpenOptions::new().write(true).create_new(true).mode(0o600).open(&lock){
            Ok(mut f)=>{if writeln!(f,"pid={}",process::id()).is_ok()&&f.sync_all().is_ok(){drop(f);if let Some(parent)=lock.parent(){if let Ok(d)=File::open(parent){let _=d.sync_all();}}return Some(lock);}let _=fs::remove_file(&lock);return None;},
            Err(e) if e.kind()==io::ErrorKind::AlreadyExists=>{
                let text=fs::read_to_string(&lock).ok();
                let pid=text.as_deref().and_then(|s|s.trim().strip_prefix("pid=")).and_then(|s|s.parse::<i32>().ok());
                if let Some(pid)=pid { let alive=unsafe{libc::kill(pid,0)}==0 || io::Error::last_os_error().raw_os_error()!=Some(libc::ESRCH); if !alive {if fs::remove_file(&lock).is_ok(){continue;}} }
                return None;
            },
            Err(_)=>return None,
        }
    }
    None
}

impl Editor {
    fn new(paths:Vec<PathBuf>,start_line:usize)->Self {
        let mut buffers=Vec::new();let mut load_error=None;if paths.is_empty(){buffers.push(Buffer::empty(None));}else{for p in paths{match Buffer::open(p.clone()){Ok(b)=>buffers.push(b),Err(err)=>{load_error=Some(format!("Cannot open {}: {err}; buffer left read-only",p.display()));let mut b=Buffer::empty(Some(normalize_path(&p)));b.readonly=true;buffers.push(b);}}}}
        let mut e=Self{buffers,current:0,mode:Mode::Normal,status:String::new(),command:String::new(),search:String::new(),number:false,overwrite:false,pending:None,visual_anchor:None,history:Vec::new(),history_index:0,last_change:Vec::new(),recording:Vec::new(),replaying:false,running:true,force_quit:false,show_search:true,confirm:None,prev:Vec::new(),prev_size:(0,0),prev_cursor:(0,0),syntax:false};
        let max_line=e.buf().lines.len().saturating_sub(1);e.buf_mut().y=start_line.saturating_sub(1).min(max_line);e.buf_mut().clamp();e.status=load_error.unwrap_or_else(||"KVI ready — :help for help".into());e
    }
    fn buf(&self)->&Buffer{&self.buffers[self.current]}
    fn buf_mut(&mut self)->&mut Buffer{&mut self.buffers[self.current]}
    fn msg(&mut self,s:impl Into<String>){self.status=s.into();}
    fn current_path(&self)->String{self.buf().path.as_ref().map(|p|p.display().to_string()).unwrap_or_else(||"[No Name]".into())}
    fn save_undo(&mut self){self.buf_mut().push_undo();}
    fn save_undo_edit(&mut self){let insert=self.mode==Mode::Insert;let b=self.buf_mut();if insert{if !b.last_insert_snapshot{b.push_undo();b.last_insert_snapshot=true;}}else{b.push_undo();}}
    fn move_to(&mut self,y:usize,x:usize){let mode=self.mode;let b=self.buf_mut();b.y=y.min(b.lines.len().saturating_sub(1));let max_x=if mode==Mode::Insert{b.len()}else{b.len().saturating_sub(1)};b.x=x.min(max_x);b.clamp();if b.dirty{b.last_change=SystemTime::now();}}
    fn insert_char(&mut self,c:char){self.save_undo_edit();let b=self.buf_mut();b.lines[b.y].insert(b.x,c);b.x+=1;b.changed();}
    fn newline(&mut self){self.save_undo_edit();let b=self.buf_mut();let at_end=b.x==b.lines[b.y].len()&&b.y+1==b.lines.len();let tail=b.lines[b.y].split_off(b.x);b.y+=1;b.x=0;b.lines.insert(b.y,tail);if at_end{b.final_nl=true;}b.changed();}
    fn backspace(&mut self){let (x,y)=(self.buf().x,self.buf().y);if x>0{self.save_undo_edit();let b=self.buf_mut();b.x-=1;b.lines[b.y].remove(b.x);b.changed();}else if y>0{self.save_undo_edit();let b=self.buf_mut();let cur=b.lines.remove(y);b.y-=1;b.x=b.lines[b.y].len();b.lines[b.y].extend(cur);b.changed();}}
    fn delete_char(&mut self){let (x,y)=(self.buf().x,self.buf().y);let mode=self.mode;if x<self.buf().len(){self.save_undo_edit();let b=self.buf_mut();b.lines[y].remove(x);if mode!=Mode::Insert{b.x=b.x.min(b.len().saturating_sub(1));}b.changed();}else if y+1<self.buf().lines.len(){self.save_undo_edit();let b=self.buf_mut();let next=b.lines.remove(y+1);b.lines[y].extend(next);if mode!=Mode::Insert{b.x=b.x.min(b.len().saturating_sub(1));}b.changed();}}
    fn delete_lines(&mut self,start:usize,end:usize){let n=self.buf().lines.len();if n==0{return;}let a=start.min(n-1);let z=end.min(n-1).max(a);self.save_undo();let b=self.buf_mut();b.yank=b.lines[a..=z].to_vec();b.yank_linewise=true;b.lines.drain(a..=z);if b.lines.is_empty(){b.lines.push(vec![]);}b.y=a.min(b.lines.len()-1);b.x=0;b.changed();}
    fn paste(&mut self,after:bool){if self.buf().yank.is_empty(){return;}self.save_undo();let b=self.buf_mut();let data=b.yank.clone();if b.yank_linewise{let at=if after{(b.y+1).min(b.lines.len())}else{b.y};for(i,l)in data.into_iter().enumerate(){b.lines.insert(at+i,l);}b.y=at;b.x=0;}else{let mut chars=Vec::new();for(i,line)in data.iter().enumerate(){if i>0{chars.push('\n');}chars.extend(line.iter().copied());}let mut y=b.y;let mut x=(b.x+(if after{1}else{0})).min(b.lines[y].len());for c in chars{if c=='\n'{let tail=b.lines[y].split_off(x);y+=1;b.lines.insert(y,tail);x=0;}else{b.lines[y].insert(x,c);x+=1;}}b.y=y;b.x=x;}b.changed();}
    fn undo(&mut self){self.buf_mut().undo();self.msg("Undo");}
    fn redo(&mut self){self.buf_mut().redo();self.msg("Redo");}
    fn move_left(&mut self){let b=self.buf_mut();if b.x>0{b.x-=1;if b.dirty{b.last_change=SystemTime::now();}}}
    fn move_right(&mut self){let b=self.buf_mut();if b.x+1<b.len(){b.x+=1;if b.dirty{b.last_change=SystemTime::now();}}}
    fn vertical(&mut self,delta:isize){
        let mode=self.mode;let b=self.buf_mut();
        if !b.has_want||b.x!=b.last_vx{b.want=b.x;} // desired column survives short lines
        b.has_want=true;
        let y=(b.y as isize+delta).clamp(0,b.lines.len().saturating_sub(1) as isize) as usize;
        b.y=y;
        let max_x=if mode==Mode::Insert{b.len()}else{b.len().saturating_sub(1)};
        b.x=b.want.min(max_x);b.last_vx=b.x;
        if b.dirty{b.last_change=SystemTime::now();}
    }
    fn word_forward(&mut self){let mut y=self.buf().y;let mut x=self.buf().x;let lines=&self.buf().lines;let total=lines.len();for _ in 0..(total+1){while y<total&&x>=lines[y].len(){y+=1;x=0;}if y>=total{y=total-1;x=lines[y].len();break;}while x<lines[y].len()&&(lines[y][x].is_alphanumeric()||lines[y][x]=='_'){x+=1;}while x<lines[y].len()&&!lines[y][x].is_alphanumeric()&&lines[y][x]!='_'{x+=1;}if x<lines[y].len(){break;}y+=1;x=0;}self.move_to(y,x);}
    fn word_backward(&mut self){let mut y=self.buf().y;let mut x=self.buf().x;if x>0{x-=1;}else if y>0{y-=1;x=self.buf().lines[y].len().saturating_sub(1);}loop{let l=&self.buf().lines[y];while x>0&&!l[x].is_alphanumeric()&&l[x]!='_'{x-=1;}while x>0&&(l[x-1].is_alphanumeric()||l[x-1]=='_'){x-=1;}if x>0||y==0{break;}y-=1;x=self.buf().lines[y].len().saturating_sub(1);}self.move_to(y,x);}
    fn enter_insert(&mut self){self.mode=Mode::Insert;self.buf_mut().last_insert_snapshot=false;self.msg("-- INSERT --");}
    fn enter_insert_grouped(&mut self){self.mode=Mode::Insert;self.buf_mut().last_insert_snapshot=true;self.msg("-- INSERT --");}
    fn change_line(&mut self){let y=self.buf().y;self.save_undo();let b=self.buf_mut();b.yank=vec![b.lines[y].clone()];b.yank_linewise=true;b.lines[y].clear();b.x=0;b.changed();self.enter_insert_grouped();}
    fn change_word(&mut self,inner:bool){let y=self.buf().y;let line=&self.buf().lines[y];if line.is_empty(){self.enter_insert();return;}let x=self.buf().x.min(line.len()-1);let mut a=x;let mut z=x+1;if inner{while a>0&&(line[a-1].is_alphanumeric()||line[a-1]=='_'){a-=1;}while z<line.len()&&(line[z].is_alphanumeric()||line[z]=='_'){z+=1;}}else{while z<line.len()&&(line[z].is_alphanumeric()||line[z]=='_'){z+=1;}}if z>a{self.save_undo();let b=self.buf_mut();b.yank=vec![b.lines[y][a..z].to_vec()];b.yank_linewise=false;b.lines[y].drain(a..z);b.x=a;b.changed();self.enter_insert_grouped();return;}self.enter_insert();}
    fn search(&mut self,reverse:bool){if self.search.is_empty(){self.msg("No previous search pattern");return;}let re=match Regex::new(&self.search){Ok(r)=>r,Err(e)=>{self.msg(format!("Invalid regex: {e}"));return;}};let lines=self.buf().lines.clone();let y0=self.buf().y;let x0=self.buf().x;let mut all=String::new();let mut cursor=0usize;for(y,line)in lines.iter().enumerate(){if y<y0{for c in line{all.push(*c);}all.push('\n');cursor=all.len();}else if y==y0{for c in line.iter().take(x0){all.push(*c);}cursor=all.len();for c in line.iter().skip(x0){all.push(*c);}if y+1<lines.len(){all.push('\n');}}else{for c in line{all.push(*c);}if y+1<lines.len(){all.push('\n');}}}let char_len=lines[y0].get(x0).map(|c|c.len_utf8()).unwrap_or(0);let start=(cursor+char_len).min(all.len());let found=if reverse{re.find_iter(&all[..cursor]).last().map(|m|(m.start(),m.end())).or_else(||re.find_iter(&all[cursor..]).last().map(|m|(cursor+m.start(),cursor+m.end())))}else{re.find_at(&all,start).map(|m|(m.start(),m.end())).or_else(||re.find(&all[..start]).map(|m|(m.start(),m.end())))};if let Some((pos,_))=found{let before=&all[..pos];let y=before.bytes().filter(|b|*b==b'\n').count();let x=before.rsplit('\n').next().unwrap_or("").chars().count();self.move_to(y,x);self.msg(format!("/{}/",self.search));}else{self.msg(format!("Pattern not found: {}",self.search));}}
    fn search_word(&mut self,reverse:bool){let line=&self.buf().lines[self.buf().y];if line.is_empty(){return;}let mut x=self.buf().x.min(line.len()-1);if !line[x].is_alphanumeric()&&line[x]!='_'{self.msg("Cursor is not on a word");return;}let mut a=x;let mut z=x+1;while a>0&&(line[a-1].is_alphanumeric()||line[a-1]=='_'){a-=1;}while z<line.len()&&(line[z].is_alphanumeric()||line[z]=='_'){z+=1;}let word:String=line[a..z].iter().collect();self.search=regex::escape(&word);self.show_search=true;self.search(reverse);}
    fn save_file(&mut self,name:Option<&str>,force:bool)->bool{
        let target=match name{Some(s)if !s.is_empty()=>PathBuf::from(s),_=>match self.buf().path.clone(){Some(p)=>p,None=>{self.msg("No filename: use :w FILE");return false;}}};
        let target=if target.exists()||fs::symlink_metadata(&target).map(|m|m.file_type().is_symlink()).unwrap_or(false){match fs::canonicalize(&target){Ok(p)=>p,Err(e)=>{self.msg(format!("Cannot resolve target path: {e}"));return false;}}}else{let parent=target.parent().filter(|p|!p.as_os_str().is_empty()).unwrap_or(Path::new("."));match (fs::canonicalize(parent),target.file_name()){(Ok(p),Some(n))=>p.join(n),_=>target.clone()}};
        let (readonly,buffer_path,base,content,old_recovery,old_lock,recovery_blocked,old_recovery_stamp)={let b=self.buf();(b.readonly,b.path.clone().map(|p|fs::canonicalize(&p).unwrap_or(p)),b.base,serialize(&b.lines,b.eol,b.final_nl),b.recovery.clone(),b.lock.clone(),b.recovery_blocked,b.recovery.as_ref().and_then(|p|fingerprint(p).ok()))};
        if readonly&&!force{self.msg("Read-only file; use :w! to force");return false;}
        let target_exists=target.exists();let now=if target_exists{match fingerprint(&target){Ok(fp)=>Some(fp),Err(e)=>{self.msg(format!("Cannot safely fingerprint target: {e}"));return false;}}}else{None};
        let same_target=buffer_path.as_ref().is_some_and(|p|p==&target);
        let external_conflict=same_target&&(base!=now||(base.is_none()&&target_exists));
        if external_conflict&&!force{self.msg("File changed externally (or disappeared); inspect it, then use :w! to overwrite");return false;}
        if same_target&&!self.buf().dirty&&base.is_some()&&base==now&&!force{self.msg("Already up to date; no write needed");return true;}
        if external_conflict&&force{let question=if target_exists{"The original changed outside KVI. A file~ backup will be kept. Overwrite the external version anyway? [y/N] "}else{"The original disappeared outside KVI. Recreate it from this buffer? [y/N] "};let answer=self.prompt(question);if !answer.eq_ignore_ascii_case("y"){self.msg("Overwrite cancelled; external state preserved");return false;}}
        if !same_target&&target.exists(){let answer=self.prompt(&format!("Target {} already exists. Overwrite it? A backup will be created if possible. [y/N] ",target.display()));if !answer.eq_ignore_ascii_case("y"){self.msg("Write cancelled; target preserved");return false;}}
        let new_recovery=recovery_path(&target);
        if old_recovery.as_ref()!=Some(&new_recovery)&&path_entry_exists(&new_recovery){self.msg(format!("Target has an existing recovery file {}; inspect it before overwriting",new_recovery.display()));return false;}
        if recovery_blocked&&old_recovery.as_ref().is_some_and(|p|path_entry_exists(p)) {let answer=self.prompt("A previous recovery file is being preserved. Saving this buffer will discard it. Continue? [y/N] ");if !answer.eq_ignore_ascii_case("y"){self.msg("Save cancelled; recovery file preserved");return false;}}
        let new_lock=if old_recovery.as_ref()==Some(&new_recovery){old_lock.clone().filter(|l|l.exists()).or_else(||acquire_lock(&target))}else{
            match acquire_lock(&target){Some(l)=>Some(l),None=>{self.msg("Target is locked by another KVI instance or recovery lock cannot be acquired");return false;}}
        };
        let lock_path=append_suffix(&new_recovery,".lock");
        if same_target&&new_lock.is_none()&&lock_path.exists(){self.msg("Another KVI instance may own this file; refusing to overwrite its live buffer");return false;}
        if same_target&&old_lock.is_none()&&new_lock.is_none()&&!force{self.msg("Cannot verify exclusive editing lock; use :w! only after checking other KVI instances");return false;}
        if target.exists(){let backup=backup_path(&target);if path_entry_exists(&backup){if let Some(l)=&new_lock{if old_lock.as_ref()!=Some(l){let _=fs::remove_file(l);}}self.msg(format!("All backup names appear occupied; refusing to overwrite any existing backup ({})",backup.display()));return false;}let (old,backup_fp)=match read_stable(&target){Ok(v)=>v,Err(e)=>{if let Some(l)=&new_lock{if old_lock.as_ref()!=Some(l){let _=fs::remove_file(l);}}self.msg(format!("Cannot read original consistently for backup: {e}"));return false;}};if Some(backup_fp)!=now{if let Some(l)=&new_lock{if old_lock.as_ref()!=Some(l){let _=fs::remove_file(l);}}self.msg("Target changed while backup was prepared; original and backup preserved");return false;}let old_permissions=match fs::metadata(&target){Ok(m)=>m.permissions(),Err(e)=>{if let Some(l)=&new_lock{if old_lock.as_ref()!=Some(l){let _=fs::remove_file(l);}}self.msg(format!("Cannot read original permissions for backup: {e}"));return false;}};if let Err(e)=atomic_write_with_permissions(&backup,&old,old_permissions){if let Some(l)=&new_lock{if old_lock.as_ref()!=Some(l){let _=fs::remove_file(l);}}self.msg(format!("Cannot create backup {} without replacing an existing file: {e}",backup.display()));return false;}}
        if same_target&&!force&&fingerprint(&target).ok()!=base{if let Some(l)=&new_lock{if old_lock.as_ref()!=Some(l){let _=fs::remove_file(l);}}self.msg("File changed during save preparation; original preserved, retry after inspection");return false;}
        let expected=if target_exists{now}else{None};let expect_missing=!target_exists;if let Err(e)=atomic_write_checked(&target,content.as_bytes(),expected,expect_missing){if let Some(l)=&new_lock{if old_lock.as_ref()!=Some(l){let _=fs::remove_file(l);}}self.msg(format!("Write failed; buffer retained: {e}"));return false;}
        let fp=fingerprint(&target).ok();prune_backups(&target);
        {let b=self.buf_mut();b.path=Some(target.clone());b.recovery=Some(new_recovery.clone());b.lock=new_lock.clone();b.base=fp;b.dirty=false;b.readonly=false;b.recovery_blocked=false;b.recovery_base=None;b.changes=0;b.last_insert_snapshot=false;}
        let mut recovery_warning=false;
        if let Some(r)=old_recovery{if path_entry_exists(&r){if old_recovery_stamp.is_some()&&fingerprint(&r).ok()==old_recovery_stamp{if fs::remove_file(&r).is_err(){recovery_warning=true;if r==new_recovery{self.buf_mut().recovery_blocked=true;self.buf_mut().recovery_base=old_recovery_stamp;}}}else{recovery_warning=true;if r==new_recovery{self.buf_mut().recovery_blocked=true;self.buf_mut().recovery_base=fingerprint(&r).ok();}}}}
        if let Some(l)=old_lock{if Some(l.clone())!=new_lock{let _=fs::remove_file(l);}}
        self.msg(if recovery_warning{format!("\"{}\" written; WARNING: changed recovery file preserved",target.display())}else if new_lock.is_none(){format!("\"{}\" written; WARNING: recovery lock unavailable",target.display())}else{format!("\"{}\" written; previous version kept in ~/.kvi/file_backups",target.display())});true
    }
    fn acquire_recovery_lock(&mut self){for b in &mut self.buffers{if b.recovery.is_some(){if let Some(path)=&b.path{b.lock=acquire_lock(path);if b.lock.is_none(){self.status=format!("Recovery autosave unavailable for {} (another editor or stale lock)",path.display());}}}}}
    fn autosave(&mut self){for b in &mut self.buffers{let idle=b.last_change.elapsed().unwrap_or_default()>=AUTOSAVE_IDLE;if b.dirty&&(b.changes>=AUTOSAVE_EVERY||idle){if b.lock.is_some(){if let Err(e)=b.autosave(){self.status=format!("Recovery save failed: {e}");}}else if self.status.is_empty(){self.status="Warning: this buffer has no recovery lock; autosave disabled".into();}}}}

    // Reads and validates the recovery file of the current buffer.
    // Returns None silently when there is none; sets recovery_blocked + a message when it must be preserved untouched.
    fn read_recovery(&mut self)->Option<(PathBuf,Recovery,Fingerprint,bool)>{
        let path=self.buf().recovery.clone()?;
        let meta=fs::symlink_metadata(&path).ok()?;
        if !meta.file_type().is_file(){
            self.buf_mut().recovery_blocked=true;
            self.msg("Recovery path is not a regular file (possibly a symlink); preserved for manual inspection");
            return None;
        }
        let lock_path=append_suffix(&path,".lock");
        if self.buf().lock.is_none()&&lock_path.exists(){
            self.buf_mut().recovery_blocked=true;
            self.msg("A recovery lock exists and may belong to a live KVI process; recovery was not opened to avoid racing it");
            return None;
        }
        let (bytes,stamp)=match read_stable(&path){
            Ok(v)=>v,
            Err(e)=>{self.buf_mut().recovery_blocked=true;self.msg(format!("Recovery file cannot be read consistently: {e}; preserved"));return None;}
        };
        let r=match decode_recovery(&bytes){
            Ok(r)=>r,
            Err(e)=>{self.buf_mut().recovery_blocked=true;self.msg(format!("Recovery file is invalid: {e}; preserved at {}",path.display()));return None;}
        };
        let current_path=self.buf().path.clone();
        let current=current_path.as_ref().and_then(|p|fingerprint(p).ok());
        let current_exists=current_path.as_ref().is_some_and(|p|path_entry_exists(p));
        // Compare CONTENT (length + hash), not timestamps: a plain `touch` must not make a valid recovery look foreign.
        let matches=match r.original{
            Some(fp)=>current.is_some_and(|c|c.len==fp.len&&c.hash==fp.hash),
            None=>!current_exists,
        };
        Some((path,r,stamp,matches))
    }
    fn apply_recovery(&mut self,r:Recovery,stamp:Fingerprint,base:Option<Fingerprint>){
        let b=self.buf_mut();
        b.push_undo(); // `u` brings back the text as it was before the recovery was applied
        b.lines=r.lines;b.x=r.cursor_x;b.y=r.cursor_y;b.base=base;b.eol=r.eol;b.final_nl=r.final_nl;
        b.dirty=true;b.recovery_blocked=false;b.recovery_base=Some(stamp);b.last_insert_snapshot=false;
        b.clamp();b.x=b.x.min(b.len().saturating_sub(1));
    }
    // Startup / :e path: never asks anything.
    fn auto_recover(&mut self){
        let Some((_path,r,stamp,matches))=self.read_recovery() else{return;};
        if !matches{
            self.buf_mut().recovery_blocked=true;
            self.msg("Unsaved recovery data exists, but the file changed since it was saved. Nothing was loaded or deleted; review it with :recover");
            return;
        }
        let base=self.buf().base;
        self.apply_recovery(r,stamp,base);
        self.msg("Recovered unsaved changes from a previous session (file on disk untouched). :w keeps them, u undoes the recovery, :q! discards");
    }
    fn startup_recovery(&mut self){
        for i in 0..self.buffers.len(){self.current=i;self.auto_recover();}
        self.current=0;
        let own:Vec<PathBuf>=self.buffers.iter().filter_map(|b|b.recovery.clone()).collect();
        let others=pending_recoveries().into_iter().filter(|(p,_)|!own.contains(p)).count();
        if others>0{
            let note=format!("{others} other file(s) have unsaved recovery data (:recover to list)");
            if self.status.is_empty()||self.status.starts_with("KVI ready"){self.msg(note);}
        }
    }
    fn recover_cmd(&mut self){
        let has=self.buf().recovery.as_ref().is_some_and(|p|path_entry_exists(p));
        if has{self.offer_recovery();return;}
        let list=pending_recoveries();
        if list.is_empty(){self.msg("No pending recovery data");return;}
        let names=list.iter().map(|(_,o)|o.clone()).collect::<Vec<_>>().join(" | ");
        self.msg(format!("Pending recovery ({}): {names} -- open a file with :e FILE to load its recovery",list.len()));
    }
    // Explicit :recover for the current buffer: shows the facts and asks before replacing anything.
    fn offer_recovery(&mut self){
        let Some((path,r,recovery_stamp,matches))=self.read_recovery() else{return;};
        let current_path=self.buf().path.clone();
        let current=current_path.as_ref().and_then(|p|fingerprint(p).ok());
        let recovery_time=timestamp_secs(&path);
        let original_time=r.original.map(|f|(f.modified/1_000_000_000).to_string()).unwrap_or_else(||"no original".into());
        let current_time=current_path.as_ref().map(|p|timestamp_secs(p)).unwrap_or_else(||"no original".into());
        let recovery_size=fs::metadata(&path).map(|m|m.len()).unwrap_or(0);
        let recorded_size=r.original.map(|f|f.len.to_string()).unwrap_or_else(||"none".into());
        let current_size=current.map(|f|f.len.to_string()).unwrap_or_else(||"missing/unreadable".into());
        let replacing=if self.buf().dirty{" This will REPLACE the current buffer, including its unsaved edits (u can undo it)."}else{""};
        self.confirm=Some(format!("Recovery {} (mtime {recovery_time}, {recovery_size} bytes); original snapshot (mtime {original_time}, {recorded_size} bytes); current original (mtime {current_time}, {current_size} bytes). {}. Recover into memory?{} [y/N]",path.display(),if matches{"matches recorded version"}else{"DIFFERS from recorded version or is missing"},replacing));
        self.render();
        let answer=read_key().unwrap_or(Key::Escape);
        self.confirm=None;
        if matches!(answer,Key::Char('y'|'Y')){
            if !fs::symlink_metadata(&path).map(|m|m.file_type().is_file()).unwrap_or(false)||fingerprint(&path).ok()!=Some(recovery_stamp){
                self.buf_mut().recovery_blocked=true;
                self.msg("Recovery file changed while confirmation was pending; nothing restored");
                return;
            }
            let base=if matches{current}else{r.original};
            self.apply_recovery(r,recovery_stamp,base);
            self.msg("Recovered into memory only. Original untouched; save explicitly when ready.");
        }else{
            self.buf_mut().recovery_blocked=true;
            self.msg("Recovery left untouched. It will not be overwritten by autosave; use :recover or :recover-as FILE.");
        }
    }
    // Bracketed paste: literal text, ONE undo step, never interpreted as commands.
    fn paste_text(&mut self,text:&str){
        if text.is_empty()||matches!(self.mode,Mode::Visual|Mode::VisualLine|Mode::Command){return;}
        self.save_undo();
        let insert_mode=self.mode==Mode::Insert;
        let b=self.buf_mut();
        b.last_insert_snapshot=false;
        let y0=b.y;
        let x0=b.x.min(b.lines[y0].len());
        let tail=b.lines[y0].split_off(x0);
        let mut new_lines:Vec<Vec<char>>=Vec::new();
        let mut first=true;
        for part in text.split('\n'){
            let chars=part.chars().filter(|c|*c=='\t'||!c.is_control());
            if first{b.lines[y0].extend(chars);first=false;}else{new_lines.push(chars.collect());}
        }
        let n=new_lines.len();
        let (y,x)=if let Some(last)=new_lines.last_mut(){
            let x=last.len();last.extend(tail);(y0+n,x)
        }else{
            let x=b.lines[y0].len();b.lines[y0].extend(tail);(y0,x)
        };
        drop(b.lines.splice(y0+1..y0+1,new_lines));
        b.y=y;
        b.x=if insert_mode{x}else{x.saturating_sub(1)};
        b.clamp();
        b.changed();
    }
    fn recover_as(&mut self,name:&str){let Some(rp)=self.buf().recovery.clone()else{self.msg("No recovery file for this buffer");return;};if !fs::symlink_metadata(&rp).map(|m|m.file_type().is_file()).unwrap_or(false){self.msg("Recovery path is not a regular file; export refused");return;}let (bytes,recovery_stamp)=match read_stable(&rp){Ok(v)=>v,Err(e)=>{self.msg(format!("Cannot read recovery consistently: {e}"));return;}};let r=match decode_recovery(&bytes){Ok(v)=>v,Err(e)=>{self.msg(format!("Invalid recovery: {e}"));return;}};let s=serialize(&r.lines,r.eol,r.final_nl);if !fs::symlink_metadata(&rp).map(|m|m.file_type().is_file()).unwrap_or(false)||fingerprint(&rp).ok()!=Some(recovery_stamp){self.msg("Recovery changed during export; no file written");return;}let p=normalize_path(Path::new(name));if path_entry_exists(&p){self.msg("Recovery destination exists or is a symlink; choose a new filename");return;}match atomic_write_private_new(&p,s.as_bytes()){Ok(())=>self.msg(format!("Recovery exported to {}; original and .kvi preserved",p.display())),Err(e)=>self.msg(format!("Export failed: {e}"))}}
    fn prompt(&mut self,prefix:&str)->String{let s=self.prompt_inner(prefix);self.prev.clear();s}
    fn prompt_inner(&mut self,prefix:&str)->String{self.command.clear();self.history_index=self.history.len();self.mode=Mode::Command;loop{self.render_prompt(prefix);match read_key(){Ok(Key::Escape)=>{self.mode=Mode::Normal;self.command.clear();return String::new()},Ok(Key::Enter)=>{let s=self.command.clone();if !s.is_empty(){let entry=format!("{prefix}{s}");if self.history.last()!=Some(&entry){self.history.push(entry);}if self.history.len()>100{self.history.remove(0);}}self.history_index=self.history.len();self.mode=Mode::Normal;self.command.clear();return s},Ok(Key::Backspace)=>{self.command.pop();},Ok(Key::Paste)=>{for c in take_paste().chars(){if c=='\n'{self.command.push(' ');}else if !c.is_control(){self.command.push(c);}}},Ok(Key::Up)=>{let mut i=self.history_index;while i>0{i-=1;if let Some(v)=self.history.get(i).and_then(|s|s.strip_prefix(prefix)){self.command=v.to_string();self.history_index=i;break;}}},Ok(Key::Down)=>{let mut i=self.history_index+1;while i<self.history.len(){if let Some(v)=self.history[i].strip_prefix(prefix){self.command=v.to_string();self.history_index=i;break;}i+=1;}if i>=self.history.len(){self.command.clear();self.history_index=self.history.len();}},Ok(Key::Char(c))if !c.is_control()=>self.command.push(c),_=>{}}}}
    fn command(&mut self,raw:&str){let s=raw.trim();if s.is_empty(){return;}if let Ok(n)=s.parse::<usize>(){self.move_to(n.saturating_sub(1),0);return;}if s=="$"{let y=self.buf().lines.len()-1;let x=self.buf().lines[y].len().saturating_sub(1);self.move_to(y,x);return;}
        let mut it=s.split_whitespace();let cmd=it.next().unwrap_or("");match cmd{
            "w"|"write"=>{let n=command_arg(s,cmd);self.save_file(n.as_deref(),false);},"w!"=>{let n=command_arg(s,cmd);self.save_file(n.as_deref(),true);},
            "wq"|"x"=>{let n=command_arg(s,cmd);if self.save_file(n.as_deref(),false){self.quit(false);}},"wq!"|"x!"=>{let n=command_arg(s,cmd);if self.save_file(n.as_deref(),true){self.quit(false);}},
            "q"|"quit"=>self.quit(false),"q!"|"quit!"=>self.quit(true),
            "e"|"edit"=>{if let Some(n)=command_arg(s,cmd){self.open_buffer(PathBuf::from(n));}else{self.msg("Usage: :e FILE (opens a separate buffer; current changes are retained)");}},
            "bn"|"bnext"=>{let i=(self.current+1)%self.buffers.len();self.switch_buffer(i)},"bp"|"bprev"=>{let i=(self.current+self.buffers.len()-1)%self.buffers.len();self.switch_buffer(i)},
            "buffer"=>if let Some(n)=it.next().and_then(|v|v.parse::<usize>().ok()){if n>0&&n<=self.buffers.len(){self.switch_buffer(n-1)}else{self.msg("Invalid buffer number")}},
            "ls"|"buffers"=>{let s=self.buffers.iter().enumerate().map(|(i,b)|format!("{}{} {}{}",if i==self.current{"%"}else{" "},i+1,if b.dirty{"+"}else{" "},b.path.as_ref().map(|p|p.display().to_string()).unwrap_or_else(||"[No Name]".into()))).collect::<Vec<_>>().join(" | ");self.msg(s);},
            "set"=>match it.next().unwrap_or(""){ "number"|"nu"=>{self.number=true;self.msg("Line numbers enabled")},"nonumber"|"nonu"=>{self.number=false;self.msg("Line numbers disabled")},_=>self.msg("Supported: :set number, :set nonumber")},
            "noh"|"nohlsearch"=>{self.show_search=false;self.msg("Search highlighting cleared");},
            "help"|"h"=>self.msg("hjkl/arrows w/b 0/^/$ gg/G | dd/dw/d0/d$/dgg/dG cw/cc/ciw/c$ v/V | / ? n N * # | :w :q :e :bn :bp :ls :recover :syntax | full help: kvi --help"),
            "recover"=>self.recover_cmd(),"recover-discard"=>{let rp=self.buf().recovery.clone();if let Some(rp)=rp{let lock=append_suffix(&rp,".lock");if self.buf().lock.is_none()&&lock.exists(){self.msg("Cannot discard recovery while another KVI instance may be active");}else if path_entry_exists(&rp){let stamp=match fingerprint(&rp){Ok(v)=>v,Err(e)=>{self.msg(format!("Cannot verify recovery before deletion: {e}; preserved"));return;}};let answer=self.prompt(&format!("Permanently delete recovery {}? [y/N] ",rp.display()));if answer.eq_ignore_ascii_case("y"){if !fs::symlink_metadata(&rp).map(|m|m.file_type().is_file()).unwrap_or(false)||fingerprint(&rp).ok()!=Some(stamp){self.msg("Recovery changed while confirmation was pending; preserved");}else{match fs::remove_file(&rp){Ok(())=>{self.buf_mut().recovery_blocked=false;self.buf_mut().recovery_base=None;self.msg("Recovery file discarded explicitly");},Err(e)=>self.msg(format!("Cannot discard recovery: {e}"))}}}else{self.msg("Recovery preserved");}}else{self.msg("No recovery file");}}},"recover-as"=>if let Some(dest)=command_arg(s,cmd){let answer=self.prompt(&format!("Export recovery to {dest}? Original will remain untouched [y/N] "));if answer.eq_ignore_ascii_case("y"){self.recover_as(&dest)}else{self.msg("Recovery export cancelled; .kvi preserved");}}else{self.msg("Usage: :recover-as FILE")},
            "syntax"|"syn"=>match it.next(){
                Some("on")=>{if cfg!(feature="syntax"){self.syntax=true;self.msg("Syntax highlighting on")}else{self.msg("This build has no syntax support (rebuild with --features syntax)")}},
                Some("off")=>{self.syntax=false;self.msg("Syntax highlighting off")},
                _=>self.msg(format!("Usage: :syntax on|off (currently {})",if self.syntax{"on"}else{"off"})),
            },
            "readonly"=>{self.buf_mut().readonly=true;self.msg("Buffer marked read-only")},
            "writable"=>{self.buf_mut().readonly=false;self.msg("Buffer marked writable in editor")},
            ""=>{},_ if s.starts_with("s/")||s.starts_with("%s/")=>self.substitute(s),_=>self.msg(format!("Not an editor command: {cmd}")),
        }
    }
    fn substitute(&mut self,s:&str){let (all,rest)=if let Some(v)=s.strip_prefix("%s/"){(true,v)}else if let Some(v)=s.strip_prefix("s/"){(false,v)}else{self.msg("Usage: :s/regex/replacement/g or :%s/regex/replacement/g");return;};let mut p=rest.splitn(3,'/');let pat=p.next().unwrap_or("");let rep=p.next().unwrap_or("");let flags=p.next().unwrap_or("");let re=match Regex::new(pat){Ok(r)=>r,Err(e)=>{self.msg(format!("Invalid regex: {e}"));return;}};let global=flags.contains('g');let start=if all{0}else{self.buf().y};let end=if all{self.buf().lines.len()}else{start+1};let mut updates=Vec::new();for y in start..end{let src:String=self.buf().lines[y].iter().collect();let replaced=if global{re.replace_all(&src,rep).into_owned()}else{re.replace(&src,rep).into_owned()};if replaced!=src{updates.push((y,replaced.chars().collect::<Vec<char>>()));}}if updates.is_empty(){self.msg("Pattern not found");return;}self.save_undo();let b=self.buf_mut();for(y,line)in updates{b.lines[y]=line;}b.changed();self.msg(if all{"Substitution complete (whole buffer)"}else{"Substitution complete (current line)"});}
    fn open_buffer(&mut self,path:PathBuf){let path=normalize_path(&path);match Buffer::open(path.clone()){Ok(b)=>{if self.buffers.iter().any(|x|x.path.as_ref()==Some(&path)){let i=self.buffers.iter().position(|x|x.path.as_ref()==Some(&path)).unwrap();self.switch_buffer(i);}else{self.buffers.push(b);let idx=self.buffers.len()-1;if let Some(p)=self.buffers[idx].path.clone(){self.buffers[idx].lock=acquire_lock(&p);if self.buffers[idx].lock.is_none(){self.msg("Warning: recovery lock unavailable for this buffer");}}self.switch_buffer(idx);self.auto_recover();}},Err(e)=>self.msg(format!("Cannot open {}: {e}",path.display()))}}
    fn switch_buffer(&mut self,i:usize){if i>=self.buffers.len(){return;}self.current=i;let dirty=if self.buf().dirty{" [modified; retained]"}else{""};let path=self.current_path();self.msg(format!("Buffer {}: {}{}",i+1,path,dirty));}
    fn quit(&mut self,force:bool){if !force&&self.buffers.iter().any(|b|b.dirty){self.msg("Unsaved buffers. Save them, or use :q! to discard explicitly");return;}if force&&self.buffers.iter().any(|b|b.dirty){self.msg("Discard unsaved buffer changes and exit? Their recovery data will be deleted. [y/N]");let answer=self.prompt("Confirm :q! (discards unsaved changes and their recovery data) [y/N]: ");if !answer.eq_ignore_ascii_case("y"){self.msg("Quit cancelled; buffers and recovery files preserved");return;}}self.force_quit=force;self.running=false;}
    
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

        let start = if y == ay {
            ax.min(line.len())
        } else {
            0
        };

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


    fn delete_range_exclusive(&mut self,sy:usize,sx:usize,ey:usize,ex:usize){if sy>=self.buf().lines.len()||ey>=self.buf().lines.len()||(sy, sx)>=(ey,ex){return;}self.save_undo();let b=self.buf_mut();let mut yank=Vec::new();for y in sy..=ey{let l=&b.lines[y];let a=if y==sy{sx.min(l.len())}else{0};let z=if y==ey{ex.min(l.len())}else{l.len()};yank.push(l[a..z.max(a)].to_vec());}b.yank=yank;b.yank_linewise=false;if sy==ey{let end=ex.min(b.lines[sy].len());b.lines[sy].drain(sx..end);}else{let start=sx.min(b.lines[sy].len());b.lines[sy].truncate(start);let tail=b.lines[ey][ex.min(b.lines[ey].len())..].to_vec();b.lines[sy].extend(tail);b.lines.drain(sy+1..=ey);}b.y=sy;b.x=sx.min(b.lines[sy].len().saturating_sub(1));b.changed();}
    fn delete_to_mouse(&mut self,x:usize,y:usize){let nw=if self.number{self.buf().lines.len().to_string().len()+2}else{0};let ty=self.buf().row_off+y;if ty<self.buf().lines.len(){let tx=screen_char_at(&self.buf().lines[ty],self.buf().col_off,x.saturating_sub(nw));let(y0,x0)=(self.buf().y,self.buf().x);self.delete_range(y0,x0,ty,tx);}}
    fn operator_delete(&mut self,motion:char){let y=self.buf().y;let x=self.buf().x;match motion{'w'=>{let lines=&self.buf().lines;let mut clone_y=y;let mut clone_x=x;while clone_y<lines.len()&&clone_x<lines[clone_y].len()&&(lines[clone_y][clone_x].is_alphanumeric()||lines[clone_y][clone_x]=='_'){clone_x+=1;}while clone_y<lines.len(){while clone_x<lines[clone_y].len()&&!lines[clone_y][clone_x].is_alphanumeric()&&lines[clone_y][clone_x]!='_'{clone_x+=1;}if clone_x<lines[clone_y].len(){break;}clone_y+=1;clone_x=0;}if clone_y>=lines.len(){clone_y=lines.len()-1;clone_x=lines[clone_y].len();}self.delete_range_exclusive(y,x,clone_y,clone_x);},'0'=>{if x>0{self.save_undo_edit();let b=self.buf_mut();b.yank=vec![b.lines[y][..x].to_vec()];b.yank_linewise=false;b.lines[y].drain(..x);b.x=0;b.changed();}},'$'=>{self.save_undo();let b=self.buf_mut();b.yank=vec![b.lines[y][x..].to_vec()];b.yank_linewise=false;b.lines[y].truncate(x);b.x=b.x.min(b.len().saturating_sub(1));b.changed();},'G'=>{let end=self.buf().lines.len()-1;self.delete_lines(y,end)},'g'=>self.delete_lines(0,y),_=>self.msg("Unsupported d motion")}}
    fn visual_yank_delete(&mut self,delete:bool){let Some((ay,ax))=self.visual_anchor else{return;};let (cy,cx)=(self.buf().y,self.buf().x);let (sy,sx)=if (ay,ax)<=(cy,cx){(ay,ax)}else{(cy,cx)};let (ey,ex)=if (ay,ax)<=(cy,cx){(cy,cx)}else{(ay,ax)};if self.mode==Mode::VisualLine{let selected=self.buf().lines[sy..=ey].to_vec();self.buf_mut().yank=selected;self.buf_mut().yank_linewise=true;if delete{self.delete_lines(sy,ey);}}else{let mut selected=Vec::new();for y in sy..=ey{let l=&self.buf().lines[y];let a=if y==sy{sx}else{0};let z=if y==ey{(ex+1).min(l.len())}else{l.len()};selected.push(l[a.min(l.len())..z.max(a.min(l.len()))].to_vec());}self.buf_mut().yank=selected;self.buf_mut().yank_linewise=false;if delete{self.save_undo();let b=self.buf_mut();if sy==ey{let end=(ex+1).min(b.lines[sy].len());b.lines[sy].drain(sx..end);}else{b.lines[sy].truncate(sx);let tail=b.lines[ey][(ex+1).min(b.lines[ey].len())..].to_vec();b.lines[sy].extend(tail);b.lines.drain(sy+1..=ey);}b.y=sy;b.x=sx.min(b.lines[sy].len().saturating_sub(1));b.changed();}}self.mode=Mode::Normal;self.visual_anchor=None;self.msg(if delete{"Selection deleted"}else{"Selection yanked"});}
    fn handle_normal(&mut self,k:Key){if let Some(p)=self.pending.take(){match(p,k){('d',Key::Char('d'))=>{let y=self.buf().y;self.delete_lines(y,y)},('c',Key::Char('c'))=>self.change_line(),('c',Key::Char('w'))=>self.change_word(false),('c',Key::Char('$'))=>{self.operator_delete('$');self.enter_insert_grouped();},('c',Key::Char('i'))=>self.pending=Some('I'),('I',Key::Char('w'))=>self.change_word(true),('d',Key::Char('g'))=>self.pending=Some('G'),('G',Key::Char('g'))=>{let y=self.buf().y;self.delete_lines(0,y)},('y',Key::Char('y'))=>{let y=self.buf().y;let line=self.buf().lines[y].clone();self.buf_mut().yank=vec![line];self.buf_mut().yank_linewise=true;self.msg("Line yanked");},('d',Key::Char(m))=>self.operator_delete(m),('d',Key::Mouse{button,x,y,release,wheel})=>if !release&&wheel==0&&button&3==0{self.delete_to_mouse(x,y)},('g',Key::Char('g'))=>self.move_to(0,0),('r',Key::Char(c))=>{let (x,y)=(self.buf().x,self.buf().y);if x<self.buf().len(){self.save_undo();self.buf_mut().lines[y][x]=c;self.buf_mut().changed();}},('m',Key::Char(c))=>{let pos=(self.buf().y,self.buf().x);self.buf_mut().marks.insert(c,pos);self.msg(format!("Mark {c} set"));},('\'',Key::Char(c))=>if let Some(&(y,x))=self.buf().marks.get(&c){self.move_to(y,x)}else{self.msg("Unknown mark")},_=>self.msg("Unknown operator/motion")};return;}
        match k{
            Key::Up|Key::Char('k')=>self.vertical(-1),Key::Down|Key::Char('j')=>self.vertical(1),Key::Left|Key::Char('h')=>self.move_left(),Key::Right|Key::Char('l')=>self.move_right(),
            Key::Home|Key::Char('0')=>self.buf_mut().x=0,Key::End|Key::Char('$')=>{let b=self.buf_mut();b.x=b.len().saturating_sub(1);},Key::Char('^')=>{let b=self.buf_mut();b.x=b.lines[b.y].iter().position(|c|!c.is_whitespace()).unwrap_or(0);},
            Key::PageUp=>{let(_,h)=terminal_size();let(y,x)=(self.buf().y.saturating_sub(h.saturating_sub(2)),self.buf().x);self.move_to(y,x)},Key::PageDown=>{let(_,h)=terminal_size();let(y,x)=((self.buf().y+h.saturating_sub(2)).min(self.buf().lines.len()-1),self.buf().x);self.move_to(y,x)},
            Key::Char('w')=>self.word_forward(),Key::Char('b')=>self.word_backward(),Key::Char('i')=>{self.mode=Mode::Insert;self.buf_mut().last_insert_snapshot=false;self.msg("-- INSERT --");},Key::Char('a')=>{if self.buf().x<self.buf().len(){self.buf_mut().x+=1;}self.mode=Mode::Insert;self.buf_mut().last_insert_snapshot=false;self.msg("-- INSERT --");},
            Key::Char('A')=>{let b=self.buf_mut();b.x=b.len();self.mode=Mode::Insert;self.buf_mut().last_insert_snapshot=false;},Key::Char('I')=>{let b=self.buf_mut();b.x=b.lines[b.y].iter().position(|c|!c.is_whitespace()).unwrap_or(0);self.mode=Mode::Insert;},
            Key::Char('o')=>{self.save_undo();let b=self.buf_mut();let was_last=b.y+1==b.lines.len();b.y+=1;b.x=0;b.lines.insert(b.y,vec![]);if was_last{b.final_nl=true;}b.changed();self.mode=Mode::Insert;self.buf_mut().last_insert_snapshot=true;},Key::Char('O')=>{self.save_undo();let b=self.buf_mut();b.lines.insert(b.y,vec![]);b.x=0;b.changed();self.mode=Mode::Insert;self.buf_mut().last_insert_snapshot=true;},
            Key::Char('x')=>self.delete_char(),Key::Char('s')=>{self.delete_char();self.enter_insert_grouped();},Key::Delete=>self.delete_char(),Key::Char('D')=>self.operator_delete('$'),Key::Char('C')=>{self.operator_delete('$');self.enter_insert_grouped();},Key::Char('S')=>self.change_line(),Key::Char('d')=>self.pending=Some('d'),Key::Char('c')=>self.pending=Some('c'),Key::Char('y')=>self.pending=Some('y'),Key::Char('g')=>self.pending=Some('g'),Key::Char('r')=>self.pending=Some('r'),Key::Char('m')=>self.pending=Some('m'),Key::Char('\'')=>self.pending=Some('\''),
            Key::Char('p')=>self.paste(true),Key::Char('P')=>self.paste(false),Key::Char('u')=>self.undo(),Key::Ctrl('R')=>self.redo(),Key::Char('G')=>{let y=self.buf().lines.len()-1;self.move_to(y,0);},
            Key::Char('v')=>{self.mode=Mode::Visual;self.visual_anchor=Some((self.buf().y,self.buf().x));self.msg("-- VISUAL --");},Key::Char('V')=>{self.mode=Mode::VisualLine;self.visual_anchor=Some((self.buf().y,0));self.msg("-- VISUAL LINE --");},
            Key::Char('/')=>{let p=self.prompt("/");if !p.is_empty(){self.search=p;self.show_search=true;self.search(false);}},Key::Char('?')=>{let p=self.prompt("?");if !p.is_empty(){self.search=p;self.show_search=true;self.search(true);}},Key::Char('n')=>self.search(false),Key::Char('N')=>self.search(true),Key::Char('*')=>self.search_word(false),Key::Char('#')=>self.search_word(true),
            Key::Char(':')=>{let c=self.prompt(":");self.command(&c);},Key::Char('.')=>self.repeat_last_change(),Key::Char('J')=>{let y=self.buf().y;if y+1<self.buf().lines.len(){self.save_undo();let b=self.buf_mut();let n=b.lines.remove(y+1);if !b.lines[y].is_empty()&&!n.is_empty(){b.lines[y].push(' ');}b.lines[y].extend(n);b.changed();}},
            Key::Char('~')=>{let(x,y)=(self.buf().x,self.buf().y);if x<self.buf().len(){self.save_undo();let c=&mut self.buf_mut().lines[y][x];*c=if c.is_lowercase(){c.to_uppercase().next().unwrap_or(*c)}else{c.to_lowercase().next().unwrap_or(*c)};self.buf_mut().changed();}},
            Key::Char('H')=>{let y=self.buf().row_off;self.move_to(y,0)},Key::Char('M')=>{let(_,h)=terminal_size();let y=(self.buf().row_off+h/2).min(self.buf().lines.len()-1);self.move_to(y,0)},Key::Char('L')=>{let(_,h)=terminal_size();let y=(self.buf().row_off+h.saturating_sub(3)).min(self.buf().lines.len()-1);self.move_to(y,0)},
            Key::Mouse{button,x,y,release,wheel}=>self.mouse(button,x,y,release,wheel),Key::Escape=>{self.pending=None;},_=>{}
        }
    }
    fn mouse(&mut self,button:u16,x:usize,y:usize,release:bool,wheel:i8){let(_,h)=terminal_size();let content=h.saturating_sub(2);if wheel!=0{let target=(self.buf().y as isize+wheel as isize).clamp(0,self.buf().lines.len().saturating_sub(1) as isize)as usize;let x=self.buf().x;self.move_to(target,x);return;}if !release&&button&3==0&&y<content{let nw=if self.number{self.buf().lines.len().to_string().len()+2}else{0};let yy=self.buf().row_off+y;if yy<self.buf().lines.len(){let line=&self.buf().lines[yy];let xx=screen_char_at(line,self.buf().col_off,x.saturating_sub(nw));self.move_to(yy,xx);}}}
    fn handle_insert(&mut self,k:Key){match k{Key::Escape=>{self.mode=Mode::Normal;let b=self.buf_mut();b.last_insert_snapshot=false;b.x=b.x.min(b.len().saturating_sub(1));b.clamp();self.msg("");},Key::Enter=>self.newline(),Key::Backspace=>self.backspace(),Key::Delete=>self.delete_char(),Key::Left=>self.move_left(),Key::Right=>{let b=self.buf_mut();if b.x<b.len(){b.x+=1;}},Key::Up=>self.vertical(-1),Key::Down=>self.vertical(1),Key::Home=>self.buf_mut().x=0,Key::End=>{let b=self.buf_mut();b.x=b.len();},Key::PageUp|Key::PageDown=>self.handle_normal(k),Key::Char('\t')=>{for _ in 0..4{self.insert_char(' ');}},Key::Ctrl('S')=>{self.save_file(None,false);},Key::Mouse{button,x,y,release,wheel}=>self.mouse(button,x,y,release,wheel),Key::Insert=>{self.overwrite=!self.overwrite;self.msg(if self.overwrite{"-- REPLACE --"}else{"-- INSERT --"});},Key::Char(c)if !c.is_control()=>{if self.overwrite&&self.buf().x<self.buf().len(){self.save_undo_edit();let b=self.buf_mut();b.lines[b.y][b.x]=c;b.x+=1;b.changed();}else{self.insert_char(c);}},_=>{}}}
    fn handle_key(&mut self,k:Key){match self.mode{Mode::Normal=>self.handle_normal(k),Mode::Insert=>self.handle_insert(k),Mode::Visual|Mode::VisualLine=>match k{Key::Escape=>{self.mode=Mode::Normal;self.visual_anchor=None;},Key::Up|Key::Char('k')=>self.vertical(-1),Key::Down|Key::Char('j')=>self.vertical(1),Key::Left|Key::Char('h')=>self.move_left(),Key::Right|Key::Char('l')=>self.move_right(),Key::Char('y')=>self.visual_yank_delete(false),Key::Char('d')|Key::Char('x')=>self.visual_yank_delete(true),Key::Char('p')=>{self.mode=Mode::Normal;self.paste(true);},Key::Char('P')=>{self.mode=Mode::Normal;self.paste(false);},Key::Mouse{button,x,y,release,wheel}=>self.mouse(button,x,y,release,wheel),_=>{}},Mode::Command=>{}}}
    fn input(&mut self,k:Key){
        if self.replaying{self.handle_key(k);return;}
        if self.mode==Mode::Insert {
            if !self.recording.is_empty()&&matches!(k,Key::Char(c) if !c.is_control())||(!self.recording.is_empty()&&matches!(k,Key::Enter|Key::Backspace|Key::Delete|Key::Escape|Key::Char('\t'))){self.recording.push(k);}
        }else if self.mode==Mode::Normal {
            let starts=matches!(k,Key::Char('i'|'a'|'A'|'I'|'o'|'O'|'x'|'s'|'D'|'C'|'S'|'d'|'c'|'p'|'P'|'J'|'~'|'r'));
            if self.recording.is_empty(){if starts{self.recording.push(k);}}else{self.recording.push(k);}
        }
        self.handle_key(k);
        if self.mode==Mode::Normal&&self.pending.is_none()&&!self.recording.is_empty(){self.last_change=std::mem::take(&mut self.recording);}
    }
    fn repeat_last_change(&mut self){if self.last_change.is_empty(){self.msg("No previous change to repeat");return;}let seq=self.last_change.clone();self.replaying=true;for k in seq{self.handle_key(k);}self.replaying=false;}
    fn render_prompt(&self,prefix:&str){let(w,h)=terminal_size();let mut s=String::new();let _=write!(s,"\x1b[{};1H\x1b[2K{}{}\x1b[{};{}H",h,prefix,self.command,h,(prefix.chars().count()+self.command.chars().count()+1).min(w).max(1));out(&s);}

    fn render(&mut self){
        let (w,h)=terminal_size();
        let content=h.saturating_sub(2).max(1);
        let number=self.number;
        {
            let b=self.buf_mut();
            let nw=if number{b.lines.len().to_string().len()+2}else{0};
            let tw=w.saturating_sub(nw).max(1);
            if b.y<b.row_off{b.row_off=b.y;}
            if b.y>=b.row_off+content{b.row_off=b.y-content+1;}
            if b.x<b.col_off{b.col_off=b.x;}
            let line=&b.lines[b.y];
            while b.col_off<b.x&&display_col(line,b.x).saturating_sub(display_col(line,b.col_off))>=tw{b.col_off+=1;}
        }
        if self.syntax{
            let b=self.buf_mut();
            let end=(b.row_off+content).min(b.lines.len().saturating_sub(1));
            let path=b.path.clone();
            b.syn.update(path.as_deref(),&b.lines,end);
        }
        let nw=if number{self.buffers[self.current].lines.len().to_string().len()+2}else{0};
        let search_re=if self.show_search&&!self.search.is_empty(){Regex::new(&self.search).ok()}else{None};
        let mode=self.mode;
        let b=&self.buffers[self.current];
        let bounds=self.visual_anchor.filter(|_|mode==Mode::Visual||mode==Mode::VisualLine).map(|(ay,ax)|{
            let cur=(b.y,b.x);
            if (ay,ax)<=cur{((ay,ax),cur)}else{(cur,(ay,ax))}
        });
        let avail=w.saturating_sub(nw);
        // Build the whole screen as one string per row; only changed rows are sent.
        let mut rows:Vec<String>=Vec::with_capacity(h);
        for row in 0..content{
            let iy=b.row_off+row;
            let mut r=String::with_capacity(w+32);
            r.push_str(BASE);
            r.push_str("\x1b[K");
            if iy<b.lines.len(){
                if number{let _=write!(r,"\x1b[38;5;243m{:>width$} {}",iy+1,fg(Hl::Text),width=nw.saturating_sub(1));}
                let line=&b.lines[iy];
                let mut marks:Vec<bool>=Vec::new();
                if let Some(re)=&search_re{
                    marks=vec![false;line.len()];
                    let text:String=line.iter().collect();
                    for m in re.find_iter(&text){
                        let a=text[..m.start()].chars().count();
                        let z=text[..m.end()].chars().count();
                        for q in a..z.min(marks.len()){marks[q]=true;}
                    }
                }
                let classes:Option<&[Hl]>=if self.syntax{b.syn.line(iy)}else{None};
                let mut cur=Hl::Text;
                let mut screen_col=0usize;
                let mut absolute_col=display_col(line,b.col_off);
                for (idx,c) in line.iter().enumerate().skip(b.col_off){
                    let cw=if *c=='\t'{4-(absolute_col%4)}else{char_width(*c)};
                    if screen_col+cw>avail{break;}
                    let selected=if let Some((a,z))=bounds{
                        if mode==Mode::VisualLine{iy>=a.0&&iy<=z.0}
                        else if iy<a.0||iy>z.0{false}
                        else if a.0==z.0{idx>=a.1&&idx<=z.1}
                        else if iy==a.0{idx>=a.1}
                        else if iy==z.0{idx<=z.1}
                        else{true}
                    }else{false};
                    let hit=marks.get(idx).copied().unwrap_or(false);
                    if selected{r.push_str("\x1b[7m");}
                    else if hit{r.push_str("\x1b[43;30m");}
                    else{
                        let k=classes.and_then(|cl|cl.get(idx)).copied().unwrap_or(Hl::Text);
                        if k!=cur{r.push_str(fg(k));cur=k;}
                    }
                    if *c=='\t'{for _ in 0..cw{r.push(' ');}}
                    else if c.is_control(){for _ in 0..cw.max(1){r.push(' ');}}
                    else{r.push(*c);}
                    if selected||hit{r.push_str(BASE);cur=Hl::Text;}
                    screen_col+=cw;
                    absolute_col+=cw;
                }
            }else{
                r.push_str("\x1b[38;5;243m~");
            }
            rows.push(r);
        }
        let mode_name=match mode{Mode::Normal=>"NORMAL",Mode::Insert=>if self.overwrite{"REPLACE"}else{"INSERT"},Mode::Command=>"COMMAND",Mode::Visual=>"VISUAL",Mode::VisualLine=>"V-LINE"};
        let status=format!(" {}{} | {} | {}:{} | buf {}/{} | kvi {} ",self.current_path(),if b.dirty{" [+]"}else{""},mode_name,b.y+1,b.x+1,self.current+1,self.buffers.len(),VERSION);
        let mut sline:String=status.chars().take(w).collect();
        let pad=w.saturating_sub(sline.chars().count());
        for _ in 0..pad{sline.push(' ');}
        let mut r=String::from(BASE);
        r.push_str("\x1b[48;5;238m\x1b[38;5;251m");
        r.push_str(&sline);
        r.push_str(BASE);
        rows.push(r);
        let message=self.confirm.as_deref().unwrap_or(&self.status);
        let mut r=String::from(BASE);
        r.push_str("\x1b[K");
        r.push_str(&truncate_middle(message,w));
        rows.push(r);
        let row=b.y.saturating_sub(b.row_off)+1;
        let col=nw+display_col(&b.lines[b.y],b.x).saturating_sub(display_col(&b.lines[b.y],b.col_off))+1;
        let cursor=(row.min(content),col.min(w).max(1));
        // Differential update: nothing is sent for rows that did not change.
        let size=(w,h);
        let resized=self.prev_size!=size;
        let stale=resized||self.prev.len()!=rows.len();
        let mut body=String::new();
        let mut changed=resized;
        for (i,r) in rows.iter().enumerate(){
            if stale||self.prev[i]!=*r{
                let _=write!(body,"\x1b[{};1H{}",i+1,r);
                changed=true;
            }
        }
        let mut o=String::new();
        if changed{o.push_str("\x1b[?25l");}
        if resized{o.push_str(BASE);o.push_str("\x1b[2J");}
        o.push_str(&body);
        if changed||cursor!=self.prev_cursor{let _=write!(o,"\x1b[{};{}H",cursor.0,cursor.1);}
        if changed{o.push_str("\x1b[?25h");}
        if !o.is_empty(){out(&o);}
        self.prev=rows;
        self.prev_size=size;
        self.prev_cursor=cursor;
    }
}


fn print_help(){println!("kvi {VERSION}\n\nUsage: kvi [--syntax] [+LINE] [FILE ...]\n\nNormal: h j k l/arrows, w b, 0 ^ $, gg G, i a A I o O, x dd dw d0 d$ dgg dG, cw cc ciw c$, yy p P, v V y d, u Ctrl-R ., / ? n N * #, m' marks, H M L, : commands.\nInsert: Esc, arrows, Home End PageUp PageDown, Backspace Delete Insert(overwrite), Ctrl-S. Bracketed paste is inserted literally as one undo step.\nCommands: :w [FILE], :w! [FILE], :q, :q!, :wq, :e FILE, :bn, :bp, :buffer N, :ls, :set number|nonumber, :s/regex/replacement/g, :%s/regex/replacement/g, :noh, :syntax on|off, :recover, :recover-as FILE, :recover-discard, :help.\n\nFiles: recovery data, backups and metadata live in ~/.kvi/file_backups/ (override the root with KVI_HOME). Nothing is left next to your files except short-lived atomic-write temporaries (.NAME.kvi-tmp-*).\nRecovery: when KVI opens a file and finds unsaved recovery data that matches the file on disk, it loads it into the buffer (marked modified, original untouched; u returns to the on-disk text). If the file changed since, nothing is loaded and the data is kept: use :recover. :q! deletes the recovery data of the buffers you explicitly discard.\nBackups: the previous version of a file is kept in ~/.kvi/file_backups/backups/ before each overwrite (newest 20 kept, older ones only pruned after 7 days).\nSafety: atomic writes, external-change checks, UTF-8 validation, binary-file refusal, consistent LF or CRLF and final-newline preservation; mixed line endings are refused.\nSyntax highlighting (--syntax, :syntax on) needs a build with --features syntax.");}
fn parse_args()->(Vec<PathBuf>,usize,bool){let mut files=Vec::new();let mut line=1;let mut syntax=false;for a in env::args().skip(1){if a=="--help"||a=="-h"{print_help();process::exit(0);}if a=="--version"||a=="-V"{println!("kvi {VERSION}");process::exit(0);}if a=="--syntax"{syntax=true;continue;}if let Some(n)=a.strip_prefix('+'){if let Ok(v)=n.parse::<usize>(){line=v.max(1);continue;}}if a.starts_with('-'){eprintln!("kvi: unknown option: {a}");process::exit(2);}files.push(PathBuf::from(a));}(files,line,syntax)}
fn run()->io::Result<()> {
    unsafe { libc::setlocale(libc::LC_CTYPE,b"\0".as_ptr() as *const libc::c_char); }
    let (files,line,syntax)=parse_args();
    let mut ed=Editor::new(files,line);
    ed.syntax=syntax&&cfg!(feature="syntax");
    let mut terminal=Terminal::new()?;
    out("\x1b[?1049h\x1b[?25l\x1b[?1000h\x1b[?1006h\x1b[?2004h");
    ed.acquire_recovery_lock();
    ed.startup_recovery();
    if syntax&&!cfg!(feature="syntax"){ed.msg("This build has no syntax support (rebuild with --features syntax)");}
    ed.current=0;

    let mut last_size=terminal_size();
    while ed.running {
        ed.render();
        let key:Option<Key>=loop {
            let old_status=ed.status.clone();
            ed.autosave();
            if ed.status!=old_status { ed.render(); }
            match wait_for_input(500) {
                Ok(true)=>match read_key(){
                    Ok(k)=>break Some(k),
                    Err(e)=>{ed.msg(format!("Input error: {e}"));break None;}
                },
                Ok(false)=>{
                    let size=terminal_size();
                    if size!=last_size {last_size=size;ed.render();}
                },
                Err(e) if e.kind()==io::ErrorKind::Interrupted=>{},
                Err(e)=>{ed.msg(format!("Input poll error: {e}"));break None;}
            }
        };
        let Some(k)=key else { break; };
        match k {
            Key::Ctrl('S')=>{ed.save_file(None,false);},
            Key::Paste=>{let t=take_paste();ed.paste_text(&t);},
            Key::Ctrl('Q')|Key::Ctrl('C')=>ed.quit(false),
            _=>ed.input(k)
        }
    }
    let discard=ed.force_quit;
    for b in &mut ed.buffers {if b.dirty {if discard {b.discard_own_recovery();} else {let _=b.autosave();}}}
    for b in &mut ed.buffers {if let Some(l)=b.lock.take(){let _=fs::remove_file(l);}}
    terminal.restore();
    println!();
    Ok(())
}
pub fn main(){if let Err(e)=run(){eprintln!("kvi: {e}");process::exit(1);}}

#[cfg(test)]
mod tests {
    use super::*;
    fn feed(bytes: &[u8]) { INBUF.with(|q| q.borrow_mut().extend(bytes.iter().copied())); }
    #[test] fn arrows_csi_and_ss3() {
        feed(b"\x1b[A\x1bOB\x1b[C\x1bOD");
        assert_eq!(read_key().unwrap(), Key::Up); assert_eq!(read_key().unwrap(), Key::Down);
        assert_eq!(read_key().unwrap(), Key::Right); assert_eq!(read_key().unwrap(), Key::Left);
    }
    #[test] fn tab_is_a_char() { feed(b"\t"); assert_eq!(read_key().unwrap(), Key::Char('\t')); }
    #[test] fn esc_does_not_swallow_next_key() {
        feed(b"\x1bj");
        assert_eq!(read_key().unwrap(), Key::Escape); assert_eq!(read_key().unwrap(), Key::Char('j'));
    }
    #[test] fn sgr_mouse_click_release_and_wheel() {
        feed(b"\x1b[<0;10;5M\x1b[<0;10;5m\x1b[<64;1;1M\x1b[<65;1;1M");
        assert_eq!(read_key().unwrap(), Key::Mouse { button: 0, x: 9, y: 4, release: false, wheel: 0 });
        assert_eq!(read_key().unwrap(), Key::Mouse { button: 0, x: 9, y: 4, release: true, wheel: 0 });
        assert_eq!(read_key().unwrap(), Key::Mouse { button: 64, x: 0, y: 0, release: false, wheel: -1 });
        assert_eq!(read_key().unwrap(), Key::Mouse { button: 65, x: 0, y: 0, release: false, wheel: 1 });
    }
    #[test] fn x10_mouse_click() {
        feed(&[0x1b, b'[', b'M', 32, 32 + 10, 32 + 5]);
        assert_eq!(read_key().unwrap(), Key::Mouse { button: 0, x: 9, y: 4, release: false, wheel: 0 });
    }
    #[test] fn bracketed_paste_is_literal() {
        feed(b"\x1b[200~dd\r\n\tx:q!\x1b[201~j");
        assert_eq!(read_key().unwrap(), Key::Paste);
        assert_eq!(take_paste(), "dd\n\tx:q!");
        assert_eq!(read_key().unwrap(), Key::Char('j'));
    }
}
