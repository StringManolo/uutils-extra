// sed - stream editor (GNU sed compatible subset).
//
// Supports the full command set ({ } = a b c d D e F g G h H i l n N p P q Q r R s t T v w W
// x y z # :label), all address forms (N, $, /re/, \cREc, first~step, addr,+N, addr,~N,
// 0,/re/, I and M modifiers, !), hold space, -n -e -f -E/-r -i[SUF] -s -z -u -l --posix
// --sandbox --follow-symlinks. Back-references inside a regex (\1 in the pattern) are not
// supported by the regex engine; \1..\9 in replacements are.

use regex::bytes::{Regex, RegexBuilder};
use std::collections::HashMap;
use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---- Options ----------------------------------------------------------------------------

#[derive(Default)]
struct Opts {
    quiet: bool,
    extended: bool,
    in_place: Option<String>,
    separate: bool,
    null_data: bool,
    unbuffered: bool,
    line_len: usize,
    posix: bool,
    sandbox: bool,
    follow_symlinks: bool,
    debug: bool,
}

fn usage_exit(msg: &str) -> ! {
    eprintln!("sed: {}", msg);
    eprintln!("Usage: sed [OPTION]... {{script-only-if-no-other-script}} [input-file]...");
    std::process::exit(1);
}

fn help() {
    print!(
        "Usage: sed [OPTION]... {{script-only-if-no-other-script}} [input-file]...

  -n, --quiet, --silent
                 suppress automatic printing of pattern space
      --debug
                 annotate program execution (accepted, no effect)
  -e script, --expression=script
                 add the script to the commands to be executed
  -f script-file, --file=script-file
                 add the contents of script-file to the commands to be executed
  --follow-symlinks
                 follow symlinks when processing in place
  -i[SUFFIX], --in-place[=SUFFIX]
                 edit files in place (makes backup if SUFFIX supplied)
  -l N, --line-length=N
                 specify the desired line-wrap length for the `l' command
  --posix
                 disable all GNU extensions.
  -E, -r, --regexp-extended
                 use extended regular expressions in the script
                 (for portability use POSIX -E).
  -s, --separate
                 consider files as separate rather than as a single
                 continuous long stream.
      --sandbox
                 operate in sandbox mode (disable e/r/w commands).
  -u, --unbuffered
                 load minimal amounts of data from the input files and flush
                 the output buffers more often
  -z, --null-data
                 separate lines by NUL characters
      --help     display this help and exit
      --version  output version information and exit

If no -e, --expression, -f, or --file option is given, then the first
non-option argument is taken as the sed script to interpret.  All
remaining arguments are names of input files; if no input files are
specified, then the standard input is read.

Commands: {{ }} = a b c d D e F g G h H i l n N p P q Q r R s t T v w W x y z # :label
Addresses: N  $  /re/  \\cREc  first~step  addr1,addr2  addr1,+N  addr1,~N  0,/re/  addr!
s flags: g p N i I m M e w FILE.  Replacement: & \\1-\\9 \\n \\L \\U \\l \\u \\E
Note: back-references inside a regex (\\1 in the pattern) are not supported.
"
    );
}

/// Script pieces with their origin, for error messages.
struct Source {
    text: String,
    origin: String,
}

fn parse_args() -> (Opts, Vec<Source>, Vec<String>) {
    let mut o = Opts { line_len: 70, ..Default::default() };
    let mut scripts: Vec<Source> = Vec::new();
    let mut files = Vec::new();
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    let mut e_count = 0;
    let mut only_files = false;
    let read_script = |path: &str| -> String {
        let r = if path == "-" {
            let mut s = Vec::new();
            io::stdin().read_to_end(&mut s).map(|_| s)
        } else {
            fs::read(path)
        };
        match r {
            Ok(v) => {
                let mut s = String::from_utf8_lossy(&v).into_owned();
                if s.ends_with('\n') {
                    s.pop();
                }
                s
            }
            Err(e) => {
                eprintln!("sed: couldn't open file {}: {}", path, io_msg(&e));
                std::process::exit(1);
            }
        }
    };
    let longs: &[(&str, bool)] = &[
        ("quiet", false),
        ("silent", false),
        ("debug", false),
        ("expression", true),
        ("file", true),
        ("follow-symlinks", false),
        ("in-place", false),
        ("line-length", true),
        ("posix", false),
        ("regexp-extended", false),
        ("separate", false),
        ("sandbox", false),
        ("unbuffered", false),
        ("null-data", false),
        ("zero-terminated", false),
        ("binary", false),
        ("help", false),
        ("version", false),
    ];
    while i < args.len() {
        let a = args[i].clone();
        i += 1;
        if only_files || a == "-" || !a.starts_with('-') {
            files.push(a);
            continue;
        }
        if a == "--" {
            only_files = true;
            continue;
        }
        if let Some(l) = a.strip_prefix("--") {
            let (name, inline) = match l.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (l, None),
            };
            let cands: Vec<&(&str, bool)> = match longs.iter().find(|(n, _)| *n == name) {
                Some(x) => vec![x],
                None => longs.iter().filter(|(n, _)| n.starts_with(name)).collect(),
            };
            if cands.len() != 1 {
                usage_exit(&format!(
                    "{} option '--{}'",
                    if cands.is_empty() { "unknown" } else { "ambiguous" },
                    name
                ));
            }
            let (name, needs) = *cands[0];
            let mut val = inline.clone();
            if needs && val.is_none() {
                if i >= args.len() {
                    usage_exit(&format!("option '--{}' requires an argument", name));
                }
                val = Some(args[i].clone());
                i += 1;
            }
            let v = val.unwrap_or_default();
            match name {
                "quiet" | "silent" => o.quiet = true,
                "debug" => o.debug = true,
                "expression" => {
                    e_count += 1;
                    scripts.push(Source { text: v, origin: format!("-e expression #{}", e_count) });
                }
                "file" => {
                    let t = read_script(&v);
                    scripts.push(Source { text: t, origin: format!("file {}", v) });
                }
                "follow-symlinks" => o.follow_symlinks = true,
                "in-place" => o.in_place = Some(inline.unwrap_or_default()),
                "line-length" => {
                    o.line_len = v.parse().unwrap_or_else(|_| usage_exit(&format!("invalid line length: {}", v)))
                }
                "posix" => o.posix = true,
                "regexp-extended" => o.extended = true,
                "separate" => o.separate = true,
                "sandbox" => o.sandbox = true,
                "unbuffered" => o.unbuffered = true,
                "null-data" | "zero-terminated" => o.null_data = true,
                "binary" => {}
                "help" => {
                    help();
                    std::process::exit(0);
                }
                "version" => {
                    println!("sed (uutils-extra) {}", VERSION);
                    std::process::exit(0);
                }
                _ => unreachable!(),
            }
            continue;
        }
        let chars: Vec<char> = a[1..].chars().collect();
        let mut j = 0;
        while j < chars.len() {
            let c = chars[j];
            j += 1;
            match c {
                'n' => o.quiet = true,
                'E' | 'r' => o.extended = true,
                's' => o.separate = true,
                'z' => o.null_data = true,
                'u' => o.unbuffered = true,
                'b' => {}
                'i' => {
                    let rest: String = chars[j..].iter().collect();
                    o.in_place = Some(rest);
                    j = chars.len();
                }
                'e' | 'f' | 'l' => {
                    let rest: String = chars[j..].iter().collect();
                    j = chars.len();
                    let v = if !rest.is_empty() {
                        rest
                    } else if i < args.len() {
                        i += 1;
                        args[i - 1].clone()
                    } else {
                        usage_exit(&format!("option requires an argument -- '{}'", c));
                    };
                    match c {
                        'e' => {
                            e_count += 1;
                            scripts.push(Source { text: v, origin: format!("-e expression #{}", e_count) });
                        }
                        'f' => {
                            let t = read_script(&v);
                            scripts.push(Source { text: t, origin: format!("file {}", v) });
                        }
                        _ => {
                            o.line_len =
                                v.parse().unwrap_or_else(|_| usage_exit(&format!("invalid line length: {}", v)))
                        }
                    }
                }
                'h' => {
                    help();
                    std::process::exit(0);
                }
                'V' => {
                    println!("sed (uutils-extra) {}", VERSION);
                    std::process::exit(0);
                }
                _ => usage_exit(&format!("invalid option -- '{}'", c)),
            }
        }
    }
    if scripts.is_empty() {
        if files.is_empty() {
            usage_exit("no script specified");
        }
        let s = files.remove(0);
        scripts.push(Source { text: s, origin: "-e expression #1".into() });
    }
    if o.in_place.is_some() {
        o.separate = true;
    }
    (o, scripts, files)
}

fn io_msg(e: &io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

// ---- Script representation --------------------------------------------------------------

#[derive(Clone)]
enum Addr {
    Line(u64),
    Last,
    Re(Option<Matcher>), // None = last regex used
    Step(u64, u64),
    Zero,
}

#[derive(Clone)]
enum Addr2 {
    Line(u64),
    Last,
    Re(Option<Matcher>),
    Plus(u64),
    Mult(u64),
}

#[derive(Clone)]
enum Piece {
    Lit(Vec<u8>),
    Group(usize),
    Upper,
    Lower,
    OneUpper,
    OneLower,
    EndCase,
}

#[derive(Clone)]
struct Subst {
    re: Option<Matcher>,
    rep: Vec<Piece>,
    global: bool,
    nth: usize,
    print: usize,
    eval: bool,
    wfile: Option<usize>,
}

#[derive(Clone)]
enum Kind {
    Block(usize), // index of matching '}'
    EndBlock,
    Eq,
    Append(Vec<u8>),
    Insert(Vec<u8>),
    Change(Vec<u8>),
    Branch(Option<String>, usize),
    BranchT(Option<String>, usize),
    BranchNotT(Option<String>, usize),
    Label,
    Delete,
    DeleteFirst,
    Exec(Option<String>),
    FileName,
    Get,
    GetAppend,
    Hold,
    HoldAppend,
    List(Option<usize>),
    Next,
    NextAppend,
    Print,
    PrintFirst,
    Quit(i32),
    QuitSilent(i32),
    ReadFile(String),
    ReadLine(String),
    Sub(Box<Subst>),
    Version,
    Write(usize),
    WriteFirst(usize),
    Exchange,
    Translate(Vec<(char, char)>),
    Zap,
    Comment,
}

#[derive(Clone)]
struct Cmd {
    a1: Option<Addr>,
    a2: Option<Addr2>,
    neg: bool,
    kind: Kind,
    // runtime range state
    active: bool,
    end_line: u64,
}

struct Script {
    cmds: Vec<Cmd>,
    wfiles: Vec<String>,
    quiet_hint: bool,
}

// ---- Parser -----------------------------------------------------------------------------

struct Parser<'a> {
    s: Vec<char>,
    pos: usize,
    o: &'a Opts,
    sources: Vec<(usize, String)>,
    wfiles: Vec<String>,
    labels: HashMap<String, usize>,
}

impl<'a> Parser<'a> {
    fn err(&self, msg: &str) -> ! {
        let mut origin = "-e expression #1".to_string();
        let mut start = 0;
        for (off, name) in &self.sources {
            if *off <= self.pos {
                origin = name.clone();
                start = *off;
            }
        }
        eprintln!("sed: {}, char {}: {}", origin, self.pos.saturating_sub(start), msg);
        std::process::exit(1);
    }

    fn peek(&self) -> Option<char> {
        self.s.get(self.pos).copied()
    }

    fn next(&mut self) -> Option<char> {
        let c = self.s.get(self.pos).copied();
        if c.is_some() {
            self.pos += 1;
        }
        c
    }

    fn skip_ws(&mut self) {
        while matches!(self.peek(), Some(c) if c == ' ' || c == '\t') {
            self.pos += 1;
        }
    }

    fn skip_ws_nl(&mut self) {
        while matches!(self.peek(), Some(c) if c.is_whitespace() || c == ';') {
            self.pos += 1;
        }
    }

    fn number(&mut self) -> Option<u64> {
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c.is_ascii_digit()) {
            self.pos += 1;
        }
        if start == self.pos {
            return None;
        }
        let s: String = self.s[start..self.pos].iter().collect();
        Some(s.parse().unwrap_or_else(|_| self.err("number too large")))
    }

    /// Reads text up to an unescaped `delim`. `\delim` becomes delim, `\n` a newline;
    /// other escapes are kept for the regex/replacement translators.
    fn delimited(&mut self, delim: char, what: &str) -> String {
        let mut out = String::new();
        loop {
            let Some(c) = self.next() else {
                self.err(&format!("unterminated `{}' command", what.trim_end_matches("-rep")));
            };
            if c == delim {
                return out;
            }
            if c == '\\' {
                let Some(n) = self.next() else {
                    self.err(&format!("unterminated `{}' command", what.trim_end_matches("-rep")));
                };
                if n == delim {
                    out.push(delim);
                } else if n == '\n' {
                    out.push('\n');
                } else {
                    out.push('\\');
                    out.push(n);
                }
            } else if c == '\n' && what != "s-rep" {
                self.err(&format!("unterminated `{}' command", what.trim_end_matches("-rep")));
            } else {
                out.push(c);
            }
        }
    }

    fn regex(&mut self, pat: &str, icase: bool, multi: bool) -> Option<Matcher> {
        if pat.is_empty() {
            return None;
        }
        match compile(pat, self.o.extended, icase, multi) {
            Ok(r) => Some(r),
            Err(e) => self.err(&e),
        }
    }

    fn addr_regex(&mut self, delim: char) -> Option<Matcher> {
        let pat = self.delimited(delim, "address regex");
        let mut icase = false;
        let mut multi = false;
        loop {
            match self.peek() {
                Some('I') => icase = true,
                Some('M') => multi = true,
                _ => break,
            }
            self.pos += 1;
        }
        self.regex(&pat, icase, multi)
    }

    fn addr1(&mut self) -> Option<Addr> {
        match self.peek()? {
            '$' => {
                self.pos += 1;
                Some(Addr::Last)
            }
            '/' => {
                self.pos += 1;
                Some(Addr::Re(self.addr_regex('/')))
            }
            '\\' => {
                self.pos += 1;
                let d = self.next().unwrap_or_else(|| self.err("unexpected end of script"));
                Some(Addr::Re(self.addr_regex(d)))
            }
            c if c.is_ascii_digit() => {
                let n = self.number().unwrap();
                if self.peek() == Some('~') {
                    self.pos += 1;
                    let step = self.number().unwrap_or(0);
                    return Some(Addr::Step(n, step));
                }
                Some(if n == 0 { Addr::Zero } else { Addr::Line(n) })
            }
            _ => None,
        }
    }

    fn addr2(&mut self) -> Addr2 {
        self.skip_ws();
        match self.peek() {
            Some('$') => {
                self.pos += 1;
                Addr2::Last
            }
            Some('/') => {
                self.pos += 1;
                Addr2::Re(self.addr_regex('/'))
            }
            Some('\\') => {
                self.pos += 1;
                let d = self.next().unwrap_or_else(|| self.err("unexpected end of script"));
                Addr2::Re(self.addr_regex(d))
            }
            Some('+') => {
                self.pos += 1;
                Addr2::Plus(self.number().unwrap_or_else(|| self.err("expected number after +")))
            }
            Some('~') => {
                self.pos += 1;
                Addr2::Mult(self.number().unwrap_or_else(|| self.err("expected number after ~")))
            }
            Some(c) if c.is_ascii_digit() => Addr2::Line(self.number().unwrap()),
            _ => self.err("unexpected `,'"),
        }
    }

    /// Text argument of a, i, c (both the classic `a\` and GNU one-line forms).
    fn text(&mut self) -> Vec<u8> {
        self.skip_ws();
        let mut out = String::new();
        if self.peek() == Some('\\') {
            self.pos += 1;
            self.skip_ws();
            if self.peek() == Some('\n') {
                self.pos += 1;
            }
        } else if self.o.posix {
            self.err("expected \\ after `a', `c' or `i'");
        }
        loop {
            match self.next() {
                None => break,
                Some('\n') => break,
                Some('\\') => match self.next() {
                    None => break,
                    Some(c) => out.push(c),
                },
                Some(c) => out.push(c),
            }
        }
        let mut v = out.into_bytes();
        v.push(b'\n');
        v
    }

    fn label(&mut self) -> Option<String> {
        self.skip_ws();
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c != '\n' && c != ';') {
            self.pos += 1;
        }
        let l: String = self.s[start..self.pos].iter().collect();
        let l = l.trim().to_string();
        if l.is_empty() {
            None
        } else {
            Some(l)
        }
    }

    fn filename(&mut self) -> String {
        self.skip_ws();
        let start = self.pos;
        while matches!(self.peek(), Some(c) if c != '\n') {
            self.pos += 1;
        }
        self.s[start..self.pos].iter().collect()
    }

    fn wfile(&mut self, name: String) -> usize {
        if self.o.sandbox {
            self.err("e/r/w commands disabled in sandbox mode");
        }
        if name.is_empty() {
            self.err("missing filename in r/R/w/W commands");
        }
        if let Some(i) = self.wfiles.iter().position(|w| *w == name) {
            return i;
        }
        self.wfiles.push(name);
        self.wfiles.len() - 1
    }

    fn end_of_cmd(&mut self) {
        self.skip_ws();
        match self.peek() {
            None | Some(';') | Some('\n') | Some('}') | Some('#') => {}
            Some(c) => self.err(&format!("extra characters after command ({})", c)),
        }
    }

    fn parse(&mut self) -> Script {
        let mut cmds: Vec<Cmd> = Vec::new();
        let mut blocks: Vec<usize> = Vec::new();
        let mut quiet_hint = false;
        if self.s.len() >= 2 && self.s[0] == '#' && self.s[1] == 'n' && matches!(self.s.get(2), None | Some('\n')) {
            quiet_hint = true;
        }
        loop {
            self.skip_ws_nl();
            if self.peek().is_none() {
                break;
            }
            if self.peek() == Some('#') {
                while matches!(self.peek(), Some(c) if c != '\n') {
                    self.pos += 1;
                }
                continue;
            }
            let a1 = self.addr1();
            let mut a2 = None;
            if a1.is_some() {
                self.skip_ws();
                if self.peek() == Some(',') {
                    self.pos += 1;
                    a2 = Some(self.addr2());
                }
            }
            if matches!(a1, Some(Addr::Zero)) && !matches!(a2, Some(Addr2::Re(_))) {
                self.err("invalid usage of line address 0");
            }
            self.skip_ws();
            let mut neg = false;
            while self.peek() == Some('!') {
                neg = true;
                self.pos += 1;
                self.skip_ws();
            }
            let Some(c) = self.next() else {
                self.err("missing command");
            };
            let no_addr = |p: &Self, ok: bool| {
                if !ok {
                    p.err(&format!("{} doesn't want any addresses", c));
                }
            };
            let kind = match c {
                '{' => {
                    blocks.push(cmds.len());
                    Kind::Block(0)
                }
                '}' => {
                    no_addr(self, a1.is_none());
                    let Some(open) = blocks.pop() else {
                        self.err("unexpected `}'");
                    };
                    let idx = cmds.len();
                    if let Kind::Block(ref mut e) = cmds[open].kind {
                        *e = idx;
                    }
                    self.end_of_cmd();
                    Kind::EndBlock
                }
                '=' => {
                    self.end_of_cmd();
                    Kind::Eq
                }
                'a' => Kind::Append(self.text()),
                'i' => Kind::Insert(self.text()),
                'c' => Kind::Change(self.text()),
                'b' => Kind::Branch(self.label(), 0),
                't' => Kind::BranchT(self.label(), 0),
                'T' => Kind::BranchNotT(self.label(), 0),
                ':' => {
                    no_addr(self, a1.is_none());
                    let l = self.label().unwrap_or_else(|| self.err("\":\" lacks a label"));
                    cmds.push(Cmd { a1: None, a2: None, neg: false, kind: Kind::Label, active: false, end_line: 0 });
                    self.labels_push(l, cmds.len() - 1);
                    continue;
                }
                'd' => {
                    self.end_of_cmd();
                    Kind::Delete
                }
                'D' => {
                    self.end_of_cmd();
                    Kind::DeleteFirst
                }
                'e' => {
                    if self.o.sandbox {
                        self.err("e/r/w commands disabled in sandbox mode");
                    }
                    let f = self.filename();
                    Kind::Exec(if f.trim().is_empty() { None } else { Some(f) })
                }
                'F' => {
                    self.end_of_cmd();
                    Kind::FileName
                }
                'g' => {
                    self.end_of_cmd();
                    Kind::Get
                }
                'G' => {
                    self.end_of_cmd();
                    Kind::GetAppend
                }
                'h' => {
                    self.end_of_cmd();
                    Kind::Hold
                }
                'H' => {
                    self.end_of_cmd();
                    Kind::HoldAppend
                }
                'l' => {
                    self.skip_ws();
                    let n = self.number().map(|n| n as usize);
                    self.end_of_cmd();
                    Kind::List(n)
                }
                'n' => {
                    self.end_of_cmd();
                    Kind::Next
                }
                'N' => {
                    self.end_of_cmd();
                    Kind::NextAppend
                }
                'p' => {
                    self.end_of_cmd();
                    Kind::Print
                }
                'P' => {
                    self.end_of_cmd();
                    Kind::PrintFirst
                }
                'q' | 'Q' => {
                    if a2.is_some() {
                        self.err(&format!("command only uses one address"));
                    }
                    self.skip_ws();
                    let n = self.number().unwrap_or(0) as i32;
                    self.end_of_cmd();
                    if c == 'q' {
                        Kind::Quit(n)
                    } else {
                        Kind::QuitSilent(n)
                    }
                }
                'r' | 'R' => {
                    if self.o.sandbox {
                        self.err("e/r/w commands disabled in sandbox mode");
                    }
                    let f = self.filename();
                    if f.is_empty() {
                        self.err("missing filename in r/R/w/W commands");
                    }
                    if c == 'r' {
                        Kind::ReadFile(f)
                    } else {
                        Kind::ReadLine(f)
                    }
                }
                's' => Kind::Sub(Box::new(self.subst())),
                'v' => {
                    self.label();
                    Kind::Version
                }
                'w' | 'W' => {
                    let f = self.filename();
                    let idx = self.wfile(f);
                    if c == 'w' {
                        Kind::Write(idx)
                    } else {
                        Kind::WriteFirst(idx)
                    }
                }
                'x' => {
                    self.end_of_cmd();
                    Kind::Exchange
                }
                'y' => {
                    let d = self.next().unwrap_or_else(|| self.err("unterminated `y' command"));
                    let a = unescape_y(&self.delimited(d, "y"));
                    let b = unescape_y(&self.delimited(d, "y"));
                    if a.chars().count() != b.chars().count() {
                        self.err("strings for `y' command are different lengths");
                    }
                    self.end_of_cmd();
                    Kind::Translate(a.chars().zip(b.chars()).collect())
                }
                'z' => {
                    self.end_of_cmd();
                    Kind::Zap
                }
                '#' => {
                    while matches!(self.peek(), Some(c) if c != '\n') {
                        self.pos += 1;
                    }
                    Kind::Comment
                }
                _ => self.err(&format!("unknown command: `{}'", c)),
            };
            cmds.push(Cmd { a1, a2, neg, kind, active: false, end_line: 0 });
        }
        if !blocks.is_empty() {
            self.err("unmatched `{'");
        }
        // resolve branch targets
        let labels = std::mem::take(&mut self.labels);
        let n = cmds.len();
        for c in cmds.iter_mut() {
            match &mut c.kind {
                Kind::Branch(l, t) | Kind::BranchT(l, t) | Kind::BranchNotT(l, t) => {
                    *t = match l {
                        None => n,
                        Some(name) => match labels.get(name) {
                            Some(&i) => i,
                            None => {
                                eprintln!("sed: can't find label for jump to `{}'", name);
                                std::process::exit(1);
                            }
                        },
                    }
                }
                _ => {}
            }
        }
        Script { cmds, wfiles: std::mem::take(&mut self.wfiles), quiet_hint }
    }

    fn subst(&mut self) -> Subst {
        let d = self.next().unwrap_or_else(|| self.err("unterminated `s' command"));
        if d == '\n' || d == '\\' {
            self.err("unterminated `s' command");
        }
        let pat = self.delimited(d, "s");
        let rep_src = self.delimited(d, "s-rep");
        let mut s = Subst { re: None, rep: vec![], global: false, nth: 1, print: 0, eval: false, wfile: None };
        let mut icase = false;
        let mut multi = false;
        let mut nth_seen = false;
        loop {
            match self.peek() {
                Some('g') => s.global = true,
                Some('p') => s.print += 1,
                Some('i') | Some('I') => icase = true,
                Some('m') | Some('M') => multi = true,
                Some('e') => {
                    if self.o.sandbox {
                        self.err("e/r/w commands disabled in sandbox mode");
                    }
                    s.eval = true
                }
                Some(c) if c.is_ascii_digit() => {
                    if nth_seen {
                        self.err("multiple number options to `s' command");
                    }
                    let n = self.number().unwrap();
                    if n == 0 {
                        self.err("number option to `s' command may not be zero");
                    }
                    s.nth = n as usize;
                    nth_seen = true;
                    continue;
                }
                Some('w') => {
                    self.pos += 1;
                    let f = self.filename();
                    s.wfile = Some(self.wfile(f));
                    break;
                }
                _ => break,
            }
            self.pos += 1;
        }
        self.end_of_cmd();
        s.re = self.regex(&pat, icase, multi);
        s.rep = parse_replacement(&rep_src);
        s
    }
}

impl<'a> Parser<'a> {
    fn labels_push(&mut self, l: String, idx: usize) {
        if self.labels.contains_key(&l) {
            self.err(&format!("duplicate label `{}'", l));
        }
        self.labels.insert(l, idx);
    }
}

fn unescape_y(s: &str) -> String {
    let mut out = String::new();
    let mut it = s.chars();
    while let Some(c) = it.next() {
        if c == '\\' {
            match it.next() {
                Some('n') => out.push('\n'),
                Some('t') => out.push('\t'),
                Some('\\') => out.push('\\'),
                Some(o) => {
                    out.push('\\');
                    out.push(o)
                }
                None => out.push('\\'),
            }
        } else {
            out.push(c);
        }
    }
    out
}

fn escape_char(n: char, it: &mut std::iter::Peekable<std::str::Chars>) -> Option<String> {
    let radix_val = |it: &mut std::iter::Peekable<std::str::Chars>, radix: u32, max: usize| -> Option<u32> {
        let mut v = 0u32;
        let mut cnt = 0;
        while cnt < max {
            match it.peek().and_then(|c| c.to_digit(radix)) {
                Some(d) => {
                    v = v * radix + d;
                    it.next();
                    cnt += 1;
                }
                None => break,
            }
        }
        if cnt == 0 {
            None
        } else {
            Some(v)
        }
    };
    let c = match n {
        'a' => '\x07',
        'f' => '\x0c',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\x0b',
        'c' => {
            let x = it.next()?;
            ((x.to_ascii_uppercase() as u8) ^ 0x40) as char
        }
        'd' => char::from_u32(radix_val(it, 10, 3)?)?,
        'o' => char::from_u32(radix_val(it, 8, 3)?)?,
        'x' => char::from_u32(radix_val(it, 16, 2)?)?,
        _ => return None,
    };
    Some(c.to_string())
}

fn parse_replacement(s: &str) -> Vec<Piece> {
    let mut out: Vec<Piece> = Vec::new();
    let mut lit = String::new();
    let mut it = s.chars().peekable();
    let flush = |lit: &mut String, out: &mut Vec<Piece>| {
        if !lit.is_empty() {
            out.push(Piece::Lit(std::mem::take(lit).into_bytes()));
        }
    };
    while let Some(c) = it.next() {
        match c {
            '&' => {
                flush(&mut lit, &mut out);
                out.push(Piece::Group(0));
            }
            '\\' => match it.next() {
                Some(d @ '0'..='9') => {
                    flush(&mut lit, &mut out);
                    out.push(Piece::Group(d as usize - '0' as usize));
                }
                Some('L') => {
                    flush(&mut lit, &mut out);
                    out.push(Piece::Lower)
                }
                Some('U') => {
                    flush(&mut lit, &mut out);
                    out.push(Piece::Upper)
                }
                Some('l') => {
                    flush(&mut lit, &mut out);
                    out.push(Piece::OneLower)
                }
                Some('u') => {
                    flush(&mut lit, &mut out);
                    out.push(Piece::OneUpper)
                }
                Some('E') => {
                    flush(&mut lit, &mut out);
                    out.push(Piece::EndCase)
                }
                Some('\n') => lit.push('\n'),
                Some(n) => match escape_char(n, &mut it) {
                    Some(e) => lit.push_str(&e),
                    None => lit.push(n),
                },
                None => lit.push('\\'),
            },
            _ => lit.push(c),
        }
    }
    flush(&mut lit, &mut out);
    out
}

// ---- Regex translation (POSIX BRE/ERE with GNU extensions -> regex crate) ---------------

fn push_literal(out: &mut String, c: char) {
    if matches!(
        c,
        '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$' | '#' | '&' | '-' | '~'
    ) {
        out.push('\\');
    }
    out.push(c);
}

fn translate_bracket(chars: &[char], mut i: usize, out: &mut String) -> Result<usize, String> {
    out.push('[');
    i += 1;
    if i < chars.len() && chars[i] == '^' {
        out.push('^');
        i += 1;
    }
    let mut first = true;
    while i < chars.len() {
        let c = chars[i];
        if c == ']' && !first {
            out.push(']');
            return Ok(i + 1);
        }
        first = false;
        if c == '[' && i + 1 < chars.len() && matches!(chars[i + 1], ':' | '=' | '.') {
            let kind = chars[i + 1];
            let mut k = i + 2;
            while k + 1 < chars.len() && !(chars[k] == kind && chars[k + 1] == ']') {
                k += 1;
            }
            if k + 1 >= chars.len() {
                return Err("unterminated address regex".into());
            }
            let inner: String = chars[i + 2..k].iter().collect();
            if kind == ':' {
                out.push_str(&format!("[:{}:]", inner));
            } else {
                for ch in inner.chars() {
                    out.push('\\');
                    out.push(ch);
                }
            }
            i = k + 2;
            continue;
        }
        if c == '\\' && i + 1 < chars.len() && matches!(chars[i + 1], 'n' | 't' | ']' | '\\') {
            // GNU sed: \n and \t are recognized inside brackets
            match chars[i + 1] {
                'n' => out.push_str("\\n"),
                't' => out.push_str("\\t"),
                ']' => out.push_str("\\\\\\]"),
                _ => out.push_str("\\\\"),
            }
            if chars[i + 1] == ']' {
                // "[\]" : backslash is literal and ']' closes; undo the escape above
                out.truncate(out.len() - 3);
                out.push_str("\\\\");
                i += 1;
                continue;
            }
            i += 2;
            continue;
        }
        if c == '-' {
            let last = i + 1 < chars.len() && chars[i + 1] == ']';
            if last || out.ends_with('[') || out.ends_with("[^") {
                out.push_str("\\-");
            } else {
                out.push('-');
            }
            i += 1;
            continue;
        }
        if matches!(c, '\\' | '[' | '&' | '~' | ']' | '^') {
            out.push('\\');
        }
        out.push(c);
        i += 1;
    }
    Err("unterminated address regex".into())
}

fn valid_interval(chars: &[char], i: usize, basic: bool) -> Option<usize> {
    let mut k = i;
    let mut seen = false;
    while k < chars.len() && chars[k].is_ascii_digit() {
        k += 1;
        seen = true;
    }
    if k < chars.len() && chars[k] == ',' {
        k += 1;
        while k < chars.len() && chars[k].is_ascii_digit() {
            k += 1;
        }
    }
    if !seen && !(i < chars.len() && chars[i] == ',') {
        return None;
    }
    if basic {
        if k + 1 < chars.len() && chars[k] == '\\' && chars[k + 1] == '}' {
            return Some(k + 2);
        }
    } else if k < chars.len() && chars[k] == '}' {
        return Some(k + 1);
    }
    None
}

fn translate(p: &str, basic: bool) -> Result<String, String> {
    let chars: Vec<char> = p.chars().collect();
    let mut out = String::with_capacity(p.len() + 8);
    let mut i = 0;
    let mut at_start = true;
    while i < chars.len() {
        let c = chars[i];
        let start_here = at_start;
        at_start = false;
        match c {
            '\\' => {
                i += 1;
                let Some(&n) = chars.get(i) else {
                    return Err("trailing backslash (\\)".into());
                };
                i += 1;
                match n {
                    '(' if basic => {
                        out.push('(');
                        at_start = true;
                    }
                    ')' if basic => out.push(')'),
                    '|' if basic => {
                        out.push('|');
                        at_start = true;
                    }
                    '{' if basic => {
                        if start_here {
                            out.push_str("\\{");
                        } else if let Some(end) = valid_interval(&chars, i, true) {
                            let inner: String = chars[i..end - 2].iter().collect();
                            out.push('{');
                            out.push_str(&inner);
                            out.push('}');
                            i = end;
                        } else {
                            return Err("Unmatched \\{".into());
                        }
                    }
                    '}' if basic => out.push_str("\\}"),
                    '+' | '?' if basic => {
                        if start_here {
                            push_literal(&mut out, n);
                        } else {
                            out.push(n);
                        }
                    }
                    '<' => out.push_str("\\b{start}"),
                    '>' => out.push_str("\\b{end}"),
                    '`' => out.push_str("\\A"),
                    '\'' => out.push_str("\\z"),
                    'w' | 'W' | 's' | 'S' | 'b' | 'B' => {
                        out.push('\\');
                        out.push(n);
                    }
                    '1'..='9' => {
                        out.push('\\');
                        out.push(n);
                    }
                    _ => {
                        let rest: String = chars[i..].iter().collect();
                        let mut it = rest.chars().peekable();
                        let before = it.clone().count();
                        match escape_char(n, &mut it) {
                            Some(e) => {
                                i += before - it.count();
                                for ch in e.chars() {
                                    push_literal(&mut out, ch);
                                }
                            }
                            None => push_literal(&mut out, n),
                        }
                    }
                }
            }
            '[' => i = translate_bracket(&chars, i, &mut out)?,
            '*' => {
                out.push_str(if start_here { "\\*" } else { "*" });
                i += 1;
            }
            '^' => {
                if basic && !start_here {
                    out.push_str("\\^");
                } else {
                    out.push('^');
                    at_start = true;
                }
                i += 1;
            }
            '$' => {
                let at_end = i + 1 == chars.len()
                    || (basic && chars.get(i + 1) == Some(&'\\') && matches!(chars.get(i + 2), Some(')') | Some('|')))
                    || (!basic && matches!(chars.get(i + 1), Some(')') | Some('|')));
                out.push_str(if basic && !at_end { "\\$" } else { "$" });
                i += 1;
            }
            '+' | '?' | '|' | '(' | ')' | '}' if basic => {
                push_literal(&mut out, c);
                i += 1;
            }
            '{' if basic => {
                out.push_str("\\{");
                i += 1;
            }
            '(' | '|' => {
                out.push(c);
                at_start = true;
                i += 1;
            }
            '+' | '?' if start_here => {
                push_literal(&mut out, c);
                i += 1;
            }
            '{' => {
                if !start_here {
                    if let Some(end) = valid_interval(&chars, i + 1, false) {
                        let inner: String = chars[i + 1..end].iter().collect();
                        out.push('{');
                        out.push_str(&inner);
                        i = end;
                        continue;
                    }
                }
                out.push_str("\\{");
                i += 1;
            }
            '}' => {
                out.push_str("\\}");
                i += 1;
            }
            '#' => {
                out.push_str("\\#");
                i += 1;
            }
            _ => {
                out.push(c);
                i += 1;
            }
        }
    }
    Ok(out)
}

fn has_backref(t: &str) -> bool {
    let b = t.as_bytes();
    let mut i = 0;
    let mut in_class = false;
    while i < b.len() {
        match b[i] {
            b'\\' => {
                if !in_class && i + 1 < b.len() && (b'1'..=b'9').contains(&b[i + 1]) {
                    return true;
                }
                i += 2;
                continue;
            }
            b'[' if !in_class => in_class = true,
            b']' if in_class => in_class = false,
            _ => {}
        }
        i += 1;
    }
    false
}

#[derive(Clone)]
enum Matcher {
    Re(Regex),
    Bt(bt::Bt),
}

type Caps = Vec<Option<(usize, usize)>>;

impl Matcher {
    fn is_match(&self, s: &[u8]) -> bool {
        match self {
            Matcher::Re(r) => r.is_match(s),
            Matcher::Bt(b) => b.find_at(s, 0).is_some(),
        }
    }
    fn captures_at(&self, s: &[u8], at: usize) -> Option<Caps> {
        match self {
            Matcher::Re(r) => r.captures_at(s, at).map(|c| (0..c.len()).map(|g| c.get(g).map(|m| (m.start(), m.end()))).collect()),
            Matcher::Bt(b) => b.find_at(s, at),
        }
    }
}

fn compile(p: &str, ext: bool, icase: bool, multi: bool) -> Result<Matcher, String> {
    let t = translate(p, !ext)?;
    if has_backref(&t) {
        return bt::Bt::new(&t, icase, multi, true).map(Matcher::Bt);
    }
    RegexBuilder::new(&t)
        .case_insensitive(icase)
        .multi_line(multi)
        .dot_matches_new_line(true)
        .size_limit(1 << 28)
        .build()
        .map_err(|e| {
            let m = e.to_string();
            m.lines().last().unwrap_or(&m).trim().trim_start_matches("error: ").to_string()
        })
        .map(Matcher::Re)
}

// ---- Backtracking matcher, used only for patterns with back-references ------------------
//
// The regex crate has no back-references, so patterns that contain \1..\9 are compiled by
// this small engine instead. It takes the already-translated (regex-crate style) pattern.

mod bt {
    use regex::bytes::Regex as ByteRegex;

    #[derive(Clone, Debug)]
    enum Node {
        Lit(char),
        Any,
        Class(usize),
        Assert(u8), // b'^' b'$' b'b' b'B' b'<' b'>' b'A' b'z'
        Group(Box<Node>, Option<usize>),
        Backref(usize),
        Cat(Vec<Node>),
        Alt(Vec<Node>),
        Rep(Box<Node>, u32, Option<u32>, bool),
    }

    #[derive(Clone, Debug)]
    enum Inst {
        Lit(char),
        Any,
        Class(usize),
        Assert(u8),
        Save(usize),
        Split(usize, usize),
        Jmp(usize),
        Backref(usize),
        RepStart(usize),
        RepCheck(usize),
        Match,
    }

    #[derive(Clone)]
    pub struct Bt {
        prog: Vec<Inst>,
        classes: Vec<ByteRegex>,
        ngroups: usize,
        nregs: usize,
        icase: bool,
        multi: bool,
        dotall: bool,
    }

    struct P<'a> {
        s: &'a [char],
        i: usize,
        classes: Vec<String>,
        ngroups: usize,
    }

    impl<'a> P<'a> {
        fn alt(&mut self) -> Result<Node, String> {
            let mut alts = vec![self.cat()?];
            while self.i < self.s.len() && self.s[self.i] == '|' {
                self.i += 1;
                alts.push(self.cat()?);
            }
            Ok(if alts.len() == 1 { alts.pop().unwrap() } else { Node::Alt(alts) })
        }
        fn cat(&mut self) -> Result<Node, String> {
            let mut v = Vec::new();
            while self.i < self.s.len() && self.s[self.i] != '|' && self.s[self.i] != ')' {
                let atom = self.atom()?;
                v.push(self.postfix(atom)?);
            }
            Ok(Node::Cat(v))
        }
        fn postfix(&mut self, mut a: Node) -> Result<Node, String> {
            loop {
                let Some(&c) = self.s.get(self.i) else { return Ok(a) };
                let (min, max) = match c {
                    '*' => (0, None),
                    '+' => (1, None),
                    '?' => (0, Some(1)),
                    '{' => {
                        let start = self.i + 1;
                        let mut k = start;
                        while k < self.s.len() && self.s[k] != '}' {
                            k += 1;
                        }
                        let body: String = self.s[start..k].iter().collect();
                        let (lo, hi) = match body.split_once(',') {
                            Some((l, h)) => (
                                l.parse().unwrap_or(0),
                                if h.is_empty() { None } else { Some(h.parse().map_err(|_| "bad interval")?) },
                            ),
                            None => {
                                let n: u32 = body.parse().map_err(|_| "bad interval")?;
                                (n, Some(n))
                            }
                        };
                        self.i = k;
                        (lo, hi)
                    }
                    _ => return Ok(a),
                };
                self.i += 1;
                let mut greedy = true;
                if self.s.get(self.i) == Some(&'?') {
                    greedy = false;
                    self.i += 1;
                }
                a = Node::Rep(Box::new(a), min, max, greedy);
            }
        }
        fn class(&mut self, src: String) -> Node {
            self.classes.push(src);
            Node::Class(self.classes.len() - 1)
        }
        fn atom(&mut self) -> Result<Node, String> {
            let c = self.s[self.i];
            self.i += 1;
            Ok(match c {
                '.' => Node::Any,
                '^' => Node::Assert(b'^'),
                '$' => Node::Assert(b'$'),
                '(' => {
                    let mut cap = true;
                    if self.s.get(self.i) == Some(&'?') && self.s.get(self.i + 1) == Some(&':') {
                        self.i += 2;
                        cap = false;
                    }
                    let idx = if cap {
                        self.ngroups += 1;
                        Some(self.ngroups)
                    } else {
                        None
                    };
                    let inner = self.alt()?;
                    if self.s.get(self.i) != Some(&')') {
                        return Err("Unmatched ( or \\(".into());
                    }
                    self.i += 1;
                    Node::Group(Box::new(inner), idx)
                }
                '[' => {
                    let start = self.i - 1;
                    let mut k = self.i;
                    if self.s.get(k) == Some(&'^') {
                        k += 1;
                    }
                    let mut first = true;
                    while k < self.s.len() {
                        match self.s[k] {
                            '\\' => k += 2,
                            '[' if self.s.get(k + 1) == Some(&':') => {
                                while k + 1 < self.s.len() && !(self.s[k] == ':' && self.s[k + 1] == ']') {
                                    k += 1;
                                }
                                k += 2;
                            }
                            ']' if !first => break,
                            _ => k += 1,
                        }
                        first = false;
                    }
                    if k >= self.s.len() {
                        return Err("Unmatched [".into());
                    }
                    self.i = k + 1;
                    let src: String = self.s[start..=k].iter().collect();
                    self.class(src)
                }
                '\\' => {
                    let n = *self.s.get(self.i).ok_or("trailing backslash")?;
                    self.i += 1;
                    match n {
                        '1'..='9' => Node::Backref(n as usize - '0' as usize),
                        'b' if self.s.get(self.i) == Some(&'{') => {
                            let rest: String = self.s[self.i..].iter().take(7).collect();
                            if rest.starts_with("{start}") {
                                self.i += 7;
                                Node::Assert(b'<')
                            } else if rest.starts_with("{end}") {
                                self.i += 5;
                                Node::Assert(b'>')
                            } else {
                                Node::Assert(b'b')
                            }
                        }
                        'b' => Node::Assert(b'b'),
                        'B' => Node::Assert(b'B'),
                        'A' => Node::Assert(b'A'),
                        'z' => Node::Assert(b'z'),
                        'w' | 'W' | 's' | 'S' | 'd' | 'D' => self.class(format!("\\{}", n)),
                        'n' => Node::Lit('\n'),
                        't' => Node::Lit('\t'),
                        other => Node::Lit(other),
                    }
                }
                other => Node::Lit(other),
            })
        }
    }

    struct C {
        prog: Vec<Inst>,
        nregs: usize,
    }

    impl C {
        fn emit(&mut self, i: Inst) -> usize {
            self.prog.push(i);
            self.prog.len() - 1
        }
        fn node(&mut self, n: &Node) {
            match n {
                Node::Lit(c) => {
                    self.emit(Inst::Lit(*c));
                }
                Node::Any => {
                    self.emit(Inst::Any);
                }
                Node::Class(k) => {
                    self.emit(Inst::Class(*k));
                }
                Node::Assert(a) => {
                    self.emit(Inst::Assert(*a));
                }
                Node::Backref(k) => {
                    self.emit(Inst::Backref(*k));
                }
                Node::Group(inner, idx) => {
                    if let Some(g) = idx {
                        self.emit(Inst::Save(2 * g));
                    }
                    self.node(inner);
                    if let Some(g) = idx {
                        self.emit(Inst::Save(2 * g + 1));
                    }
                }
                Node::Cat(v) => v.iter().for_each(|x| self.node(x)),
                Node::Alt(v) => {
                    let mut jumps = Vec::new();
                    for (k, alt) in v.iter().enumerate() {
                        if k + 1 < v.len() {
                            let split = self.emit(Inst::Split(0, 0));
                            self.node(alt);
                            jumps.push(self.emit(Inst::Jmp(0)));
                            let next = self.prog.len();
                            self.prog[split] = Inst::Split(split + 1, next);
                        } else {
                            self.node(alt);
                        }
                    }
                    let end = self.prog.len();
                    for j in jumps {
                        self.prog[j] = Inst::Jmp(end);
                    }
                }
                Node::Rep(inner, min, max, greedy) => {
                    for _ in 0..*min {
                        self.node(inner);
                    }
                    match max {
                        None => {
                            let reg = self.nregs;
                            self.nregs += 1;
                            let split = self.emit(Inst::Split(0, 0));
                            self.emit(Inst::RepStart(reg));
                            self.node(inner);
                            self.emit(Inst::RepCheck(reg));
                            self.emit(Inst::Jmp(split));
                            let end = self.prog.len();
                            self.prog[split] =
                                if *greedy { Inst::Split(split + 1, end) } else { Inst::Split(end, split + 1) };
                        }
                        Some(mx) => {
                            let mut splits = Vec::new();
                            for _ in *min..*mx {
                                splits.push(self.emit(Inst::Split(0, 0)));
                                self.node(inner);
                            }
                            let end = self.prog.len();
                            for s in splits {
                                self.prog[s] = if *greedy { Inst::Split(s + 1, end) } else { Inst::Split(end, s + 1) };
                            }
                        }
                    }
                }
            }
        }
    }

    fn decode(s: &[u8], i: usize) -> Option<(char, usize)> {
        if i >= s.len() {
            return None;
        }
        let b = s[i];
        let len = if b < 0x80 {
            1
        } else if b >= 0xF0 {
            4
        } else if b >= 0xE0 {
            3
        } else if b >= 0xC0 {
            2
        } else {
            1
        };
        if i + len <= s.len() {
            if let Ok(x) = std::str::from_utf8(&s[i..i + len]) {
                return x.chars().next().map(|c| (c, len));
            }
        }
        Some((char::from_u32(0xDC00 + b as u32).unwrap_or('\u{FFFD}'), 1))
    }

    fn prev_char(s: &[u8], i: usize) -> Option<char> {
        if i == 0 {
            return None;
        }
        let mut k = i - 1;
        while k > 0 && (s[k] & 0xC0) == 0x80 && i - k < 4 {
            k -= 1;
        }
        decode(s, k).map(|x| x.0)
    }

    fn is_word(c: Option<char>) -> bool {
        matches!(c, Some(c) if c.is_alphanumeric() || c == '_')
    }

    fn eq(a: char, b: char, icase: bool) -> bool {
        a == b || (icase && a.to_lowercase().eq(b.to_lowercase()))
    }

    impl Bt {
        pub fn new(translated: &str, icase: bool, multi: bool, dotall: bool) -> Result<Bt, String> {
            let chars: Vec<char> = translated.chars().collect();
            let mut p = P { s: &chars, i: 0, classes: vec![], ngroups: 0 };
            let ast = p.alt()?;
            if p.i < chars.len() {
                return Err("Unmatched ) or \\)".into());
            }
            let mut classes = Vec::new();
            for c in &p.classes {
                let r = regex::bytes::RegexBuilder::new(&format!("^(?:{})$", c))
                    .case_insensitive(icase)
                    .build()
                    .map_err(|e| e.to_string())?;
                classes.push(r);
            }
            let mut c = C { prog: vec![], nregs: 0 };
            c.emit(Inst::Save(0));
            c.node(&ast);
            c.emit(Inst::Save(1));
            c.emit(Inst::Match);
            Ok(Bt { prog: c.prog, classes, ngroups: p.ngroups, nregs: c.nregs, icase, multi, dotall })
        }

        pub fn groups(&self) -> usize {
            self.ngroups + 1
        }

        fn assert(&self, a: u8, s: &[u8], i: usize) -> bool {
            match a {
                b'^' => i == 0 || (self.multi && s[i - 1] == b'\n'),
                b'$' => i == s.len() || (self.multi && s[i] == b'\n'),
                b'A' => i == 0,
                b'z' => i == s.len(),
                _ => {
                    let before = is_word(prev_char(s, i));
                    let after = is_word(decode(s, i).map(|x| x.0));
                    match a {
                        b'b' => before != after,
                        b'B' => before == after,
                        b'<' => !before && after,
                        _ => before && !after,
                    }
                }
            }
        }

        fn run(&self, s: &[u8], start: usize) -> Option<Vec<Option<usize>>> {
            let nslots = 2 * (self.ngroups + 1);
            let mut stack: Vec<(usize, usize, Vec<Option<usize>>, Vec<usize>)> =
                vec![(0, start, vec![None; nslots], vec![usize::MAX; self.nregs])];
            let mut steps: u64 = 0;
            while let Some((mut pc, mut i, mut caps, mut regs)) = stack.pop() {
                loop {
                    steps += 1;
                    if steps > 50_000_000 {
                        return None;
                    }
                    match &self.prog[pc] {
                        Inst::Match => return Some(caps),
                        Inst::Lit(c) => match decode(s, i) {
                            Some((d, l)) if eq(*c, d, self.icase) => {
                                i += l;
                                pc += 1;
                            }
                            _ => break,
                        },
                        Inst::Any => match decode(s, i) {
                            Some((d, l)) if self.dotall || d != '\n' => {
                                i += l;
                                pc += 1;
                            }
                            _ => break,
                        },
                        Inst::Class(k) => match decode(s, i) {
                            Some((_, l)) if self.classes[*k].is_match(&s[i..i + l]) => {
                                i += l;
                                pc += 1;
                            }
                            _ => break,
                        },
                        Inst::Assert(a) => {
                            if self.assert(*a, s, i) {
                                pc += 1
                            } else {
                                break;
                            }
                        }
                        Inst::Save(k) => {
                            caps[*k] = Some(i);
                            pc += 1;
                        }
                        Inst::Split(a, b) => {
                            stack.push((*b, i, caps.clone(), regs.clone()));
                            pc = *a;
                        }
                        Inst::Jmp(t) => pc = *t,
                        Inst::RepStart(r) => {
                            regs[*r] = i;
                            pc += 1;
                        }
                        Inst::RepCheck(r) => {
                            if regs[*r] == i {
                                break; // empty iteration: stop looping
                            }
                            pc += 1;
                        }
                        Inst::Backref(k) => {
                            let (Some(a), Some(b)) = (caps.get(2 * k).copied().flatten(), caps.get(2 * k + 1).copied().flatten())
                            else {
                                break;
                            };
                            let sub = &s[a..b];
                            let ok = if self.icase {
                                let x = String::from_utf8_lossy(sub).to_lowercase();
                                let end = (i + sub.len()).min(s.len());
                                String::from_utf8_lossy(&s[i..end]).to_lowercase() == x
                            } else {
                                s.len() >= i + sub.len() && &s[i..i + sub.len()] == sub
                            };
                            if !ok {
                                break;
                            }
                            i += sub.len();
                            pc += 1;
                        }
                    }
                }
            }
            None
        }

        /// Leftmost match at or after `from`; returns capture slots (start/end pairs).
        pub fn find_at(&self, s: &[u8], from: usize) -> Option<Vec<Option<(usize, usize)>>> {
            let mut st = from;
            loop {
                if let Some(c) = self.run(s, st) {
                    return Some(
                        (0..self.groups())
                            .map(|g| match (c[2 * g], c[2 * g + 1]) {
                                (Some(a), Some(b)) => Some((a, b)),
                                _ => None,
                            })
                            .collect(),
                    );
                }
                if st >= s.len() {
                    return None;
                }
                st += decode(s, st).map(|x| x.1).unwrap_or(1);
            }
        }
    }
}


// ---- Input ------------------------------------------------------------------------------

struct Input {
    files: Vec<String>,
    idx: usize,
    reader: Option<Box<dyn BufRead>>,
    cur_name: String,
    peeked: Option<(Vec<u8>, bool)>,
    eol: u8,
    separate: bool,
    status: i32,
    lineno: u64,
}

impl Input {
    fn new(files: Vec<String>, eol: u8, separate: bool) -> Self {
        Input { files, idx: 0, reader: None, cur_name: String::new(), peeked: None, eol, separate, status: 0, lineno: 0 }
    }

    fn open_next(&mut self) -> bool {
        while self.idx < self.files.len() {
            let f = self.files[self.idx].clone();
            self.idx += 1;
            if f == "-" {
                self.reader = Some(Box::new(BufReader::new(io::stdin())));
                self.cur_name = "-".into();
                return true;
            }
            match File::open(&f) {
                Ok(h) => {
                    if h.metadata().map(|m| m.is_dir()).unwrap_or(false) {
                        eprintln!("sed: couldn't edit {}: not a regular file", f);
                        self.status = 2;
                        continue;
                    }
                    self.reader = Some(Box::new(BufReader::with_capacity(64 * 1024, h)));
                    self.cur_name = f;
                    return true;
                }
                Err(e) => {
                    eprintln!("sed: can't read {}: {}", f, io_msg(&e));
                    self.status = 2;
                }
            }
        }
        false
    }

    // raw read from current file only
    fn read_raw(&mut self) -> Option<(Vec<u8>, bool)> {
        loop {
            if self.reader.is_none() {
                return None;
            }
            let mut buf = Vec::new();
            let n = self.reader.as_mut().unwrap().read_until(self.eol, &mut buf).unwrap_or(0);
            if n == 0 {
                self.reader = None;
                return None;
            }
            let nl = buf.last() == Some(&self.eol);
            if nl {
                buf.pop();
            }
            return Some((buf, nl));
        }
    }

    /// Next line of the stream: (data, had_newline). In continuous mode crosses files.
    fn next_line(&mut self, within_file: bool) -> Option<(Vec<u8>, bool)> {
        if let Some(p) = self.peeked.take() {
            self.lineno += 1;
            return Some(p);
        }
        loop {
            if self.reader.is_none() {
                if within_file || !self.open_next() {
                    return None;
                }
            }
            if let Some(mut l) = self.read_raw() {
                self.lineno += 1;
                if !l.1 && !within_file && !self.is_last() {
                    l.1 = true; // a missing newline only matters at the very end
                }
                return Some(l);
            }
            if within_file {
                return None;
            }
        }
    }

    fn is_last(&mut self) -> bool {
        if self.peeked.is_some() {
            return false;
        }
        loop {
            if self.reader.is_some() {
                if let Some(l) = self.read_raw() {
                    self.peeked = Some(l);
                    return false;
                }
            }
            if self.separate || !self.open_next() {
                return true;
            }
        }
    }

    /// Opens the next file for -s / -i processing. Returns false at the end.
    fn start_file(&mut self) -> bool {
        self.peeked = None;
        self.reader = None;
        self.lineno = 0;
        self.open_next()
    }
}

// ---- Execution --------------------------------------------------------------------------

enum Flow {
    Continue,
    EndCycle,
    Restart,
    Quit(i32, bool),
}

struct Writers {
    files: Vec<Option<Box<dyn Write>>>,
    names: Vec<String>,
}

impl Writers {
    fn write(&mut self, idx: usize, data: &[u8], eol: u8, out: &mut dyn Write) -> io::Result<()> {
        match self.names[idx].as_str() {
            "/dev/stdout" => {
                out.write_all(data)?;
                out.write_all(&[eol])
            }
            "/dev/stderr" => {
                let mut e = io::stderr();
                e.write_all(data)?;
                e.write_all(&[eol])
            }
            _ => {
                if let Some(w) = self.files[idx].as_mut() {
                    w.write_all(data)?;
                    w.write_all(&[eol])?;
                    w.flush()?;
                }
                Ok(())
            }
        }
    }
}

struct Exec<'a> {
    o: &'a Opts,
    quiet: bool,
    script: Script,
    hold: Vec<u8>,
    last_re: Option<Matcher>,
    tflag: bool,
    append: Vec<Vec<u8>>,
    writers: Writers,
    rfiles: HashMap<String, Box<dyn BufRead>>,
    eol: u8,
    missing_nl: bool,
}

fn case_apply(data: &[u8], mode: u8, one: u8, out: &mut Vec<u8>) {
    // mode: 0 none, 1 upper, 2 lower ; one: 0 none, 1 upper next char, 2 lower next char
    let s = String::from_utf8_lossy(data);
    let mut one = one;
    for ch in s.chars() {
        let conv: String = if one == 1 {
            one = 0;
            ch.to_uppercase().collect()
        } else if one == 2 {
            one = 0;
            ch.to_lowercase().collect()
        } else if mode == 1 {
            ch.to_uppercase().collect()
        } else if mode == 2 {
            ch.to_lowercase().collect()
        } else {
            ch.to_string()
        };
        out.extend_from_slice(conv.as_bytes());
    }
}

fn expand(rep: &[Piece], hay: &[u8], caps: &Caps, out: &mut Vec<u8>) {
    let grp = |n: usize| -> &[u8] { caps.get(n).copied().flatten().map(|(a, b)| &hay[a..b]).unwrap_or(b"") };
    let simple = rep.iter().all(|p| matches!(p, Piece::Lit(_) | Piece::Group(_)));
    if simple {
        for p in rep {
            match p {
                Piece::Lit(l) => out.extend_from_slice(l),
                Piece::Group(n) => out.extend_from_slice(grp(*n)),
                _ => {}
            }
        }
        return;
    }
    let mut mode = 0u8;
    let mut one = 0u8;
    for p in rep {
        let text: &[u8] = match p {
            Piece::Lit(l) => l,
            Piece::Group(n) => grp(*n),
            Piece::Upper => {
                mode = 1;
                one = 0;
                continue;
            }
            Piece::Lower => {
                mode = 2;
                one = 0;
                continue;
            }
            Piece::OneUpper => {
                one = 1;
                continue;
            }
            Piece::OneLower => {
                one = 2;
                continue;
            }
            Piece::EndCase => {
                mode = 0;
                one = 0;
                continue;
            }
        };
        if text.is_empty() {
            continue;
        }
        if mode == 0 && one == 0 {
            out.extend_from_slice(text);
        } else {
            case_apply(text, mode, one, out);
            one = 0;
        }
    }
}

fn shell_output(cmd: &[u8]) -> Vec<u8> {
    let c = String::from_utf8_lossy(cmd).into_owned();
    match std::process::Command::new("/bin/sh").arg("-c").arg(&c).stderr(std::process::Stdio::inherit()).output() {
        Ok(o) => o.stdout,
        Err(e) => {
            eprintln!("sed: couldn't run {}: {}", c, io_msg(&e));
            Vec::new()
        }
    }
}

impl<'a> Exec<'a> {
    fn re(&mut self, r: &Option<Matcher>) -> Option<Matcher> {
        match r {
            Some(x) => {
                self.last_re = Some(x.clone());
                Some(x.clone())
            }
            None => {
                if self.last_re.is_none() {
                    eprintln!("sed: no previous regular expression");
                    std::process::exit(1);
                }
                self.last_re.clone()
            }
        }
    }

    fn match_a1(&mut self, a: &Addr, ps: &[u8], input: &mut Input) -> bool {
        match a {
            Addr::Line(n) => input.lineno == *n,
            Addr::Last => input.is_last(),
            Addr::Re(r) => {
                let re = self.re(r).unwrap();
                re.is_match(ps)
            }
            Addr::Step(first, step) => {
                let l = input.lineno;
                if *step == 0 {
                    l == *first
                } else {
                    l >= *first && (l - first) % step == 0
                }
            }
            Addr::Zero => input.lineno == 1,
        }
    }

    fn matches(&mut self, idx: usize, ps: &[u8], input: &mut Input) -> bool {
        let cmd = self.script.cmds[idx].clone();
        let Some(a1) = &cmd.a1 else { return !cmd.neg };
        let r = match &cmd.a2 {
            None => self.match_a1(a1, ps, input),
            Some(a2) => {
                let l = input.lineno;
                if !cmd.active {
                    let start = self.match_a1(a1, ps, input);
                    if !start {
                        false
                    } else {
                        let mut active = true;
                        let mut end_line = 0;
                        match a2 {
                            Addr2::Line(n) => {
                                if *n <= l {
                                    active = false
                                }
                            }
                            Addr2::Plus(n) => {
                                end_line = l + n;
                                if *n == 0 {
                                    active = false
                                }
                            }
                            Addr2::Mult(n) => {
                                if *n == 0 || l % n == 0 {
                                    active = false
                                } else {
                                    end_line = (l / n + 1) * n
                                }
                            }
                            Addr2::Last => {
                                if input.is_last() {
                                    active = false
                                }
                            }
                            Addr2::Re(r) => {
                                if matches!(a1, Addr::Zero) {
                                    let re = self.re(r).unwrap();
                                    if re.is_match(ps) {
                                        active = false;
                                    }
                                }
                            }
                        }
                        let c = &mut self.script.cmds[idx];
                        c.active = active;
                        c.end_line = end_line;
                        true
                    }
                } else {
                    let done = match a2 {
                        Addr2::Line(n) => l >= *n,
                        Addr2::Plus(_) | Addr2::Mult(_) => l >= cmd.end_line,
                        Addr2::Last => input.is_last(),
                        Addr2::Re(r) => {
                            let re = self.re(r).unwrap();
                            re.is_match(ps)
                        }
                    };
                    if let Addr2::Line(n) = a2 {
                        if l > *n {
                            // the range ended earlier (e.g. after a jump); this line is outside
                            self.script.cmds[idx].active = false;
                            return cmd.neg;
                        }
                    }
                    if done {
                        self.script.cmds[idx].active = false;
                    }
                    true
                }
            }
        };
        r != cmd.neg
    }

    fn flush_append(&mut self, out: &mut dyn Write) -> io::Result<()> {
        if self.missing_nl && !self.append.is_empty() {
            out.write_all(&[self.eol])?;
            self.missing_nl = false;
        }
        for a in std::mem::take(&mut self.append) {
            out.write_all(&a)?;
        }
        Ok(())
    }

    fn emit(&mut self, out: &mut dyn Write, data: &[u8], nl: bool) -> io::Result<()> {
        self.missing_nl = !nl;
        out.write_all(data)?;
        if nl {
            out.write_all(&[self.eol])?;
        }
        Ok(())
    }

    fn list(&self, out: &mut dyn Write, ps: &[u8], width: usize) -> io::Result<()> {
        let mut line = String::new();
        let mut col = 0;
        let s = String::from_utf8_lossy(ps);
        let push = |piece: &str, line: &mut String, col: &mut usize, out: &mut dyn Write| -> io::Result<()> {
            let w = piece.chars().count();
            if width > 1 && *col + w > width - 1 {
                line.push_str("\\\n");
                out.write_all(line.as_bytes())?;
                line.clear();
                *col = 0;
            }
            line.push_str(piece);
            *col += w;
            Ok(())
        };
        let valid = std::str::from_utf8(ps).is_ok();
        if valid {
            for ch in s.chars() {
                let piece = match ch {
                    '\\' => "\\\\".to_string(),
                    '\x07' => "\\a".into(),
                    '\x08' => "\\b".into(),
                    '\x0c' => "\\f".into(),
                    '\n' => "\\n".into(),
                    '\r' => "\\r".into(),
                    '\t' => "\\t".into(),
                    '\x0b' => "\\v".into(),
                    c if c.is_control() => {
                        let mut b = [0u8; 4];
                        c.encode_utf8(&mut b).bytes().map(|x| format!("\\{:03o}", x)).collect()
                    }
                    c => c.to_string(),
                };
                push(&piece, &mut line, &mut col, out)?;
            }
        } else {
            for &b in ps {
                let piece = match b {
                    b'\\' => "\\\\".to_string(),
                    b'\n' => "\\n".into(),
                    b'\t' => "\\t".into(),
                    0x20..=0x7e => (b as char).to_string(),
                    _ => format!("\\{:03o}", b),
                };
                push(&piece, &mut line, &mut col, out)?;
            }
        }
        line.push_str("$\n");
        out.write_all(line.as_bytes())
    }

    fn substitute(&mut self, s: &Subst, ps: &mut Vec<u8>) -> bool {
        let re = self.re(&s.re).unwrap();
        let mut out = Vec::with_capacity(ps.len() + 16);
        let mut last = 0;
        let mut count = 0usize;
        let mut did = false;
        let mut prev_end: Option<usize> = None;
        let mut pos = 0;
        let step = |p: &[u8], i: usize| -> usize {
            let mut k = i + 1;
            while k < p.len() && (p[k] & 0xC0) == 0x80 {
                k += 1;
            }
            k
        };
        while pos <= ps.len() {
            let Some(caps) = re.captures_at(ps, pos) else { break };
            let (ms, me) = caps[0].unwrap();
            // POSIX: an empty match right after a previous match is not allowed
            if ms == me && prev_end == Some(ms) {
                if ms >= ps.len() {
                    break;
                }
                pos = step(ps, ms);
                continue;
            }
            prev_end = Some(me);
            pos = if me == ms { step(ps, me) } else { me };
            count += 1;
            if count < s.nth {
                continue;
            }
            out.extend_from_slice(&ps[last..ms]);
            expand(&s.rep, ps, &caps, &mut out);
            last = me;
            did = true;
            if !s.global {
                break;
            }
        }
        if did {
            out.extend_from_slice(&ps[last..]);
            *ps = out;
        }
        did
    }

    fn read_rline(&mut self, f: &str) -> Option<Vec<u8>> {
        if !self.rfiles.contains_key(f) {
            let r: Box<dyn BufRead> = if f == "/dev/stdin" || f == "-" {
                Box::new(BufReader::new(io::stdin()))
            } else {
                match File::open(f) {
                    Ok(h) => Box::new(BufReader::new(h)),
                    Err(_) => return None,
                }
            };
            self.rfiles.insert(f.to_string(), r);
        }
        let r = self.rfiles.get_mut(f)?;
        let mut buf = Vec::new();
        if r.read_until(b'\n', &mut buf).ok()? == 0 {
            return None;
        }
        Some(buf)
    }

    /// Runs the script on one input stream (whole stream or one file with -s/-i).
    fn run(&mut self, input: &mut Input, out: &mut dyn Write, within_file: bool) -> io::Result<Option<i32>> {
        let mut pending: Option<(Vec<u8>, bool)> = None;
        loop {
            let (mut ps, mut nl) = match pending.take() {
                Some(p) => p,
                None => match input.next_line(within_file) {
                    Some(l) => {
                        self.tflag = false;
                        l
                    }
                    None => return Ok(None),
                },
            };
            let mut pc = 0;
            let mut flow = Flow::Continue;
            let n = self.script.cmds.len();
            while pc < n {
                if !self.matches(pc, &ps, input) {
                    if let Kind::Block(end) = self.script.cmds[pc].kind {
                        pc = end + 1;
                    } else {
                        pc += 1;
                    }
                    continue;
                }
                let kind = self.script.cmds[pc].kind.clone();
                pc += 1;
                match kind {
                    Kind::Block(_) | Kind::EndBlock | Kind::Label | Kind::Comment | Kind::Version => {}
                    Kind::Eq => writeln!(out, "{}", input.lineno)?,
                    Kind::Append(t) => self.append.push(t),
                    Kind::Insert(t) => out.write_all(&t)?,
                    Kind::Change(t) => {
                        let c = &self.script.cmds[pc - 1];
                        let range_mid = c.a2.is_some() && c.active && !c.neg;
                        if !range_mid {
                            out.write_all(&t)?;
                        }
                        flow = Flow::EndCycle;
                        break;
                    }
                    Kind::Branch(_, t) => pc = t,
                    Kind::BranchT(_, t) => {
                        if self.tflag {
                            self.tflag = false;
                            pc = t;
                        }
                    }
                    Kind::BranchNotT(_, t) => {
                        if !self.tflag {
                            pc = t;
                        } else {
                            self.tflag = false;
                        }
                    }
                    Kind::Delete => {
                        flow = Flow::EndCycle;
                        break;
                    }
                    Kind::DeleteFirst => match ps.iter().position(|&b| b == b'\n') {
                        None => {
                            flow = Flow::EndCycle;
                            break;
                        }
                        Some(i) => {
                            ps.drain(..=i);
                            flow = Flow::Restart;
                            break;
                        }
                    },
                    Kind::Exec(cmd) => match cmd {
                        Some(c) => {
                            out.flush()?;
                            let r = shell_output(c.as_bytes());
                            out.write_all(&r)?;
                        }
                        None => {
                            out.flush()?;
                            let mut r = shell_output(&ps);
                            if r.last() == Some(&b'\n') {
                                r.pop();
                            }
                            ps = r;
                        }
                    },
                    Kind::FileName => writeln!(out, "{}", input.cur_name)?,
                    Kind::Get => ps = self.hold.clone(),
                    Kind::GetAppend => {
                        ps.push(b'\n');
                        ps.extend_from_slice(&self.hold);
                    }
                    Kind::Hold => self.hold = ps.clone(),
                    Kind::HoldAppend => {
                        self.hold.push(b'\n');
                        self.hold.extend_from_slice(&ps);
                    }
                    Kind::List(w) => {
                        let w = w.unwrap_or(self.o.line_len);
                        self.list(out, &ps, w)?;
                    }
                    Kind::Next => {
                        if input.is_last() && (within_file || input.peeked.is_none()) && !self.o.posix {
                            // GNU: without a next line, print and exit
                            flow = Flow::Quit(0, true);
                            break;
                        }
                        if !self.quiet {
                            self.emit(out, &ps, nl)?;
                        }
                        self.flush_append(out)?;
                        match input.next_line(within_file) {
                            Some((l, n2)) => {
                                ps = l;
                                nl = n2;
                            }
                            None => {
                                flow = Flow::Quit(0, false);
                                break;
                            }
                        }
                    }
                    Kind::NextAppend => {
                        self.flush_append(out)?;
                        match input.next_line(within_file) {
                            Some((l, n2)) => {
                                ps.push(b'\n');
                                ps.extend_from_slice(&l);
                                nl = n2;
                            }
                            None => {
                                flow = Flow::Quit(0, !self.o.posix);
                                break;
                            }
                        }
                    }
                    Kind::Print => self.emit(out, &ps, true)?,
                    Kind::PrintFirst => {
                        let end = ps.iter().position(|&b| b == b'\n').unwrap_or(ps.len());
                        self.emit(out, &ps[..end], true)?;
                    }
                    Kind::Quit(c) => {
                        flow = Flow::Quit(c, true);
                        break;
                    }
                    Kind::QuitSilent(c) => {
                        flow = Flow::Quit(c, false);
                        break;
                    }
                    Kind::ReadFile(f) => {
                        let data = if f == "/dev/stdin" {
                            let mut v = Vec::new();
                            let _ = io::stdin().read_to_end(&mut v);
                            v
                        } else {
                            fs::read(&f).unwrap_or_default()
                        };
                        if !data.is_empty() {
                            self.append.push(data);
                        }
                    }
                    Kind::ReadLine(f) => {
                        if let Some(l) = self.read_rline(&f) {
                            self.append.push(l);
                        }
                    }
                    Kind::Sub(s) => {
                        if self.substitute(&s, &mut ps) {
                            self.tflag = true;
                            if s.eval {
                                out.flush()?;
                                let mut r = shell_output(&ps);
                                if r.last() == Some(&b'\n') {
                                    r.pop();
                                }
                                ps = r;
                            }
                            for _ in 0..s.print {
                                self.emit(out, &ps, true)?;
                            }
                            if let Some(w) = s.wfile {
                                self.writers.write(w, &ps, self.eol, out)?;
                            }
                        }
                    }
                    Kind::Write(w) => self.writers.write(w, &ps, self.eol, out)?,
                    Kind::WriteFirst(w) => {
                        let end = ps.iter().position(|&b| b == b'\n').unwrap_or(ps.len());
                        let first = ps[..end].to_vec();
                        self.writers.write(w, &first, self.eol, out)?;
                    }
                    Kind::Exchange => std::mem::swap(&mut ps, &mut self.hold),
                    Kind::Translate(map) => match String::from_utf8(ps.clone()) {
                        Ok(s) => {
                            let t: String =
                                s.chars().map(|c| map.iter().find(|(a, _)| *a == c).map(|x| x.1).unwrap_or(c)).collect();
                            ps = t.into_bytes();
                        }
                        Err(_) => {
                            for b in ps.iter_mut() {
                                if let Some((_, t)) = map.iter().find(|(a, _)| *a as u32 == *b as u32) {
                                    if (*t as u32) < 0x80 {
                                        *b = *t as u8;
                                    }
                                }
                            }
                        }
                    },
                    Kind::Zap => ps.clear(),
                }
            }
            match flow {
                Flow::Continue => {
                    if !self.quiet {
                        self.emit(out, &ps, nl)?;
                    }
                    self.flush_append(out)?;
                }
                Flow::EndCycle => self.flush_append(out)?,
                Flow::Restart => {
                    // D with a newline: restart the cycle without reading new input
                    if !self.quiet {
                        // GNU sed: D prints nothing extra; autoprint is skipped for D
                    }
                    self.flush_append(out)?;
                    pending = Some((ps, nl));
                }
                Flow::Quit(code, print) => {
                    if print && !self.quiet {
                        self.emit(out, &ps, nl)?;
                    }
                    self.flush_append(out)?;
                    return Ok(Some(code));
                }
            }
            if self.o.unbuffered {
                out.flush()?;
            }
        }
    }
}

fn temp_path(target: &Path) -> PathBuf {
    let dir = target.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    let name = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    dir.join(format!(".sed{}.{}", std::process::id(), name))
}

fn backup_name(target: &Path, suffix: &str) -> PathBuf {
    let base = target.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
    if suffix.contains('*') {
        let b = suffix.replace('*', &base);
        if b.contains('/') {
            PathBuf::from(b)
        } else {
            target.with_file_name(b)
        }
    } else {
        target.with_file_name(format!("{}{}", base, suffix))
    }
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let (o, sources, files) = parse_args();
    let mut text = String::new();
    let mut offsets = Vec::new();
    for (k, s) in sources.iter().enumerate() {
        if k > 0 {
            text.push('\n');
        }
        offsets.push((text.chars().count(), s.origin.clone()));
        text.push_str(&s.text);
    }
    let mut p = Parser { s: text.chars().collect(), pos: 0, o: &o, sources: offsets, wfiles: vec![], labels: HashMap::new() };
    let script = p.parse();
    let eol = if o.null_data { 0 } else { b'\n' };
    let mut writers = Writers { files: Vec::new(), names: script.wfiles.clone() };
    for n in &script.wfiles {
        if n == "/dev/stdout" || n == "/dev/stderr" {
            writers.files.push(None);
            continue;
        }
        match File::create(n) {
            Ok(f) => writers.files.push(Some(Box::new(io::BufWriter::new(f)))),
            Err(e) => {
                eprintln!("sed: couldn't open file {}: {}", n, io_msg(&e));
                std::process::exit(4);
            }
        }
    }
    let quiet = o.quiet || script.quiet_hint;
    let mut ex = Exec {
        o: &o,
        quiet,
        script,
        hold: Vec::new(),
        last_re: None,
        tflag: false,
        append: Vec::new(),
        writers,
        rfiles: HashMap::new(),
        eol,
        missing_nl: false,
    };
    let files = if files.is_empty() { vec!["-".to_string()] } else { files };
    let mut status = 0;

    if let Some(suffix) = o.in_place.clone() {
        if files.iter().any(|f| f == "-") {
            eprintln!("sed: couldn't edit -: not a regular file");
            std::process::exit(4);
        }
        let mut stdout = io::BufWriter::new(io::stdout());
        for f in &files {
            let mut target = PathBuf::from(f);
            if o.follow_symlinks {
                if let Ok(c) = fs::canonicalize(&target) {
                    target = c;
                }
            }
            let meta = match fs::metadata(&target) {
                Ok(m) => m,
                Err(e) => {
                    eprintln!("sed: can't read {}: {}", f, io_msg(&e));
                    status = 2;
                    continue;
                }
            };
            if !meta.is_file() {
                eprintln!("sed: couldn't edit {}: not a regular file", f);
                status = 4;
                continue;
            }
            let mut input = Input::new(vec![target.to_string_lossy().into_owned()], eol, true);
            if !input.start_file() {
                status = 2;
                continue;
            }
            input.cur_name = f.clone();
            let tmp = temp_path(&target);
            let file = match File::create(&tmp) {
                Ok(h) => h,
                Err(e) => {
                    eprintln!("sed: couldn't open temporary file {}: {}", tmp.display(), io_msg(&e));
                    std::process::exit(4);
                }
            };
            let mut w = io::BufWriter::new(file);
            for c in ex.script.cmds.iter_mut() {
                c.active = false;
            }
            let r = ex.run(&mut input, &mut w, true);
            let fin = w.flush().and_then(|_| {
                use std::os::unix::fs::PermissionsExt;
                fs::set_permissions(&tmp, fs::Permissions::from_mode(meta.permissions().mode()))
            });
            let quit = match r {
                Ok(q) => q,
                Err(e) => {
                    let _ = fs::remove_file(&tmp);
                    eprintln!("sed: {}: {}", f, io_msg(&e));
                    std::process::exit(4);
                }
            };
            if let Err(e) = fin {
                let _ = fs::remove_file(&tmp);
                eprintln!("sed: {}: {}", f, io_msg(&e));
                std::process::exit(4);
            }
            {
                use std::os::unix::fs::MetadataExt;
                let _ = std::os::unix::fs::chown(&tmp, Some(meta.uid()), Some(meta.gid()));
            }
            if !suffix.is_empty() {
                let b = backup_name(&target, &suffix);
                if let Err(e) = fs::rename(&target, &b) {
                    eprintln!("sed: cannot rename {}: {}", target.display(), io_msg(&e));
                    let _ = fs::remove_file(&tmp);
                    std::process::exit(4);
                }
            }
            if let Err(e) = fs::rename(&tmp, &target) {
                eprintln!("sed: cannot rename {}: {}", tmp.display(), io_msg(&e));
                let _ = fs::remove_file(&tmp);
                std::process::exit(4);
            }
            if let Some(code) = quit {
                let _ = stdout.flush();
                std::process::exit(code);
            }
        }
        let _ = stdout.flush();
        std::process::exit(status);
    }

    let stdout = io::stdout();
    let mut out: Box<dyn Write> = if o.unbuffered {
        Box::new(io::LineWriter::new(stdout.lock()))
    } else {
        Box::new(io::BufWriter::with_capacity(64 * 1024, stdout.lock()))
    };
    let mut input = Input::new(files, eol, o.separate);
    let result = if o.separate {
        let mut r = Ok(None);
        while input.start_file() {
            for c in ex.script.cmds.iter_mut() {
                c.active = false;
            }
            r = ex.run(&mut input, &mut *out, true);
            if !matches!(r, Ok(None)) {
                break;
            }
        }
        r
    } else {
        ex.run(&mut input, &mut *out, false)
    };
    let flush = out.flush();
    status = status.max(input.status);
    match result {
        Ok(Some(code)) => std::process::exit(code),
        Ok(None) => {}
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => std::process::exit(4),
        Err(e) => {
            eprintln!("sed: couldn't write: {}", io_msg(&e));
            std::process::exit(4);
        }
    }
    if let Err(e) = flush {
        if e.kind() != io::ErrorKind::BrokenPipe {
            eprintln!("sed: couldn't flush stdout: {}", io_msg(&e));
        }
        std::process::exit(4);
    }
    std::process::exit(status);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn translation() {
        assert_eq!(translate(r"a\(b\)*", true).unwrap(), "a(b)*");
        assert_eq!(translate(r"a+", true).unwrap(), r"a\+");
        assert_eq!(translate(r"\x41", true).unwrap(), "A");
        assert_eq!(translate(r"[\n]", true).unwrap(), r"[\n]");
    }

    #[test]
    fn replacement_pieces() {
        let p = parse_replacement(r"<\1&\n>");
        assert_eq!(p.len(), 4);
    }
}
