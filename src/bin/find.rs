// find - search for files in a directory hierarchy (GNU findutils compatible subset).

use regex::bytes::{Regex, RegexBuilder};
use std::collections::HashMap;
use std::env;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufWriter, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileTypeExt, MetadataExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn print_help() {
    print!(
        "Usage: find [-H] [-L] [-P] [path...] [expression]

Default path is the current directory; default expression is -print.
Expression may consist of: operators, options, tests, and actions.

Operators (decreasing precedence; -and is implicit where no others are given):
      ( EXPR )   ! EXPR   -not EXPR   EXPR1 -a EXPR2   EXPR1 -and EXPR2
      EXPR1 -o EXPR2   EXPR1 -or EXPR2   EXPR1 , EXPR2

Positional options (always true):
      -daystart -follow -nowarn -regextype -warn

Normal options (always true, specified before other expressions):
      -depth -files0-from FILE -maxdepth LEVELS -mindepth LEVELS
      -mount -noleaf -xdev -ignore_readdir_race -noignore_readdir_race

Tests (N can be +N or -N or N):
      -amin N -anewer FILE -atime N -cmin N -cnewer FILE -ctime N
      -empty -false -fstype TYPE -gid N -group NAME -ilname PATTERN
      -iname PATTERN -inum N -iwholename PATTERN -iregex PATTERN
      -links N -lname PATTERN -mmin N -mtime N -name PATTERN -newer FILE
      -newerXY REFERENCE -nouser -nogroup -path PATTERN -perm [-/]MODE
      -regex PATTERN -readable -writable -executable -wholename PATTERN
      -samefile FILE -size N[bcwkMG] -true -type [bcdpflsD] -uid N
      -used N -user NAME -xtype [bcdpfls] -ipath PATTERN

Actions:
      -delete -print0 -printf FORMAT -fprintf FILE FORMAT -print
      -fprint0 FILE -fprint FILE -ls -fls FILE -prune -quit
      -exec COMMAND ; -exec COMMAND {{}} + -ok COMMAND ;
      -execdir COMMAND ; -execdir COMMAND {{}} + -okdir COMMAND ;

Other common options:
      --help    display this help and exit
      --version output version information and exit
"
    );
}

// ============================================================
// Small helpers
// ============================================================

fn io_msg(e: &io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

fn die(msg: &str) -> ! {
    eprintln!("find: {}", msg);
    std::process::exit(1);
}

/// fnmatch(3) without FNM_PATHNAME / FNM_PERIOD: '*' and '?' also match '/' and leading dots.
fn fnmatch(p: &[u8], s: &[u8], icase: bool) -> bool {
    let low = |c: u8| if icase { c.to_ascii_lowercase() } else { c };
    let (mut pi, mut si) = (0usize, 0usize);
    let (mut sp, mut ss) = (usize::MAX, 0usize);
    while si < s.len() {
        if pi < p.len() {
            match p[pi] {
                b'*' => {
                    sp = pi;
                    ss = si;
                    pi += 1;
                    continue;
                }
                b'?' => {
                    pi += 1;
                    si += 1;
                    // consume a whole UTF-8 sequence
                    while si < s.len() && (s[si] & 0xC0) == 0x80 {
                        si += 1;
                    }
                    continue;
                }
                b'[' => {
                    if let Some((ok, next, len)) = bracket(p, pi, s, si, icase) {
                        if ok {
                            pi = next;
                            si += len;
                            continue;
                        }
                    } else if s[si] == b'[' {
                        pi += 1;
                        si += 1;
                        continue;
                    }
                }
                b'\\' if pi + 1 < p.len() => {
                    if low(p[pi + 1]) == low(s[si]) {
                        pi += 2;
                        si += 1;
                        continue;
                    }
                }
                c => {
                    if low(c) == low(s[si]) {
                        pi += 1;
                        si += 1;
                        continue;
                    }
                }
            }
        }
        if sp != usize::MAX {
            pi = sp + 1;
            ss += 1;
            si = ss;
            continue;
        }
        return false;
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn decode_char(s: &[u8], i: usize) -> (char, usize) {
    for l in 1..=4.min(s.len() - i) {
        if let Ok(x) = std::str::from_utf8(&s[i..i + l]) {
            if let Some(c) = x.chars().next() {
                return (c, l);
            }
        }
    }
    (s[i] as char, 1)
}

fn class_has(name: &str, c: char) -> bool {
    match name {
        "alpha" => c.is_alphabetic(),
        "digit" => c.is_ascii_digit(),
        "alnum" => c.is_alphanumeric(),
        "upper" => c.is_uppercase(),
        "lower" => c.is_lowercase(),
        "space" => c.is_whitespace(),
        "blank" => c == ' ' || c == '\t',
        "punct" => c.is_ascii_punctuation(),
        "print" => !c.is_control(),
        "graph" => !c.is_control() && !c.is_whitespace(),
        "cntrl" => c.is_control(),
        "xdigit" => c.is_ascii_hexdigit(),
        _ => false,
    }
}

// Returns (matched, index after ']', bytes consumed in s); None when the bracket is unterminated.
fn bracket(p: &[u8], start: usize, s: &[u8], si: usize, icase: bool) -> Option<(bool, usize, usize)> {
    let (c, clen) = decode_char(s, si);
    let fold = |x: char| if icase { x.to_lowercase().next().unwrap_or(x) } else { x };
    let c = fold(c);
    let mut i = start + 1;
    let neg = i < p.len() && (p[i] == b'!' || p[i] == b'^');
    if neg {
        i += 1;
    }
    let mut ok = false;
    let mut first = true;
    while i < p.len() {
        if p[i] == b']' && !first {
            return Some((ok != neg, i + 1, clen));
        }
        first = false;
        if p[i] == b'[' && i + 1 < p.len() && p[i + 1] == b':' {
            if let Some(end) = p[i + 2..].windows(2).position(|w| w == b":]") {
                let name = String::from_utf8_lossy(&p[i + 2..i + 2 + end]).into_owned();
                ok |= class_has(&name, c);
                i = i + 2 + end + 2;
                continue;
            }
        }
        if p[i] == b'\\' && i + 1 < p.len() {
            i += 1;
        }
        let (lo, l1) = decode_char(p, i);
        i += l1;
        if i + 1 < p.len() && p[i] == b'-' && p[i + 1] != b']' {
            let (hi, l2) = decode_char(p, i + 1);
            i += 1 + l2;
            ok |= fold(lo) <= c && c <= fold(hi);
        } else {
            ok |= fold(lo) == c;
        }
    }
    None
}

fn basename_bytes(p: &Path) -> &[u8] {
    let b = p.as_os_str().as_bytes();
    let trimmed = {
        let mut e = b.len();
        while e > 1 && b[e - 1] == b'/' {
            e -= 1;
        }
        &b[..e]
    };
    if trimmed == b"/" {
        return trimmed;
    }
    match trimmed.iter().rposition(|&c| c == b'/') {
        Some(i) => &trimmed[i + 1..],
        None => trimmed,
    }
}

// ---- users and groups (parsed from /etc files so static builds work everywhere) --------

struct Ids {
    users: Option<HashMap<u32, String>>,
    groups: Option<HashMap<u32, String>>,
}

fn parse_ids(path: &str) -> HashMap<u32, String> {
    let mut m = HashMap::new();
    if let Ok(s) = fs::read_to_string(path) {
        for l in s.lines() {
            let f: Vec<&str> = l.split(':').collect();
            if f.len() >= 3 {
                if let Ok(id) = f[2].parse::<u32>() {
                    m.entry(id).or_insert_with(|| f[0].to_string());
                }
            }
        }
    }
    m
}

impl Ids {
    fn user(&mut self, uid: u32) -> Option<&String> {
        self.users.get_or_insert_with(|| parse_ids("/etc/passwd")).get(&uid)
    }
    fn group(&mut self, gid: u32) -> Option<&String> {
        self.groups.get_or_insert_with(|| parse_ids("/etc/group")).get(&gid)
    }
    fn uid_of(&mut self, name: &str) -> Option<u32> {
        if let Ok(n) = name.parse() {
            return Some(n);
        }
        self.users.get_or_insert_with(|| parse_ids("/etc/passwd")).iter().find(|(_, n)| *n == name).map(|(k, _)| *k)
    }
    fn gid_of(&mut self, name: &str) -> Option<u32> {
        if let Ok(n) = name.parse() {
            return Some(n);
        }
        self.groups.get_or_insert_with(|| parse_ids("/etc/group")).iter().find(|(_, n)| *n == name).map(|(k, _)| *k)
    }
}

// ---- time formatting ---------------------------------------------------------------------

fn local_tm(secs: i64) -> libc::tm {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&t, &mut tm);
    }
    tm
}

fn strftime(fmt: &str, secs: i64) -> String {
    let tm = local_tm(secs);
    let cfmt = match CString::new(fmt) {
        Ok(c) => c,
        Err(_) => return String::new(),
    };
    let mut buf = vec![0u8; 256];
    let n = unsafe { libc::strftime(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), cfmt.as_ptr(), &tm) };
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

// ============================================================
// Expression tree
// ============================================================

#[derive(Clone, Copy, PartialEq, Debug)]
enum Cmp {
    Eq,
    Gt,
    Lt,
}

#[derive(Clone, Copy, Debug)]
struct Num {
    cmp: Cmp,
    n: u64,
}

impl Num {
    fn parse(s: &str, what: &str) -> Num {
        let (cmp, rest) = match s.as_bytes().first() {
            Some(b'+') => (Cmp::Gt, &s[1..]),
            Some(b'-') => (Cmp::Lt, &s[1..]),
            _ => (Cmp::Eq, s),
        };
        match rest.parse::<u64>() {
            Ok(n) => Num { cmp, n },
            Err(_) => die(&format!("invalid argument `{}' to `{}'", s, what)),
        }
    }
    fn test(&self, v: u64) -> bool {
        match self.cmp {
            Cmp::Eq => v == self.n,
            Cmp::Gt => v > self.n,
            Cmp::Lt => v < self.n,
        }
    }
}

#[derive(Clone, Copy, Debug)]
enum TimeKind {
    A,
    B,
    C,
    M,
}

fn file_time(m: &Metadata, k: TimeKind) -> Option<(i64, i64)> {
    match k {
        TimeKind::A => Some((m.atime(), m.atime_nsec())),
        TimeKind::C => Some((m.ctime(), m.ctime_nsec())),
        TimeKind::M => Some((m.mtime(), m.mtime_nsec())),
        TimeKind::B => m.created().ok().and_then(|t| {
            t.duration_since(UNIX_EPOCH).ok().map(|d| (d.as_secs() as i64, d.subsec_nanos() as i64))
        }),
    }
}

#[derive(Debug)]
enum Test {
    Name(Vec<u8>, bool),
    Path(Vec<u8>, bool),
    LName(Vec<u8>, bool),
    Regex(Regex),
    Type(Vec<char>, bool), // types, xtype
    Empty,
    Size(Num, u64),
    Perm(u32, char),
    Uid(Num),
    Gid(Num),
    NoUser,
    NoGroup,
    Time(TimeKind, Num, f64), // unit seconds (86400 or 60)
    Newer(TimeKind, (i64, i64)),
    Used(Num),
    Links(Num),
    Inum(Num),
    SameFile(u64, u64),
    Access(i32),
    FsType(String),
    True,
    False,
}

#[derive(Debug)]
enum Action {
    Print(Option<usize>, u8),
    Printf(Option<usize>, Vec<Fmt>),
    Ls(Option<usize>),
    Delete,
    Exec(usize),
    Prune,
    Quit,
}

#[derive(Debug)]
enum Expr {
    And(Box<Expr>, Box<Expr>),
    Or(Box<Expr>, Box<Expr>),
    Comma(Box<Expr>, Box<Expr>),
    Not(Box<Expr>),
    Test(Test),
    Action(Action),
    Opt, // a positional/global option: always true
}

#[derive(Debug)]
struct ExecSpec {
    args: Vec<OsString>,
    batch: bool,
    dir: bool,
    ok: bool,
    pending: Vec<(PathBuf, OsString)>, // (dir, arg) for batches
    pending_size: usize,
}

#[derive(Debug)]
enum Fmt {
    Lit(Vec<u8>),
    Dir { flags: String, width: Option<usize>, prec: Option<usize>, kind: char, sub: char },
    Stop,
}

// ============================================================
// Parser
// ============================================================

#[derive(Clone, Copy, PartialEq)]
enum Follow {
    Never,
    CmdLine,
    Always,
}

struct Opts {
    follow: Follow,
    maxdepth: Option<usize>,
    mindepth: usize,
    depth_first: bool,
    xdev: bool,
    daystart: bool,
    now: (i64, i64),
    regextype: String,
    ignore_race: bool,
}

struct Parser<'a> {
    toks: Vec<OsString>,
    pos: usize,
    o: &'a mut Opts,
    ids: &'a mut Ids,
    execs: Vec<ExecSpec>,
    files: Vec<String>,
    has_action: bool,
    has_delete: bool,
}

fn os_lossy(s: &OsStr) -> String {
    s.to_string_lossy().into_owned()
}

impl<'a> Parser<'a> {
    fn peek(&self) -> Option<String> {
        self.toks.get(self.pos).map(|s| os_lossy(s))
    }

    fn arg(&mut self, opt: &str) -> OsString {
        match self.toks.get(self.pos) {
            Some(v) => {
                self.pos += 1;
                v.clone()
            }
            None => die(&format!("missing argument to `{}'", opt)),
        }
    }

    fn sarg(&mut self, opt: &str) -> String {
        os_lossy(&self.arg(opt))
    }

    fn file_slot(&mut self, name: String) -> usize {
        if let Some(i) = self.files.iter().position(|f| *f == name) {
            return i;
        }
        self.files.push(name);
        self.files.len() - 1
    }

    fn comma(&mut self) -> Expr {
        let mut l = self.or();
        while self.peek().as_deref() == Some(",") {
            self.pos += 1;
            let r = self.or();
            l = Expr::Comma(Box::new(l), Box::new(r));
        }
        l
    }

    fn or(&mut self) -> Expr {
        let mut l = self.and();
        while matches!(self.peek().as_deref(), Some("-o") | Some("-or")) {
            self.pos += 1;
            if self.peek().is_none() {
                die("invalid expression; you have used a binary operator '-o' with nothing after it.");
            }
            let r = self.and();
            l = Expr::Or(Box::new(l), Box::new(r));
        }
        l
    }

    fn and(&mut self) -> Expr {
        let mut l = self.not();
        loop {
            match self.peek().as_deref() {
                None | Some("-o") | Some("-or") | Some(")") | Some(",") => return l,
                Some("-a") | Some("-and") => {
                    self.pos += 1;
                    if self.peek().is_none() {
                        die("invalid expression; you have used a binary operator '-a' with nothing after it.");
                    }
                }
                _ => {}
            }
            let r = self.not();
            l = Expr::And(Box::new(l), Box::new(r));
        }
    }

    fn not(&mut self) -> Expr {
        match self.peek().as_deref() {
            Some("!") | Some("-not") => {
                self.pos += 1;
                if self.peek().is_none() {
                    die("invalid expression; '!' or '-not' with nothing after it.");
                }
                Expr::Not(Box::new(self.not()))
            }
            _ => self.primary(),
        }
    }

    fn primary(&mut self) -> Expr {
        let tok = match self.peek() {
            Some(t) => t,
            None => die("invalid expression"),
        };
        self.pos += 1;
        if tok == "(" {
            if matches!(self.peek().as_deref(), Some(")")) {
                die("invalid expression; empty parentheses are not allowed.");
            }
            let e = self.comma();
            if self.peek().as_deref() != Some(")") {
                die("invalid expression; I was expecting to find a ')' somewhere but did not see one.");
            }
            self.pos += 1;
            return e;
        }
        if tok == ")" {
            die("invalid expression; you have too many ')'");
        }
        self.test_or_action(&tok)
    }

    fn regex(&self, pat: &str, icase: bool) -> Regex {
        let t = match self.o.regextype.as_str() {
            "posix-basic" | "ed" | "sed" | "grep" => translate(pat, true),
            "emacs" | "findutils-default" | "gnu-awk" => translate(&emacs_to_ere(pat), false),
            _ => translate(pat, false),
        };
        let t = match t {
            Ok(t) => t,
            Err(e) => die(&e),
        };
        match RegexBuilder::new(&format!("^(?:{})$", t)).case_insensitive(icase).dot_matches_new_line(true).build() {
            Ok(r) => r,
            Err(e) => die(&format!("invalid regular expression `{}': {}", pat, e.to_string().lines().last().unwrap_or(""))),
        }
    }

    fn reference(&mut self, opt: &str) -> Metadata {
        let f = self.arg(opt);
        let r = if self.o.follow == Follow::Never { fs::symlink_metadata(&f) } else { fs::metadata(&f) };
        match r {
            Ok(m) => m,
            Err(e) => die(&format!("'{}': {}", os_lossy(&f), io_msg(&e))),
        }
    }

    fn exec(&mut self, tok: &str) -> Expr {
        let mut args = Vec::new();
        let mut batch = false;
        loop {
            let Some(a) = self.toks.get(self.pos).cloned() else {
                die(&format!("missing argument to `{}'", tok));
            };
            self.pos += 1;
            if a == ";" {
                break;
            }
            if a == "+" && args.last().map(|x: &OsString| x == "{}").unwrap_or(false) && !tok.starts_with("-ok") {
                batch = true;
                break;
            }
            args.push(a);
        }
        if args.is_empty() {
            die(&format!("missing argument to `{}'", tok));
        }
        if batch && args.iter().filter(|a| a.as_bytes().windows(2).any(|w| w == b"{}")).count() > 1 {
            die(&format!("Only one instance of {{}} is supported with {} ... +", tok));
        }
        self.has_action = true;
        self.execs.push(ExecSpec {
            args,
            batch,
            dir: tok.ends_with("dir"),
            ok: tok.starts_with("-ok"),
            pending: vec![],
            pending_size: 0,
        });
        Expr::Action(Action::Exec(self.execs.len() - 1))
    }

    fn test_or_action(&mut self, tok: &str) -> Expr {
        let t = |x: Test| Expr::Test(x);
        match tok {
            "-name" | "-iname" => {
                let p = self.arg(tok);
                t(Test::Name(p.as_bytes().to_vec(), tok == "-iname"))
            }
            "-path" | "-ipath" | "-wholename" | "-iwholename" => {
                let p = self.arg(tok);
                t(Test::Path(p.as_bytes().to_vec(), tok.starts_with("-i")))
            }
            "-lname" | "-ilname" => {
                let p = self.arg(tok);
                t(Test::LName(p.as_bytes().to_vec(), tok == "-ilname"))
            }
            "-regex" | "-iregex" => {
                let p = self.sarg(tok);
                t(Test::Regex(self.regex(&p, tok == "-iregex")))
            }
            "-type" | "-xtype" => {
                let v = self.sarg(tok);
                let types: Vec<char> = v.split(',').filter_map(|x| x.chars().next()).collect();
                for c in &types {
                    if !"bcdpflsD".contains(*c) {
                        die(&format!("Unknown argument to {}: {}", tok, c));
                    }
                }
                t(Test::Type(types, tok == "-xtype"))
            }
            "-empty" => t(Test::Empty),
            "-size" => {
                let v = self.sarg(tok);
                let (num, unit) = match v.chars().last() {
                    Some(c) if c.is_ascii_alphabetic() => (&v[..v.len() - 1], c),
                    _ => (v.as_str(), 'b'),
                };
                let mult = match unit {
                    'b' => 512,
                    'c' => 1,
                    'w' => 2,
                    'k' => 1024,
                    'M' => 1 << 20,
                    'G' => 1 << 30,
                    _ => die(&format!("invalid -size type `{}'", unit)),
                };
                t(Test::Size(Num::parse(num, tok), mult))
            }
            "-perm" => {
                let v = self.sarg(tok);
                let (kind, m) = match v.as_bytes().first() {
                    Some(b'-') => ('-', &v[1..]),
                    Some(b'/') => ('/', &v[1..]),
                    Some(b'+') if v[1..].bytes().all(|b| b.is_ascii_digit()) => ('/', &v[1..]),
                    _ => ('=', v.as_str()),
                };
                let mode = parse_mode(m).unwrap_or_else(|| die(&format!("invalid mode `{}'", v)));
                t(Test::Perm(mode, kind))
            }
            "-user" => {
                let v = self.sarg(tok);
                match self.ids.uid_of(&v) {
                    Some(u) => t(Test::Uid(Num { cmp: Cmp::Eq, n: u as u64 })),
                    None => die(&format!("'{}' is not the name of a known user", v)),
                }
            }
            "-group" => {
                let v = self.sarg(tok);
                match self.ids.gid_of(&v) {
                    Some(g) => t(Test::Gid(Num { cmp: Cmp::Eq, n: g as u64 })),
                    None => die(&format!("'{}' is not the name of an existing group", v)),
                }
            }
            "-uid" => {
                let v = self.sarg(tok);
                t(Test::Uid(Num::parse(&v, tok)))
            }
            "-gid" => {
                let v = self.sarg(tok);
                t(Test::Gid(Num::parse(&v, tok)))
            }
            "-nouser" => t(Test::NoUser),
            "-nogroup" => t(Test::NoGroup),
            "-mtime" | "-atime" | "-ctime" | "-mmin" | "-amin" | "-cmin" => {
                let v = self.sarg(tok);
                let k = match &tok[1..2] {
                    "m" => TimeKind::M,
                    "a" => TimeKind::A,
                    _ => TimeKind::C,
                };
                let unit = if tok.ends_with("min") { 60.0 } else { 86400.0 };
                t(Test::Time(k, Num::parse(&v, tok), unit))
            }
            "-newer" | "-anewer" | "-cnewer" => {
                let m = self.reference(tok);
                let k = match tok {
                    "-anewer" => TimeKind::A,
                    "-cnewer" => TimeKind::C,
                    _ => TimeKind::M,
                };
                t(Test::Newer(k, (m.mtime(), m.mtime_nsec())))
            }
            _ if tok.starts_with("-newer") && tok.len() == 8 => {
                let x = tok.as_bytes()[6] as char;
                let y = tok.as_bytes()[7] as char;
                let kind = |c: char| match c {
                    'a' => Some(TimeKind::A),
                    'B' => Some(TimeKind::B),
                    'c' => Some(TimeKind::C),
                    'm' => Some(TimeKind::M),
                    _ => None,
                };
                let Some(kx) = kind(x) else { die(&format!("invalid predicate `{}'", tok)) };
                let refv = if y == 't' {
                    let s = self.sarg(tok);
                    parse_date(&s).unwrap_or_else(|| die(&format!("I cannot figure out how to interpret `{}' as a date or time", s)))
                } else {
                    let Some(ky) = kind(y) else { die(&format!("invalid predicate `{}'", tok)) };
                    let m = self.reference(tok);
                    file_time(&m, ky).unwrap_or_else(|| die("this system does not provide a way to find the birth time"))
                };
                t(Test::Newer(kx, refv))
            }
            "-used" => {
                let v = self.sarg(tok);
                t(Test::Used(Num::parse(&v, tok)))
            }
            "-links" => {
                let v = self.sarg(tok);
                t(Test::Links(Num::parse(&v, tok)))
            }
            "-inum" => {
                let v = self.sarg(tok);
                t(Test::Inum(Num::parse(&v, tok)))
            }
            "-samefile" => {
                let m = self.reference(tok);
                t(Test::SameFile(m.dev(), m.ino()))
            }
            "-readable" => t(Test::Access(libc::R_OK)),
            "-writable" => t(Test::Access(libc::W_OK)),
            "-executable" => t(Test::Access(libc::X_OK)),
            "-fstype" => {
                let v = self.sarg(tok);
                t(Test::FsType(v))
            }
            "-true" => t(Test::True),
            "-false" => t(Test::False),
            // actions
            "-print" => {
                self.has_action = true;
                Expr::Action(Action::Print(None, b'\n'))
            }
            "-print0" => {
                self.has_action = true;
                Expr::Action(Action::Print(None, 0))
            }
            "-fprint" | "-fprint0" => {
                self.has_action = true;
                let f = self.sarg(tok);
                let slot = self.file_slot(f);
                Expr::Action(Action::Print(Some(slot), if tok == "-fprint0" { 0 } else { b'\n' }))
            }
            "-printf" => {
                self.has_action = true;
                let f = self.arg(tok);
                Expr::Action(Action::Printf(None, parse_format(f.as_bytes())))
            }
            "-fprintf" => {
                self.has_action = true;
                let file = self.sarg(tok);
                let slot = self.file_slot(file);
                let f = self.arg(tok);
                Expr::Action(Action::Printf(Some(slot), parse_format(f.as_bytes())))
            }
            "-ls" => {
                self.has_action = true;
                Expr::Action(Action::Ls(None))
            }
            "-fls" => {
                self.has_action = true;
                let f = self.sarg(tok);
                let slot = self.file_slot(f);
                Expr::Action(Action::Ls(Some(slot)))
            }
            "-delete" => {
                self.has_action = true;
                self.has_delete = true;
                Expr::Action(Action::Delete)
            }
            "-exec" | "-execdir" | "-ok" | "-okdir" => self.exec(tok),
            "-prune" => Expr::Action(Action::Prune),
            "-quit" => Expr::Action(Action::Quit),
            // options
            "-maxdepth" | "-mindepth" => {
                let v = self.sarg(tok);
                let n: usize = v.parse().unwrap_or_else(|_| die(&format!("Expected a positive decimal integer argument to {}, but got `{}'", tok, v)));
                if tok == "-maxdepth" {
                    self.o.maxdepth = Some(n);
                } else {
                    self.o.mindepth = n;
                }
                Expr::Opt
            }
            "-depth" | "-d" => {
                self.o.depth_first = true;
                Expr::Opt
            }
            "-xdev" | "-mount" => {
                self.o.xdev = true;
                Expr::Opt
            }
            "-follow" => {
                self.o.follow = Follow::Always;
                Expr::Opt
            }
            "-daystart" => {
                self.o.daystart = true;
                Expr::Opt
            }
            "-regextype" => {
                let v = self.sarg(tok);
                match v.as_str() {
                    "emacs" | "posix-basic" | "posix-extended" | "posix-egrep" | "egrep" | "posix-awk" | "awk"
                    | "gnu-awk" | "findutils-default" | "ed" | "sed" | "grep" => self.o.regextype = v,
                    _ => die(&format!("Unknown regular expression type `{}'", v)),
                }
                Expr::Opt
            }
            "-ignore_readdir_race" => {
                self.o.ignore_race = true;
                Expr::Opt
            }
            "-noignore_readdir_race" => {
                self.o.ignore_race = false;
                Expr::Opt
            }
            "-noleaf" | "-warn" | "-nowarn" => Expr::Opt,
            "-help" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            "-version" | "--version" => {
                println!("find (uutils-extra) {}", VERSION);
                std::process::exit(0);
            }
            _ => die(&format!("unknown predicate `{}'", tok)),
        }
    }
}

/// Parses an octal or symbolic (u+x,go-w,a=r...) mode, starting from 0 like GNU find.
fn parse_mode(s: &str) -> Option<u32> {
    if !s.is_empty() && s.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        return u32::from_str_radix(s, 8).ok();
    }
    let mut mode: u32 = 0;
    for clause in s.split(',') {
        let b = clause.as_bytes();
        let mut i = 0;
        let mut who = 0u32;
        while i < b.len() && b"ugoa".contains(&b[i]) {
            who |= match b[i] {
                b'u' => 0o4700,
                b'g' => 0o2070,
                b'o' => 0o1007,
                _ => 0o7777,
            };
            i += 1;
        }
        if who == 0 {
            who = 0o7777;
        }
        if i >= b.len() {
            return None;
        }
        while i < b.len() {
            let op = b[i];
            if !b"+-=".contains(&op) {
                return None;
            }
            i += 1;
            let mut perm = 0u32;
            while i < b.len() && !b"+-=".contains(&b[i]) {
                perm |= match b[i] {
                    b'r' => 0o444,
                    b'w' => 0o222,
                    b'x' | b'X' => 0o111,
                    b's' => 0o6000,
                    b't' => 0o1000,
                    b'u' => (mode & 0o700) * 0o111 / 0o100,
                    b'g' => (mode & 0o070) * 0o111 / 0o10,
                    b'o' => (mode & 0o007) * 0o111,
                    _ => return None,
                };
                i += 1;
            }
            let bits = perm & who;
            match op {
                b'+' => mode |= bits,
                b'-' => mode &= !bits,
                _ => mode = (mode & !who) | bits,
            }
        }
    }
    Some(mode)
}

/// -newermt reference: "YYYY-MM-DD[ HH:MM[:SS]]", "@EPOCH", or "now".
fn parse_date(s: &str) -> Option<(i64, i64)> {
    let s = s.trim();
    if let Some(e) = s.strip_prefix('@') {
        let f: f64 = e.parse().ok()?;
        return Some((f.floor() as i64, ((f - f.floor()) * 1e9) as i64));
    }
    if s == "now" {
        let d = SystemTime::now().duration_since(UNIX_EPOCH).ok()?;
        return Some((d.as_secs() as i64, d.subsec_nanos() as i64));
    }
    let (date, time) = match s.split_once(|c| c == ' ' || c == 'T') {
        Some((d, t)) => (d, t),
        None => (s, "00:00:00"),
    };
    let d: Vec<i32> = date.split('-').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    let t: Vec<i32> = time.split(':').map(|x| x.parse().ok()).collect::<Option<_>>()?;
    if d.len() != 3 || t.is_empty() {
        return None;
    }
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = d[0] - 1900;
    tm.tm_mon = d[1] - 1;
    tm.tm_mday = d[2];
    tm.tm_hour = t[0];
    tm.tm_min = *t.get(1).unwrap_or(&0);
    tm.tm_sec = *t.get(2).unwrap_or(&0);
    tm.tm_isdst = -1;
    let r = unsafe { libc::mktime(&mut tm) };
    Some((r as i64, 0))
}

fn emacs_to_ere(p: &str) -> String {
    let mut out = String::new();
    let mut it = p.chars();
    while let Some(c) = it.next() {
        match c {
            '\\' => match it.next() {
                Some(n @ ('(' | ')' | '|' | '{' | '}')) => out.push(n),
                Some(n) => {
                    out.push('\\');
                    out.push(n)
                }
                None => out.push_str("\\\\"),
            },
            '(' | ')' | '|' | '{' | '}' => {
                out.push('\\');
                out.push(c)
            }
            _ => out.push(c),
        }
    }
    out
}

// POSIX BRE/ERE -> regex crate (same translator as grep/sed, without back-references)
fn translate(p: &str, basic: bool) -> Result<String, String> {
    let chars: Vec<char> = p.chars().collect();
    let mut out = String::new();
    let mut i = 0;
    let mut at_start = true;
    let lit = |out: &mut String, c: char| {
        if "\\.+*?()|[]{}^$#&-~".contains(c) {
            out.push('\\');
        }
        out.push(c);
    };
    while i < chars.len() {
        let c = chars[i];
        let start_here = at_start;
        at_start = false;
        i += 1;
        match c {
            '\\' => {
                let Some(&n) = chars.get(i) else { return Err("Trailing backslash".into()) };
                i += 1;
                match n {
                    '(' | '|' if basic => {
                        out.push(n);
                        at_start = true;
                    }
                    ')' if basic => out.push(')'),
                    '{' if basic => {
                        let end = chars[i..].iter().collect::<String>().find("\\}").ok_or("Unmatched \\{")?;
                        let inner: String = chars[i..i + end].iter().collect();
                        out.push('{');
                        out.push_str(&inner);
                        out.push('}');
                        i += end + 2;
                    }
                    '+' | '?' if basic => out.push(n),
                    '<' => out.push_str("\\b{start}"),
                    '>' => out.push_str("\\b{end}"),
                    'w' | 'W' | 's' | 'S' | 'b' | 'B' => {
                        out.push('\\');
                        out.push(n)
                    }
                    '1'..='9' => return Err("back-references are not supported".into()),
                    _ => lit(&mut out, n),
                }
            }
            '[' => {
                out.push('[');
                if chars.get(i) == Some(&'^') {
                    out.push('^');
                    i += 1;
                }
                let mut first = true;
                loop {
                    let Some(&b) = chars.get(i) else { return Err("Unmatched [".into()) };
                    i += 1;
                    if b == ']' && !first {
                        out.push(']');
                        break;
                    }
                    first = false;
                    if b == '[' && chars.get(i) == Some(&':') {
                        let rest: String = chars[i..].iter().collect();
                        let end = rest.find(":]").ok_or("Unmatched [")?;
                        out.push_str(&format!("[{}]", &rest[..end + 1]));
                        i += end + 2;
                        continue;
                    }
                    if "\\[&~]^".contains(b) || (b == '-' && (chars.get(i) == Some(&']') || out.ends_with('['))) {
                        out.push('\\');
                    }
                    out.push(b);
                }
            }
            '*' => out.push_str(if start_here { "\\*" } else { "*" }),
            '^' => {
                if basic && !start_here {
                    out.push_str("\\^")
                } else {
                    out.push('^');
                    at_start = true;
                }
            }
            '$' => out.push_str(if basic && i < chars.len() { "\\$" } else { "$" }),
            '+' | '?' | '|' | '(' | ')' | '{' | '}' if basic => lit(&mut out, c),
            '(' | '|' => {
                out.push(c);
                at_start = true;
            }
            '{' if start_here => out.push_str("\\{"),
            '#' => out.push_str("\\#"),
            _ => out.push(c),
        }
    }
    Ok(out)
}

// ---- -printf format ----------------------------------------------------------------------

fn parse_format(f: &[u8]) -> Vec<Fmt> {
    let mut out = Vec::new();
    let mut lit = Vec::new();
    let mut i = 0;
    while i < f.len() {
        let c = f[i];
        i += 1;
        if c == b'\\' && i < f.len() {
            let n = f[i];
            i += 1;
            match n {
                b'a' => lit.push(7),
                b'b' => lit.push(8),
                b'f' => lit.push(12),
                b'n' => lit.push(b'\n'),
                b'r' => lit.push(b'\r'),
                b't' => lit.push(b'\t'),
                b'v' => lit.push(11),
                b'0'..=b'7' => {
                    let mut v = (n - b'0') as u32;
                    let mut k = 0;
                    while k < 2 && i < f.len() && (b'0'..=b'7').contains(&f[i]) {
                        v = v * 8 + (f[i] - b'0') as u32;
                        i += 1;
                        k += 1;
                    }
                    lit.push(v as u8);
                }
                b'c' => {
                    if !lit.is_empty() {
                        out.push(Fmt::Lit(std::mem::take(&mut lit)));
                    }
                    out.push(Fmt::Stop);
                    return out;
                }
                b'\\' => lit.push(b'\\'),
                other => {
                    eprintln!("find: warning: unrecognized escape `\\{}'", other as char);
                    lit.push(b'\\');
                    lit.push(other);
                }
            }
            continue;
        }
        if c == b'%' && i < f.len() {
            if f[i] == b'%' {
                lit.push(b'%');
                i += 1;
                continue;
            }
            let mut flags = String::new();
            while i < f.len() && b"-+ #0".contains(&f[i]) {
                flags.push(f[i] as char);
                i += 1;
            }
            let mut width = None;
            let ws = i;
            while i < f.len() && f[i].is_ascii_digit() {
                i += 1;
            }
            if i > ws {
                width = std::str::from_utf8(&f[ws..i]).ok().and_then(|x| x.parse().ok());
            }
            let mut prec = None;
            if i < f.len() && f[i] == b'.' {
                i += 1;
                let ps = i;
                while i < f.len() && f[i].is_ascii_digit() {
                    i += 1;
                }
                prec = std::str::from_utf8(&f[ps..i]).ok().and_then(|x| x.parse().ok()).or(Some(0));
            }
            if i >= f.len() {
                lit.push(b'%');
                break;
            }
            let kind = f[i] as char;
            i += 1;
            let mut sub = ' ';
            if matches!(kind, 'A' | 'B' | 'C' | 'T') {
                if i < f.len() {
                    sub = f[i] as char;
                    i += 1;
                }
            }
            if !"aAbBcCdDfFgGhHiklmMnpPsStTuUyYZ".contains(kind) {
                eprintln!("find: warning: unrecognized format directive `%{}'", kind);
                lit.extend_from_slice(format!("%{}", kind).as_bytes());
                continue;
            }
            if !lit.is_empty() {
                out.push(Fmt::Lit(std::mem::take(&mut lit)));
            }
            out.push(Fmt::Dir { flags, width, prec, kind, sub });
            continue;
        }
        lit.push(c);
    }
    if !lit.is_empty() {
        out.push(Fmt::Lit(lit));
    }
    out
}

// ============================================================
// Evaluation
// ============================================================

struct Entry<'a> {
    path: &'a Path,
    start: &'a Path,
    depth: usize,
    meta: &'a Metadata,
    // metadata following symlinks (for -xtype and %Y), computed lazily
    followed: bool,
}

struct State {
    out: BufWriter<io::Stdout>,
    files: Vec<Option<BufWriter<File>>>,
    file_names: Vec<String>,
    execs: Vec<ExecSpec>,
    ids: Ids,
    prune: bool,
    quit: bool,
    status: i32,
    mounts: Option<HashMap<u64, String>>,
    arg_max: usize,
    cwd: PathBuf,
}

fn type_char(ft: &fs::FileType) -> char {
    if ft.is_symlink() {
        'l'
    } else if ft.is_dir() {
        'd'
    } else if ft.is_file() {
        'f'
    } else if ft.is_block_device() {
        'b'
    } else if ft.is_char_device() {
        'c'
    } else if ft.is_fifo() {
        'p'
    } else if ft.is_socket() {
        's'
    } else {
        'U'
    }
}

fn dev_major_minor(dev: u64) -> (u64, u64) {
    let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
    let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
    (major, minor)
}

fn load_mounts() -> HashMap<u64, String> {
    let mut m = HashMap::new();
    if let Ok(s) = fs::read_to_string("/proc/self/mountinfo") {
        for l in s.lines() {
            let f: Vec<&str> = l.split(' ').collect();
            let Some(sep) = f.iter().position(|x| *x == "-") else { continue };
            let (Some(mm), Some(fstype)) = (f.get(2), f.get(sep + 1)) else { continue };
            if let Some((a, b)) = mm.split_once(':') {
                if let (Ok(a), Ok(b)) = (a.parse::<u64>(), b.parse::<u64>()) {
                    let dev = ((a & 0xfff) << 8) | ((a & !0xfff) << 32) | (b & 0xff) | ((b & !0xff) << 12);
                    m.insert(dev, fstype.to_string());
                }
            }
        }
    }
    m
}

fn mode_string(m: &Metadata) -> String {
    let mode = m.mode();
    let mut s = String::with_capacity(10);
    s.push(match type_char(&m.file_type()) {
        'f' => '-',
        c => c,
    });
    let bits = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (k, (b, c)) in bits.iter().enumerate() {
        let set = mode & b != 0;
        let ch = match k {
            2 if mode & 0o4000 != 0 => {
                if set {
                    's'
                } else {
                    'S'
                }
            }
            5 if mode & 0o2000 != 0 => {
                if set {
                    's'
                } else {
                    'S'
                }
            }
            8 if mode & 0o1000 != 0 => {
                if set {
                    't'
                } else {
                    'T'
                }
            }
            _ => {
                if set {
                    *c
                } else {
                    '-'
                }
            }
        };
        s.push(ch);
    }
    s
}

impl State {
    fn writer(&mut self, slot: Option<usize>) -> &mut dyn Write {
        match slot {
            None => &mut self.out,
            Some(i) => match self.files[i].as_mut() {
                Some(f) => f,
                None => &mut self.out,
            },
        }
    }

    fn fstype(&mut self, dev: u64) -> String {
        self.mounts.get_or_insert_with(load_mounts).get(&dev).cloned().unwrap_or_else(|| "unknown".into())
    }

    fn eval(&mut self, e: &Expr, en: &Entry, o: &Opts) -> bool {
        match e {
            Expr::And(a, b) => self.eval(a, en, o) && !self.quit && self.eval(b, en, o),
            Expr::Or(a, b) => self.eval(a, en, o) || (!self.quit && self.eval(b, en, o)),
            Expr::Comma(a, b) => {
                self.eval(a, en, o);
                !self.quit && self.eval(b, en, o)
            }
            Expr::Not(a) => !self.eval(a, en, o),
            Expr::Opt => true,
            Expr::Test(t) => self.test(t, en, o),
            Expr::Action(a) => self.action(a, en, o),
        }
    }

    fn test(&mut self, t: &Test, en: &Entry, o: &Opts) -> bool {
        let m = en.meta;
        match t {
            Test::Name(p, ic) => fnmatch(p, basename_bytes(en.path), *ic),
            Test::Path(p, ic) => fnmatch(p, en.path.as_os_str().as_bytes(), *ic),
            Test::LName(p, ic) => {
                m.file_type().is_symlink()
                    && fs::read_link(en.path).map(|l| fnmatch(p, l.as_os_str().as_bytes(), *ic)).unwrap_or(false)
            }
            Test::Regex(r) => r.is_match(en.path.as_os_str().as_bytes()),
            Test::Type(types, x) => {
                let c = if *x {
                    // -xtype: the type after (or, with -L, before) following links
                    if en.followed {
                        fs::symlink_metadata(en.path).map(|mm| type_char(&mm.file_type())).unwrap_or('l')
                    } else if m.file_type().is_symlink() {
                        fs::metadata(en.path).map(|mm| type_char(&mm.file_type())).unwrap_or('l')
                    } else {
                        type_char(&m.file_type())
                    }
                } else {
                    type_char(&m.file_type())
                };
                types.contains(&c)
            }
            Test::Empty => {
                if m.is_file() {
                    m.len() == 0
                } else if m.is_dir() {
                    fs::read_dir(en.path).map(|mut d| d.next().is_none()).unwrap_or(false)
                } else {
                    false
                }
            }
            Test::Size(n, unit) => {
                let sz = m.len();
                let v = if *unit == 1 { sz } else { (sz + unit - 1) / unit };
                n.test(v)
            }
            Test::Perm(mode, kind) => {
                let fm = m.mode() & 0o7777;
                match kind {
                    '-' => fm & mode == *mode,
                    '/' => *mode == 0 || fm & mode != 0,
                    _ => fm == *mode,
                }
            }
            Test::Uid(n) => n.test(m.uid() as u64),
            Test::Gid(n) => n.test(m.gid() as u64),
            Test::NoUser => self.ids.user(m.uid()).is_none(),
            Test::NoGroup => self.ids.group(m.gid()).is_none(),
            Test::Time(k, n, unit) => {
                let Some((s, ns)) = file_time(m, *k) else { return false };
                let base = o.now.0 as f64 + o.now.1 as f64 / 1e9;
                let age = (base - (s as f64 + ns as f64 / 1e9)) / unit;
                if *unit == 60.0 {
                    // -mmin: ceiling like GNU for +/-, exact minutes otherwise
                    let v = age.ceil();
                    match n.cmp {
                        Cmp::Eq => v as i64 == n.n as i64,
                        Cmp::Gt => age > n.n as f64,
                        Cmp::Lt => age < n.n as f64,
                    }
                } else {
                    let v = age.floor();
                    match n.cmp {
                        Cmp::Eq => v as i64 == n.n as i64,
                        Cmp::Gt => v > n.n as f64,
                        Cmp::Lt => v < n.n as f64,
                    }
                }
            }
            Test::Newer(k, r) => file_time(m, *k).map(|t| t > *r).unwrap_or(false),
            Test::Used(n) => {
                let d = ((m.atime() - m.ctime()) as f64 + (m.atime_nsec() - m.ctime_nsec()) as f64 / 1e9) / 86400.0;
                d >= 0.0 && n.test(d.ceil() as u64)
            }
            Test::Links(n) => n.test(m.nlink()),
            Test::Inum(n) => n.test(m.ino()),
            Test::SameFile(d, i) => m.dev() == *d && m.ino() == *i,
            Test::Access(mode) => match CString::new(en.path.as_os_str().as_bytes()) {
                Ok(c) => unsafe { libc::access(c.as_ptr(), *mode) == 0 },
                Err(_) => false,
            },
            Test::FsType(t) => self.fstype(m.dev()) == *t,
            Test::True => true,
            Test::False => false,
        }
    }

    fn action(&mut self, a: &Action, en: &Entry, o: &Opts) -> bool {
        match a {
            Action::Print(slot, term) => {
                let w = self.writer(*slot);
                let _ = w.write_all(en.path.as_os_str().as_bytes());
                let _ = w.write_all(&[*term]);
                true
            }
            Action::Printf(slot, fmt) => {
                let mut buf = Vec::new();
                self.format(fmt, en, o, &mut buf);
                let _ = self.writer(*slot).write_all(&buf);
                true
            }
            Action::Ls(slot) => {
                let line = self.ls_line(en);
                let _ = self.writer(*slot).write_all(&line);
                true
            }
            Action::Delete => {
                let r = if en.meta.is_dir() { fs::remove_dir(en.path) } else { fs::remove_file(en.path) };
                match r {
                    Ok(()) => true,
                    Err(e) => {
                        let _ = self.out.flush();
                        eprintln!("find: cannot delete `{}': {}", en.path.display(), io_msg(&e));
                        self.status = 1;
                        false
                    }
                }
            }
            Action::Prune => {
                if !o.depth_first {
                    self.prune = true;
                }
                true
            }
            Action::Quit => {
                self.quit = true;
                true
            }
            Action::Exec(i) => self.exec(*i, en),
        }
    }

    fn exec(&mut self, i: usize, en: &Entry) -> bool {
        let (dir, arg): (PathBuf, OsString) = if self.execs[i].dir {
            let parent = match en.path.parent() {
                Some(p) if !p.as_os_str().is_empty() => p.to_path_buf(),
                _ => PathBuf::from("."),
            };
            let base = basename_bytes(en.path);
            let mut a = OsString::from("./");
            a.push(OsStr::from_bytes(base));
            if base == b"/" {
                (PathBuf::from("/"), OsString::from("/"))
            } else {
                (parent, a)
            }
        } else {
            (self.cwd.clone(), en.path.as_os_str().to_os_string())
        };
        if self.execs[i].batch {
            let spec = &mut self.execs[i];
            let same_dir = spec.pending.first().map(|p| p.0 == dir).unwrap_or(true);
            if !same_dir || spec.pending_size + arg.len() + 1 > self.arg_max {
                self.flush_exec(i);
            }
            let spec = &mut self.execs[i];
            spec.pending_size += arg.len() + 1 + std::mem::size_of::<usize>();
            spec.pending.push((dir, arg));
            return true;
        }
        let args: Vec<OsString> = self.execs[i]
            .args
            .iter()
            .map(|a| {
                let b = a.as_bytes();
                if b.windows(2).any(|w| w == b"{}") {
                    let s = b.split(|_| false).next().unwrap();
                    let mut out = Vec::new();
                    let mut k = 0;
                    while k < s.len() {
                        if k + 1 < s.len() && s[k] == b'{' && s[k + 1] == b'}' {
                            out.extend_from_slice(arg.as_bytes());
                            k += 2;
                        } else {
                            out.push(s[k]);
                            k += 1;
                        }
                    }
                    OsString::from_vec(out)
                } else {
                    a.clone()
                }
            })
            .collect();
        if self.execs[i].ok {
            let _ = self.out.flush();
            let shown: Vec<String> = args.iter().map(|a| os_lossy(a)).collect();
            eprint!("< {} ... {} > ? ", shown[0], shown[1..].join(" "));
            let mut ans = String::new();
            if io::stdin().lock().read_line(&mut ans).unwrap_or(0) == 0 || !ans.trim_start().starts_with(['y', 'Y']) {
                return false;
            }
        }
        self.run(&args, &dir)
    }

    fn run(&mut self, args: &[OsString], dir: &Path) -> bool {
        let _ = self.out.flush();
        for f in self.files.iter_mut().flatten() {
            let _ = f.flush();
        }
        match Command::new(&args[0]).args(&args[1..]).current_dir(dir).status() {
            Ok(s) => s.success(),
            Err(e) => {
                eprintln!("find: `{}': {}", os_lossy(&args[0]), io_msg(&e));
                self.status = 1;
                false
            }
        }
    }

    fn flush_exec(&mut self, i: usize) {
        let pending = std::mem::take(&mut self.execs[i].pending);
        self.execs[i].pending_size = 0;
        if pending.is_empty() {
            return;
        }
        let dir = pending[0].0.clone();
        let mut args = Vec::new();
        for a in &self.execs[i].args[..self.execs[i].args.len() - 1] {
            args.push(a.clone());
        }
        args.extend(pending.into_iter().map(|p| p.1));
        if !self.run(&args, &dir) {
            self.status = 1;
        }
    }

    fn flush_all_execs(&mut self) {
        for i in 0..self.execs.len() {
            if self.execs[i].batch {
                self.flush_exec(i);
            }
        }
    }

    fn ls_line(&mut self, en: &Entry) -> Vec<u8> {
        let m = en.meta;
        let user = self.ids.user(m.uid()).cloned().unwrap_or_else(|| m.uid().to_string());
        let group = self.ids.group(m.gid()).cloned().unwrap_or_else(|| m.gid().to_string());
        let size = if m.file_type().is_block_device() || m.file_type().is_char_device() {
            let (a, b) = dev_major_minor(m.rdev());
            format!("{:>3}, {:>3}", a, b)
        } else {
            m.len().to_string()
        };
        let now = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0);
        let mt = m.mtime();
        let when = if (now - mt).abs() < 182 * 86400 { strftime("%b %e %H:%M", mt) } else { strftime("%b %e  %Y", mt) };
        let mut s = format!(
            "{:>9} {:>6} {} {:>3} {:<8} {:<8} {:>8} {} ",
            m.ino(),
            (m.blocks() + 1) / 2,
            mode_string(m),
            m.nlink(),
            user,
            group,
            size,
            when
        )
        .into_bytes();
        s.extend_from_slice(en.path.as_os_str().as_bytes());
        if m.file_type().is_symlink() {
            if let Ok(t) = fs::read_link(en.path) {
                s.extend_from_slice(b" -> ");
                s.extend_from_slice(t.as_os_str().as_bytes());
            }
        }
        s.push(b'\n');
        s
    }

    fn time_fmt(&self, m: &Metadata, k: TimeKind, sub: char) -> String {
        let (s, ns) = file_time(m, k).unwrap_or((0, 0));
        match sub {
            ' ' => format!("{}.{:09}0 {}", strftime("%a %b %e %H:%M:%S", s), ns, strftime("%Y", s)),
            '@' => format!("{}.{:09}0", s, ns),
            '+' => format!("{}+{}.{:09}0", strftime("%Y-%m-%d", s), strftime("%H:%M:%S", s), ns),
            'S' => format!("{}.{:09}0", strftime("%S", s), ns),
            'T' => format!("{}.{:09}0", strftime("%H:%M:%S", s), ns),
            c => strftime(&format!("%{}", c), s),
        }
    }

    fn format(&mut self, fmt: &[Fmt], en: &Entry, _o: &Opts, out: &mut Vec<u8>) {
        let m = en.meta;
        for f in fmt {
            match f {
                Fmt::Lit(l) => out.extend_from_slice(l),
                Fmt::Stop => return,
                Fmt::Dir { flags, width, prec, kind, sub } => {
                    let mut numeric = false;
                    let val: Vec<u8> = match kind {
                        'p' => en.path.as_os_str().as_bytes().to_vec(),
                        'f' => basename_bytes(en.path).to_vec(),
                        'h' => {
                            let b = en.path.as_os_str().as_bytes();
                            match b.iter().rposition(|&c| c == b'/') {
                                Some(0) => b"/".to_vec(),
                                Some(i) => b[..i].to_vec(),
                                None => b".".to_vec(),
                            }
                        }
                        'P' => {
                            let p = en.path.as_os_str().as_bytes();
                            let s = en.start.as_os_str().as_bytes();
                            let r = p.strip_prefix(s).unwrap_or(p);
                            r.strip_prefix(b"/").unwrap_or(r).to_vec()
                        }
                        'H' => en.start.as_os_str().as_bytes().to_vec(),
                        'd' => {
                            numeric = true;
                            en.depth.to_string().into_bytes()
                        }
                        's' => {
                            numeric = true;
                            m.len().to_string().into_bytes()
                        }
                        'k' => {
                            numeric = true;
                            ((m.blocks() + 1) / 2).to_string().into_bytes()
                        }
                        'b' => {
                            numeric = true;
                            m.blocks().to_string().into_bytes()
                        }
                        'm' => {
                            numeric = true;
                            let v = m.mode() & 0o7777;
                            if flags.contains('#') {
                                format!("{:#o}", v).replace("0o", "0").into_bytes()
                            } else {
                                format!("{:o}", v).into_bytes()
                            }
                        }
                        'M' => mode_string(m).into_bytes(),
                        'u' => self.ids.user(m.uid()).cloned().unwrap_or_else(|| m.uid().to_string()).into_bytes(),
                        'U' => {
                            numeric = true;
                            m.uid().to_string().into_bytes()
                        }
                        'g' => self.ids.group(m.gid()).cloned().unwrap_or_else(|| m.gid().to_string()).into_bytes(),
                        'G' => {
                            numeric = true;
                            m.gid().to_string().into_bytes()
                        }
                        'n' => {
                            numeric = true;
                            m.nlink().to_string().into_bytes()
                        }
                        'i' => {
                            numeric = true;
                            m.ino().to_string().into_bytes()
                        }
                        'D' => {
                            numeric = true;
                            m.dev().to_string().into_bytes()
                        }
                        'F' => self.fstype(m.dev()).into_bytes(),
                        'l' => {
                            if m.file_type().is_symlink() {
                                fs::read_link(en.path).map(|t| t.into_os_string().into_vec()).unwrap_or_default()
                            } else {
                                Vec::new()
                            }
                        }
                        'y' => vec![type_char(&m.file_type()) as u8],
                        'Y' => {
                            let c = if m.file_type().is_symlink() {
                                match fs::metadata(en.path) {
                                    Ok(t) => type_char(&t.file_type()),
                                    Err(e) if e.raw_os_error() == Some(libc::ELOOP) => 'L',
                                    Err(_) => 'N',
                                }
                            } else {
                                type_char(&m.file_type())
                            };
                            vec![c as u8]
                        }
                        'S' => {
                            let v = if m.len() == 0 { 1.0 } else { (m.blocks() * 512) as f64 / m.len() as f64 };
                            format!("{}", v).into_bytes()
                        }
                        'a' | 'A' => self.time_fmt(m, TimeKind::A, if *kind == 'a' { ' ' } else { *sub }).into_bytes(),
                        'c' | 'C' => self.time_fmt(m, TimeKind::C, if *kind == 'c' { ' ' } else { *sub }).into_bytes(),
                        't' | 'T' => self.time_fmt(m, TimeKind::M, if *kind == 't' { ' ' } else { *sub }).into_bytes(),
                        'B' => self.time_fmt(m, TimeKind::B, *sub).into_bytes(),
                        'Z' => Vec::new(),
                        _ => Vec::new(),
                    };
                    let mut val = val;
                    if let (Some(p), false) = (prec, numeric) {
                        let s = String::from_utf8_lossy(&val).chars().take(*p).collect::<String>();
                        val = s.into_bytes();
                    }
                    let len = String::from_utf8_lossy(&val).chars().count();
                    let w = width.unwrap_or(0);
                    if len >= w {
                        out.extend_from_slice(&val);
                    } else if flags.contains('-') {
                        out.extend_from_slice(&val);
                        out.extend(std::iter::repeat(b' ').take(w - len));
                    } else {
                        let pad = b' ';
                        out.extend(std::iter::repeat(pad).take(w - len));
                        out.extend_from_slice(&val);
                    }
                }
            }
        }
    }

    fn error(&mut self, path: &Path, e: &io::Error) {
        let _ = self.out.flush();
        eprintln!("find: '{}': {}", path.display(), io_msg(e));
        self.status = 1;
    }
}

// ============================================================
// Traversal
// ============================================================

struct Walker<'a> {
    o: &'a Opts,
    expr: &'a Expr,
    st: State,
    start_dev: u64,
    ancestors: Vec<(u64, u64)>,
}

impl<'a> Walker<'a> {
    fn visit(&mut self, path: &Path, start: &Path, depth: usize) {
        if self.st.quit {
            return;
        }
        let follow = match self.o.follow {
            Follow::Always => true,
            Follow::CmdLine => depth == 0,
            Follow::Never => false,
        };
        let meta = match fs::symlink_metadata(path) {
            Ok(m) => m,
            Err(e) => {
                if !(self.o.ignore_race && depth > 0 && e.kind() == io::ErrorKind::NotFound) {
                    self.st.error(path, &e);
                }
                return;
            }
        };
        let mut followed = false;
        let meta = if follow && meta.file_type().is_symlink() {
            match fs::metadata(path) {
                Ok(m) => {
                    followed = true;
                    m
                }
                Err(_) => meta, // dangling link: use the link itself
            }
        } else {
            meta
        };
        if depth == 0 {
            self.start_dev = meta.dev();
        }
        let is_dir = meta.is_dir();
        if is_dir && followed {
            if self.ancestors.contains(&(meta.dev(), meta.ino())) {
                let _ = self.st.out.flush();
                eprintln!("find: File system loop detected; `{}' is part of the same file system loop.", path.display());
                self.st.status = 1;
                return;
            }
        }
        let in_range = depth >= self.o.mindepth;
        let can_descend = is_dir
            && self.o.maxdepth.map_or(true, |m| depth < m)
            && !(self.o.xdev && depth > 0 && meta.dev() != self.start_dev);
        let en = Entry { path, start, depth, meta: &meta, followed };
        self.st.prune = false;
        if !self.o.depth_first && in_range {
            self.st.eval(self.expr, &en, self.o);
        }
        let pruned = self.st.prune;
        if can_descend && !pruned && !self.st.quit {
            match fs::read_dir(path) {
                Ok(rd) => {
                    self.ancestors.push((meta.dev(), meta.ino()));
                    for ent in rd {
                        if self.st.quit {
                            break;
                        }
                        match ent {
                            Ok(ent) => {
                                let child = path.join(ent.file_name());
                                self.visit(&child, start, depth + 1);
                            }
                            Err(e) => self.st.error(path, &e),
                        }
                    }
                    self.ancestors.pop();
                }
                Err(e) => self.st.error(path, &e),
            }
        }
        if self.o.depth_first && in_range && !self.st.quit {
            let en = Entry { path, start, depth, meta: &meta, followed };
            self.st.eval(self.expr, &en, self.o);
        }
    }
}

fn is_expr_start(a: &OsStr) -> bool {
    let b = a.as_bytes();
    (b.len() > 1 && b[0] == b'-') || b == b"(" || b == b"!" || b == b")" || b == b","
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let args: Vec<OsString> = env::args_os().skip(1).collect();
    let now = SystemTime::now().duration_since(UNIX_EPOCH).unwrap_or_default();
    let mut o = Opts {
        follow: Follow::Never,
        maxdepth: None,
        mindepth: 0,
        depth_first: false,
        xdev: false,
        daystart: false,
        now: (now.as_secs() as i64, now.subsec_nanos() as i64),
        regextype: "emacs".into(),
        ignore_race: false,
    };
    let mut i = 0;
    // leading options
    while i < args.len() {
        match args[i].to_str() {
            Some("-H") => o.follow = Follow::CmdLine,
            Some("-L") => o.follow = Follow::Always,
            Some("-P") => o.follow = Follow::Never,
            Some("-D") => i += 1,
            Some(s) if s.starts_with("-O") && s.len() > 2 => {}
            Some("--help") => {
                print_help();
                return;
            }
            Some("--version") => {
                println!("find (uutils-extra) {}", VERSION);
                return;
            }
            Some("--") => {
                i += 1;
                break;
            }
            _ => break,
        }
        i += 1;
    }
    let mut starts: Vec<OsString> = Vec::new();
    while i < args.len() && !is_expr_start(&args[i]) {
        starts.push(args[i].clone());
        i += 1;
    }
    let mut ids = Ids { users: None, groups: None };
    let mut p = Parser {
        toks: args[i..].to_vec(),
        pos: 0,
        o: &mut o,
        ids: &mut ids,
        execs: vec![],
        files: vec![],
        has_action: false,
        has_delete: false,
    };
    let expr = if p.toks.is_empty() { None } else { Some(p.comma()) };
    if p.pos < p.toks.len() {
        die(&format!("paths must precede expression: `{}'", os_lossy(&p.toks[p.pos])));
    }
    let has_action = p.has_action;
    let has_delete = p.has_delete;
    let execs = std::mem::take(&mut p.execs);
    let file_names = std::mem::take(&mut p.files);
    drop(p);
    if has_delete {
        o.depth_first = true;
    }
    if o.daystart {
        // measure from the end of today, like GNU find
        let tm = local_tm(o.now.0);
        let today = o.now.0 - (tm.tm_hour as i64 * 3600 + tm.tm_min as i64 * 60 + tm.tm_sec as i64);
        o.now = (today + 86400, 0);
    }
    let print = Expr::Action(Action::Print(None, b'\n'));
    let expr = match expr {
        None => print,
        Some(e) if !has_action => Expr::And(Box::new(e), Box::new(print)),
        Some(e) => e,
    };
    let mut files = Vec::new();
    for n in &file_names {
        if n == "/dev/stdout" {
            files.push(None);
            continue;
        }
        match File::create(n) {
            Ok(f) => files.push(Some(BufWriter::new(f))),
            Err(e) => die(&format!("{}: {}", n, io_msg(&e))),
        }
    }
    if starts.is_empty() {
        starts.push(".".into());
    }
    let arg_max = {
        let v = unsafe { libc::sysconf(libc::_SC_ARG_MAX) };
        let v = if v <= 0 { 131072 } else { v as usize };
        let env_size: usize = env::vars_os().map(|(k, v)| k.len() + v.len() + 2 + std::mem::size_of::<usize>()).sum();
        (v.min(2 * 1024 * 1024)).saturating_sub(env_size + 4096).max(4096)
    };
    let st = State {
        out: BufWriter::with_capacity(64 * 1024, io::stdout()),
        files,
        file_names,
        execs,
        ids,
        prune: false,
        quit: false,
        status: 0,
        mounts: None,
        arg_max,
        cwd: env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
    };
    let mut w = Walker { o: &o, expr: &expr, st, start_dev: 0, ancestors: vec![] };
    for s in &starts {
        if w.st.quit {
            break;
        }
        let p = PathBuf::from(s);
        w.visit(&p, &p, 0);
    }
    w.st.flush_all_execs();
    let mut status = w.st.status;
    if let Err(e) = w.st.out.flush() {
        if e.kind() != io::ErrorKind::BrokenPipe {
            eprintln!("find: write error: {}", io_msg(&e));
        }
        status = 1;
    }
    for (k, f) in w.st.files.iter_mut().enumerate() {
        if let Some(f) = f {
            if let Err(e) = f.flush() {
                eprintln!("find: {}: {}", w.st.file_names[k], io_msg(&e));
                status = 1;
            }
        }
    }
    std::process::exit(status);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globbing() {
        assert!(fnmatch(b"*.rs", b"main.rs", false));
        assert!(fnmatch(b"*.RS", b"main.rs", true));
        assert!(fnmatch(b"[a-c]?", b"bx", false));
        assert!(!fnmatch(b"[!a-c]?", b"bx", false));
        assert!(fnmatch(b"*", b".hidden", false));
        assert!(fnmatch(b"a\\*", b"a*", false));
        assert!(fnmatch(b"[[:digit:]]*", b"1abc", false));
        assert!(fnmatch(b"./*/x", b"./a/b/x", false));
    }

    #[test]
    fn modes() {
        assert_eq!(parse_mode("644"), Some(0o644));
        assert_eq!(parse_mode("u+x"), Some(0o100));
        assert_eq!(parse_mode("a=r"), Some(0o444));
        assert_eq!(parse_mode("u=rw,go=r"), Some(0o644));
        assert_eq!(parse_mode("g+w,o-r"), Some(0o020));
    }

    #[test]
    fn numbers() {
        assert!(Num::parse("+3", "x").test(4));
        assert!(Num::parse("-3", "x").test(2));
        assert!(Num::parse("3", "x").test(3));
    }

    #[test]
    fn basenames() {
        assert_eq!(basename_bytes(Path::new("a/b/")), b"b");
        assert_eq!(basename_bytes(Path::new("/")), b"/");
        assert_eq!(basename_bytes(Path::new("x")), b"x");
    }
}
