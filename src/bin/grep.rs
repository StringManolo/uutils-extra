// grep - print lines that match patterns (GNU grep compatible subset).
//
// Patterns are BRE by default (-G), like GNU grep; -E, -F and -P are supported.
// Matching works on raw bytes, so invalid UTF-8 and binary files are handled.

use regex::bytes::{Regex, RegexBuilder};
use std::collections::VecDeque;
use std::env;
use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::path::{Path, PathBuf};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq)]
enum Syntax {
    Basic,
    Extended,
    Fixed,
    Perl,
}

#[derive(Clone, Copy, PartialEq)]
enum Binary {
    Binary,
    Text,
    WithoutMatch,
}

#[derive(Clone, Copy, PartialEq)]
enum DirAction {
    Read,
    Skip,
    Recurse,
}

struct Opts {
    syntax: Syntax,
    ignore_case: bool,
    invert: bool,
    word: bool,
    line: bool,
    count: bool,
    color: bool,
    files_with: bool,
    files_without: bool,
    max_count: Option<u64>,
    only: bool,
    quiet: bool,
    no_messages: bool,
    byte_offset: bool,
    with_filename: Option<bool>,
    label: String,
    line_number: bool,
    initial_tab: bool,
    null: bool,
    after: usize,
    before: usize,
    group_sep: Option<String>,
    binary: Binary,
    devices_skip: bool,
    dirs: DirAction,
    deref_recursive: bool,
    include: Vec<String>,
    exclude: Vec<String>,
    exclude_dir: Vec<String>,
    line_buffered: bool,
    null_data: bool,
    context_given: bool,
    colors: Colors,
}

struct Colors {
    mt: String,
    fname: String,
    ln: String,
    bn: String,
    se: String,
}

impl Colors {
    fn from_env() -> Self {
        let mut c = Colors {
            mt: "01;31".into(),
            fname: "35".into(),
            ln: "32".into(),
            bn: "32".into(),
            se: "36".into(),
        };
        if let Ok(v) = env::var("GREP_COLOR") {
            if !v.is_empty() {
                c.mt = v;
            }
        }
        if let Ok(spec) = env::var("GREP_COLORS") {
            for item in spec.split(':') {
                if let Some((k, v)) = item.split_once('=') {
                    let v = v.to_string();
                    match k {
                        "mt" | "ms" => c.mt = v,
                        "fn" => c.fname = v,
                        "ln" => c.ln = v,
                        "bn" => c.bn = v,
                        "se" => c.se = v,
                        _ => {}
                    }
                }
            }
        }
        c
    }
}

fn help() {
    print!(
        "Usage: grep [OPTION]... PATTERNS [FILE]...
Search for PATTERNS in each FILE.
Example: grep -i 'hello world' menu.h main.c
PATTERNS can contain multiple patterns separated by newlines.

Pattern selection and interpretation:
  -E, --extended-regexp     PATTERNS are extended regular expressions
  -F, --fixed-strings       PATTERNS are strings
  -G, --basic-regexp        PATTERNS are basic regular expressions (default)
  -P, --perl-regexp         PATTERNS are Perl-style regular expressions
  -e, --regexp=PATTERNS     use PATTERNS for matching
  -f, --file=FILE           take PATTERNS from FILE
  -i, --ignore-case         ignore case distinctions in patterns and data
      --no-ignore-case      do not ignore case distinctions (default)
  -w, --word-regexp         match only whole words
  -x, --line-regexp         match only whole lines
  -z, --null-data           a data line ends in 0 byte, not newline

Miscellaneous:
  -s, --no-messages         suppress error messages
  -v, --invert-match        select non-matching lines
  -V, --version             display version information and exit
      --help                display this help text and exit

Output control:
  -m, --max-count=NUM       stop after NUM selected lines
  -b, --byte-offset         print the byte offset with output lines
  -n, --line-number         print line number with output lines
      --line-buffered       flush output on every line
  -H, --with-filename       print file name with output lines
  -h, --no-filename         suppress the file name prefix on output
      --label=LABEL         use LABEL as the standard input file name prefix
  -o, --only-matching       show only nonempty parts of lines that match
  -q, --quiet, --silent     suppress all normal output
      --binary-files=TYPE   assume that binary files are TYPE;
                            TYPE is 'binary', 'text', or 'without-match'
  -a, --text                equivalent to --binary-files=text
  -I                        equivalent to --binary-files=without-match
  -d, --directories=ACTION  how to handle directories;
                            ACTION is 'read', 'recurse', or 'skip'
  -D, --devices=ACTION      how to handle devices, FIFOs and sockets;
                            ACTION is 'read' or 'skip'
  -r, --recursive           like --directories=recurse
  -R, --dereference-recursive  likewise, but follow all symlinks
      --include=GLOB        search only files that match GLOB (a file pattern)
      --exclude=GLOB        skip files that match GLOB
      --exclude-from=FILE   skip files that match any file pattern from FILE
      --exclude-dir=GLOB    skip directories that match GLOB
  -L, --files-without-match  print only names of FILEs with no selected lines
  -l, --files-with-matches  print only names of FILEs with selected lines
  -c, --count               print only a count of selected lines per FILE
  -T, --initial-tab         make tabs line up (if needed)
  -Z, --null                print 0 byte after FILE name

Context control:
  -B, --before-context=NUM  print NUM lines of leading context
  -A, --after-context=NUM   print NUM lines of trailing context
  -C, --context=NUM         print NUM lines of output context
  -NUM                      same as --context=NUM
      --group-separator=SEP  print SEP on line between matches with context
      --no-group-separator  do not print separator for matches with context
      --color[=WHEN],
      --colour[=WHEN]       use markers to highlight the matching strings;
                            WHEN is 'always', 'never', or 'auto'
  -U, --binary              do not strip CR characters at EOL (no-op)

When FILE is '-', read standard input.  With no FILE, read '.' if
recursive, '-' otherwise.  With fewer than two FILEs, assume -h.
Exit status is 0 if any line is selected, 1 otherwise;
if any error occurs and -q is not given, the exit status is 2.
"
    );
}

fn die(msg: &str) -> ! {
    eprintln!("grep: {}", msg);
    eprintln!("Usage: grep [OPTION]... PATTERNS [FILE]...");
    eprintln!("Try 'grep --help' for more information.");
    std::process::exit(2);
}

const LONG_OPTS: &[(&str, bool)] = &[
    ("extended-regexp", false),
    ("fixed-strings", false),
    ("basic-regexp", false),
    ("perl-regexp", false),
    ("regexp", true),
    ("file", true),
    ("ignore-case", false),
    ("no-ignore-case", false),
    ("word-regexp", false),
    ("line-regexp", false),
    ("null-data", false),
    ("no-messages", false),
    ("invert-match", false),
    ("version", false),
    ("help", false),
    ("max-count", true),
    ("byte-offset", false),
    ("line-number", false),
    ("no-line-number", false),
    ("line-buffered", false),
    ("with-filename", false),
    ("no-filename", false),
    ("label", true),
    ("only-matching", false),
    ("quiet", false),
    ("silent", false),
    ("binary-files", true),
    ("text", false),
    ("directories", true),
    ("devices", true),
    ("recursive", false),
    ("dereference-recursive", false),
    ("include", true),
    ("exclude", true),
    ("exclude-from", true),
    ("exclude-dir", true),
    ("files-without-match", false),
    ("files-with-matches", false),
    ("count", false),
    ("initial-tab", false),
    ("null", false),
    ("before-context", true),
    ("after-context", true),
    ("context", true),
    ("group-separator", true),
    ("no-group-separator", false),
    ("color", false),
    ("colour", false),
    ("binary", false),
];

fn parse_num(name: &str, v: &str) -> u64 {
    match v.trim().parse::<u64>() {
        Ok(n) => n,
        Err(_) => die(&format!("invalid {} argument '{}'", name, v)),
    }
}

fn read_pattern_file(path: &str, patterns: &mut Vec<String>) {
    let data = if path == "-" {
        let mut v = Vec::new();
        io::stdin().read_to_end(&mut v).map(|_| v)
    } else {
        fs::read(path)
    };
    match data {
        Ok(d) => {
            let s = String::from_utf8_lossy(&d);
            let s = s.strip_suffix('\n').unwrap_or(&s);
            if !d.is_empty() {
                patterns.extend(s.split('\n').map(|x| x.to_string()));
            }
        }
        Err(e) => {
            eprintln!("grep: {}: {}", path, io_msg(&e));
            std::process::exit(2);
        }
    }
}

fn io_msg(e: &io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

fn parse_args() -> (Opts, Vec<String>, Vec<String>) {
    let mut o = Opts {
        syntax: Syntax::Basic,
        ignore_case: false,
        invert: false,
        word: false,
        line: false,
        count: false,
        color: false,
        files_with: false,
        files_without: false,
        max_count: None,
        only: false,
        quiet: false,
        no_messages: false,
        byte_offset: false,
        with_filename: None,
        label: "(standard input)".into(),
        line_number: false,
        initial_tab: false,
        null: false,
        after: 0,
        before: 0,
        group_sep: Some("--".into()),
        binary: Binary::Binary,
        devices_skip: false,
        dirs: DirAction::Read,
        deref_recursive: false,
        include: vec![],
        exclude: vec![],
        exclude_dir: vec![],
        line_buffered: false,
        null_data: false,
        context_given: false,
        colors: Colors::from_env(),
    };
    let mut color_when: Option<String> = None;
    let mut patterns: Vec<String> = Vec::new();
    let mut have_patterns = false;
    let mut operands: Vec<String> = Vec::new();
    let mut after: Option<usize> = None;
    let mut before: Option<usize> = None;
    let mut context: Option<usize> = None;
    let args: Vec<String> = env::args().skip(1).collect();
    let posix = env::var_os("POSIXLY_CORRECT").is_some();
    let mut i = 0;
    let mut only_operands = false;

    while i < args.len() {
        let arg = args[i].clone();
        i += 1;
        if only_operands || arg == "-" || !arg.starts_with('-') {
            operands.push(arg);
            if posix {
                only_operands = true;
            }
            continue;
        }
        if arg == "--" {
            only_operands = true;
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            // unique-prefix matching like getopt_long
            let exact = LONG_OPTS.iter().find(|(n, _)| *n == name);
            let found = match exact {
                Some(x) => *x,
                None => {
                    let cands: Vec<_> = LONG_OPTS.iter().filter(|(n, _)| n.starts_with(name)).collect();
                    match cands.len() {
                        1 => *cands[0],
                        0 => die(&format!("unrecognized option '--{}'", name)),
                        _ => die(&format!("option '--{}' is ambiguous", name)),
                    }
                }
            };
            let (name, needs) = found;
            let mut val = inline;
            if needs && val.is_none() {
                if i < args.len() {
                    val = Some(args[i].clone());
                    i += 1;
                } else {
                    die(&format!("option '--{}' requires an argument", name));
                }
            }
            if !needs && val.is_some() && name != "color" && name != "colour" {
                die(&format!("option '--{}' doesn't allow an argument", name));
            }
            let v = val.clone().unwrap_or_default();
            match name {
                "extended-regexp" => o.syntax = Syntax::Extended,
                "fixed-strings" => o.syntax = Syntax::Fixed,
                "basic-regexp" => o.syntax = Syntax::Basic,
                "perl-regexp" => o.syntax = Syntax::Perl,
                "regexp" => {
                    patterns.extend(v.split('\n').map(|s| s.to_string()));
                    have_patterns = true;
                }
                "file" => {
                    read_pattern_file(&v, &mut patterns);
                    have_patterns = true;
                }
                "ignore-case" => o.ignore_case = true,
                "no-ignore-case" => o.ignore_case = false,
                "word-regexp" => o.word = true,
                "line-regexp" => o.line = true,
                "null-data" => o.null_data = true,
                "no-messages" => o.no_messages = true,
                "invert-match" => o.invert = true,
                "version" => {
                    println!("grep (uutils-extra) {}", VERSION);
                    std::process::exit(0);
                }
                "help" => {
                    help();
                    std::process::exit(0);
                }
                "max-count" => o.max_count = Some(parse_num("max count", &v)),
                "byte-offset" => o.byte_offset = true,
                "line-number" => o.line_number = true,
                "no-line-number" => o.line_number = false,
                "line-buffered" => o.line_buffered = true,
                "with-filename" => o.with_filename = Some(true),
                "no-filename" => o.with_filename = Some(false),
                "label" => o.label = v,
                "only-matching" => o.only = true,
                "quiet" | "silent" => o.quiet = true,
                "binary-files" => {
                    o.binary = match v.as_str() {
                        "binary" => Binary::Binary,
                        "text" => Binary::Text,
                        "without-match" => Binary::WithoutMatch,
                        _ => die(&format!("invalid argument '{}' for '--binary-files'", v)),
                    }
                }
                "text" => o.binary = Binary::Text,
                "directories" => {
                    o.dirs = match v.as_str() {
                        "read" => DirAction::Read,
                        "skip" => DirAction::Skip,
                        "recurse" => DirAction::Recurse,
                        _ => die(&format!("invalid argument '{}' for '--directories'", v)),
                    }
                }
                "devices" => {
                    o.devices_skip = match v.as_str() {
                        "read" => false,
                        "skip" => true,
                        _ => die(&format!("invalid argument '{}' for '--devices'", v)),
                    }
                }
                "recursive" => o.dirs = DirAction::Recurse,
                "dereference-recursive" => {
                    o.dirs = DirAction::Recurse;
                    o.deref_recursive = true;
                }
                "include" => o.include.push(v),
                "exclude" => o.exclude.push(v),
                "exclude-from" => match fs::read_to_string(&v) {
                    Ok(s) => o.exclude.extend(s.lines().filter(|l| !l.is_empty()).map(String::from)),
                    Err(e) => {
                        eprintln!("grep: {}: {}", v, io_msg(&e));
                        std::process::exit(2);
                    }
                },
                "exclude-dir" => o.exclude_dir.push(v),
                "files-without-match" => {
                    o.files_without = true;
                    o.files_with = false;
                }
                "files-with-matches" => {
                    o.files_with = true;
                    o.files_without = false;
                }
                "count" => o.count = true,
                "initial-tab" => o.initial_tab = true,
                "null" => o.null = true,
                "before-context" => before = Some(parse_num("context length", &v) as usize),
                "after-context" => after = Some(parse_num("context length", &v) as usize),
                "context" => context = Some(parse_num("context length", &v) as usize),
                "group-separator" => o.group_sep = Some(v),
                "no-group-separator" => o.group_sep = None,
                "color" | "colour" => color_when = Some(val.unwrap_or_else(|| "auto".into())),
                "binary" => {}
                _ => unreachable!(),
            }
            continue;
        }
        // short options cluster
        let chars: Vec<char> = arg[1..].chars().collect();
        let mut j = 0;
        let mut digits = String::new();
        while j < chars.len() {
            let c = chars[j];
            j += 1;
            if c.is_ascii_digit() {
                digits.push(c);
                continue;
            } else if !digits.is_empty() {
                context = Some(digits.parse().unwrap_or(usize::MAX));
                digits.clear();
            }
            let takes = matches!(c, 'e' | 'f' | 'm' | 'A' | 'B' | 'C' | 'd' | 'D');
            let val = if takes {
                let rest: String = chars[j..].iter().collect();
                j = chars.len();
                if !rest.is_empty() {
                    rest
                } else if i < args.len() {
                    i += 1;
                    args[i - 1].clone()
                } else {
                    die(&format!("option requires an argument -- '{}'", c));
                }
            } else {
                String::new()
            };
            match c {
                'E' => o.syntax = Syntax::Extended,
                'F' => o.syntax = Syntax::Fixed,
                'G' => o.syntax = Syntax::Basic,
                'P' => o.syntax = Syntax::Perl,
                'e' => {
                    patterns.extend(val.split('\n').map(|s| s.to_string()));
                    have_patterns = true;
                }
                'f' => {
                    read_pattern_file(&val, &mut patterns);
                    have_patterns = true;
                }
                'i' | 'y' => o.ignore_case = true,
                'w' => o.word = true,
                'x' => o.line = true,
                'z' => o.null_data = true,
                's' => o.no_messages = true,
                'v' => o.invert = true,
                'V' => {
                    println!("grep (uutils-extra) {}", VERSION);
                    std::process::exit(0);
                }
                'm' => o.max_count = Some(parse_num("max count", &val)),
                'b' => o.byte_offset = true,
                'n' => o.line_number = true,
                'H' => o.with_filename = Some(true),
                'h' => o.with_filename = Some(false),
                'o' => o.only = true,
                'q' => o.quiet = true,
                'a' => o.binary = Binary::Text,
                'I' => o.binary = Binary::WithoutMatch,
                'd' => {
                    o.dirs = match val.as_str() {
                        "read" => DirAction::Read,
                        "skip" => DirAction::Skip,
                        "recurse" => DirAction::Recurse,
                        _ => die(&format!("invalid argument '{}' for '--directories'", val)),
                    }
                }
                'D' => {
                    o.devices_skip = match val.as_str() {
                        "read" => false,
                        "skip" => true,
                        _ => die(&format!("invalid argument '{}' for '--devices'", val)),
                    }
                }
                'r' => o.dirs = DirAction::Recurse,
                'R' => {
                    o.dirs = DirAction::Recurse;
                    o.deref_recursive = true;
                }
                'L' => {
                    o.files_without = true;
                    o.files_with = false;
                }
                'l' => {
                    o.files_with = true;
                    o.files_without = false;
                }
                'c' => o.count = true,
                'T' => o.initial_tab = true,
                'Z' => o.null = true,
                'A' => after = Some(parse_num("context length", &val) as usize),
                'B' => before = Some(parse_num("context length", &val) as usize),
                'C' => context = Some(parse_num("context length", &val) as usize),
                'U' | 'u' => {}
                _ => die(&format!("invalid option -- '{}'", c)),
            }
        }
        if !digits.is_empty() {
            context = Some(digits.parse().unwrap_or(usize::MAX));
        }
    }

    if !have_patterns {
        if operands.is_empty() {
            die("no pattern given");
        }
        let p = operands.remove(0);
        patterns.extend(p.split('\n').map(|s| s.to_string()));
    }
    o.context_given = after.is_some() || before.is_some() || context.is_some();
    o.after = after.or(context).unwrap_or(0);
    o.before = before.or(context).unwrap_or(0);
    o.color = match color_when.as_deref() {
        None => false,
        Some("always") | Some("yes") | Some("force") => true,
        Some("never") | Some("no") | Some("none") => false,
        Some("auto") | Some("tty") | Some("if-tty") => {
            (unsafe { libc::isatty(libc::STDOUT_FILENO) != 0 })
                && env::var("TERM").map(|t| t != "dumb").unwrap_or(false)
        }
        Some(w) => die(&format!("invalid argument '{}' for '--color'", w)),
    };
    (o, patterns, operands)
}

// ---- Pattern translation ----------------------------------------------------------------

fn push_literal(out: &mut String, c: char) {
    if is_meta(c) {
        out.push('\\');
    }
    out.push(c);
}

fn is_meta(c: char) -> bool {
    matches!(
        c,
        '\\' | '.' | '+' | '*' | '?' | '(' | ')' | '|' | '[' | ']' | '{' | '}' | '^' | '$' | '#' | '&' | '-' | '~'
    )
}

// Copies a POSIX bracket expression starting at `chars[i] == '['` into regex-crate syntax.
// Returns the index after the closing ']'.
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
                return Err("Unmatched [, [^, [:, [., or [=".into());
            }
            let inner: String = chars[i + 2..k].iter().collect();
            if kind == ':' {
                out.push_str("[:");
                out.push_str(&inner);
                out.push_str(":]");
            } else {
                // [=c=] and [.c.]: the literal character(s)
                for ch in inner.chars() {
                    out.push('\\');
                    out.push(ch);
                }
            }
            i = k + 2;
            continue;
        }
        if c == '-' {
            // range operator, unless first/last in the bracket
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
    Err("Unmatched [, [^, [:, [., or [=".into())
}

// `i` is just after '{'; returns the index after the closing brace of a valid interval.
fn valid_interval(chars: &[char], i: usize, basic: bool) -> Option<usize> {
    let mut k = i;
    let mut seen_digit = false;
    while k < chars.len() && chars[k].is_ascii_digit() {
        k += 1;
        seen_digit = true;
    }
    if k < chars.len() && chars[k] == ',' {
        k += 1;
        while k < chars.len() && chars[k].is_ascii_digit() {
            k += 1;
        }
    }
    if !seen_digit && !(i < chars.len() && chars[i] == ',') {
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

/// Converts a POSIX BRE/ERE (with GNU extensions) to regex-crate syntax.
fn translate(p: &str, basic: bool) -> Result<String, String> {
    let chars: Vec<char> = p.chars().collect();
    let mut out = String::with_capacity(p.len() + 8);
    let mut i = 0;
    // true when the next token is at the start of an expression (for literal * and ^)
    let mut at_start = true;
    while i < chars.len() {
        let c = chars[i];
        let start_here = at_start;
        at_start = false;
        match c {
            '\\' => {
                i += 1;
                let Some(&n) = chars.get(i) else {
                    return Err("Trailing backslash".into());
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
                    'w' | 'W' | 's' | 'S' | 'b' | 'B' | 'd' | 'D' => {
                        out.push('\\');
                        out.push(n);
                    }
                    '1'..='9' => {
                        out.push('\\');
                        out.push(n);
                    }
                    'n' => out.push('\n'),
                    't' => out.push('\t'),
                    _ => push_literal(&mut out, n),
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
    let (mut i, mut in_class) = (0, false);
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
    // patterns with back-references: one engine per pattern (group numbers stay local)
    Bt(Vec<bt::Bt>),
}

impl Matcher {
    fn find_at(&self, s: &[u8], at: usize) -> Option<(usize, usize)> {
        match self {
            Matcher::Re(r) => r.find_at(s, at).map(|m| (m.start(), m.end())),
            Matcher::Bt(v) => v
                .iter()
                .filter_map(|b| b.find_at(s, at).and_then(|c| c[0]))
                .min_by(|a, b| a.0.cmp(&b.0).then(b.1.cmp(&a.1))),
        }
    }
    fn is_match(&self, s: &[u8]) -> bool {
        match self {
            Matcher::Re(r) => r.is_match(s),
            Matcher::Bt(_) => self.find_at(s, 0).is_some(),
        }
    }
}

fn build_regex(patterns: &[String], o: &Opts) -> Option<Matcher> {
    if patterns.is_empty() {
        return None;
    }
    let mut alts = Vec::with_capacity(patterns.len());
    for p in patterns {
        let t = match o.syntax {
            Syntax::Fixed => regex::escape(p),
            Syntax::Perl => p.clone(),
            Syntax::Basic | Syntax::Extended => match translate(p, o.syntax == Syntax::Basic) {
                Ok(t) => t,
                Err(e) => {
                    eprintln!("grep: {}", e);
                    std::process::exit(2);
                }
            },
        };
        alts.push(t);
    }
    if alts.iter().any(|a| has_backref(a)) {
        let mut v = Vec::new();
        for a in &alts {
            let a = if o.line { format!("^(?:{})$", a) } else { a.clone() };
            match bt::Bt::new(&a, o.ignore_case, o.null_data, false) {
                Ok(b) => v.push(b),
                Err(e) => {
                    eprintln!("grep: {}", e);
                    std::process::exit(2);
                }
            }
        }
        return Some(Matcher::Bt(v));
    }
    let mut pat = if alts.len() == 1 {
        alts.pop().unwrap()
    } else {
        alts.iter().map(|a| format!("(?:{})", a)).collect::<Vec<_>>().join("|")
    };
    if o.line {
        pat = format!("^(?:{})$", pat);
    }
    let mut b = RegexBuilder::new(&pat);
    b.case_insensitive(o.ignore_case).size_limit(1 << 28).dfa_size_limit(1 << 28);
    if o.null_data {
        b.multi_line(true);
    }
    match b.build() {
        Ok(r) => Some(Matcher::Re(r)),
        Err(e) => {
            let msg = e.to_string();
            let short = msg.lines().last().unwrap_or(&msg).trim().trim_start_matches("error: ").to_string();
            eprintln!("grep: {}", short);
            std::process::exit(2);
        }
    }
}

// ---- Matching ---------------------------------------------------------------------------

fn char_before(s: &[u8], i: usize) -> Option<char> {
    if i == 0 {
        return None;
    }
    let mut k = i - 1;
    while k > 0 && (s[k] & 0xC0) == 0x80 && i - k < 4 {
        k -= 1;
    }
    std::str::from_utf8(&s[k..i]).ok().and_then(|x| x.chars().next_back()).or(Some(s[i - 1] as char))
}

fn char_after(s: &[u8], i: usize) -> Option<char> {
    if i >= s.len() {
        return None;
    }
    let end = (i + 4).min(s.len());
    for e in (i + 1..=end).rev() {
        if let Ok(x) = std::str::from_utf8(&s[i..e]) {
            return x.chars().next();
        }
    }
    Some(s[i] as char)
}

fn is_word(c: Option<char>) -> bool {
    matches!(c, Some(c) if c.is_alphanumeric() || c == '_')
}

/// Finds the next match at or after `start`, honouring -w (whole-word) semantics.
fn find_at(re: &Matcher, line: &[u8], start: usize, word: bool) -> Option<(usize, usize)> {
    let mut pos = start;
    while pos <= line.len() {
        let (s, e) = re.find_at(line, pos)?;
        if !word {
            return Some((s, e));
        }
        if !is_word(char_before(line, s)) {
            if !is_word(char_after(line, e)) {
                return Some((s, e));
            }
            // a shorter match at the same start may end on a word boundary
            let mut end = e;
            while end > s {
                end -= 1;
                match re.find_at(&line[..end], s) {
                    Some((s2, e2)) if s2 == s => {
                        if !is_word(char_after(line, e2)) {
                            return Some((s, e2));
                        }
                        end = e2;
                    }
                    _ => break,
                }
            }
        }
        pos = s + 1;
        while pos < line.len() && (line[pos] & 0xC0) == 0x80 {
            pos += 1;
        }
    }
    None
}

// ---- Output -----------------------------------------------------------------------------

fn colored(out: &mut impl Write, color: bool, code: &str, text: &[u8]) -> io::Result<()> {
    if color && !code.is_empty() {
        write!(out, "\x1b[{}m\x1b[K", code)?;
        out.write_all(text)?;
        write!(out, "\x1b[m\x1b[K")
    } else {
        out.write_all(text)
    }
}

struct Ctx<'a> {
    o: &'a Opts,
    re: Option<Matcher>,
    w: io::BufWriter<io::Stdout>,
    flush_each: bool,
    show_name: bool,
    printed_something: bool,
    errors: bool,
}

impl<'a> Ctx<'a> {
    fn selected(&self, line: &[u8]) -> bool {
        let m = match &self.re {
            None => false,
            Some(r) => {
                if self.o.word {
                    find_at(r, line, 0, true).is_some()
                } else {
                    r.is_match(line)
                }
            }
        };
        m != self.o.invert
    }

    fn line_done(&mut self) -> io::Result<()> {
        if self.flush_each {
            self.w.flush()?;
        }
        Ok(())
    }

    fn name_sep(&mut self, name: &str, sep: u8) -> io::Result<()> {
        let o = self.o;
        colored(&mut self.w, o.color, &o.colors.fname, name.as_bytes())?;
        if o.null {
            self.w.write_all(b"\0")
        } else {
            colored(&mut self.w, o.color, &o.colors.se, &[sep])
        }
    }

    fn prefix(&mut self, name: &str, lineno: u64, offset: u64, sep: u8) -> io::Result<()> {
        let o = self.o;
        let c = o.color;
        if self.show_name {
            self.name_sep(name, sep)?;
        }
        if o.line_number {
            let s = lineno.to_string();
            colored(&mut self.w, c, &o.colors.ln, s.as_bytes())?;
            colored(&mut self.w, c, &o.colors.se, &[sep])?;
        }
        if o.byte_offset {
            let s = offset.to_string();
            colored(&mut self.w, c, &o.colors.bn, s.as_bytes())?;
            colored(&mut self.w, c, &o.colors.se, &[sep])?;
        }
        if o.initial_tab && (self.show_name || o.line_number || o.byte_offset) {
            self.w.write_all(b"\t")?;
        }
        Ok(())
    }

    fn eol(&self) -> u8 {
        if self.o.null_data {
            0
        } else {
            b'\n'
        }
    }

    fn print_line(&mut self, name: &str, lineno: u64, offset: u64, line: &[u8], matched: bool) -> io::Result<()> {
        let sep = if matched { b':' } else { b'-' };
        let eol = self.eol();
        let o = self.o;
        let re = self.re.clone();
        if o.only {
            let Some(re) = re.filter(|_| matched && !o.invert) else { return Ok(()) };
            let mut pos = 0;
            while pos <= line.len() {
                let Some((s, e)) = find_at(&re, line, pos, o.word) else { break };
                if e == s {
                    pos = e + 1;
                    continue;
                }
                self.prefix(name, lineno, offset + s as u64, sep)?;
                colored(&mut self.w, o.color, &o.colors.mt, &line[s..e])?;
                self.w.write_all(&[eol])?;
                self.line_done()?;
                pos = e;
            }
            return Ok(());
        }
        self.prefix(name, lineno, offset, sep)?;
        match re {
            Some(re) if o.color && matched && !o.invert => {
                let (mut pos, mut last) = (0, 0);
                while pos <= line.len() {
                    let Some((s, e)) = find_at(&re, line, pos, o.word) else { break };
                    if e == s {
                        pos = e + 1;
                        continue;
                    }
                    self.w.write_all(&line[last..s])?;
                    colored(&mut self.w, true, &o.colors.mt, &line[s..e])?;
                    last = e;
                    pos = e;
                }
                self.w.write_all(&line[last..])?;
            }
            _ => self.w.write_all(line)?,
        }
        self.w.write_all(&[eol])?;
        self.line_done()
    }

    fn separator(&mut self) -> io::Result<()> {
        if let Some(s) = &self.o.group_sep {
            colored(&mut self.w, self.o.color, &self.o.colors.se, s.as_bytes())?;
            self.w.write_all(b"\n")?;
        }
        Ok(())
    }

    /// Searches one input. Returns Ok(true) if a line was selected.
    fn search<R: Read>(&mut self, input: R, name: &str) -> io::Result<bool> {
        let o = self.o;
        let mut rd = BufReader::with_capacity(64 * 1024, input);
        let eol = self.eol();
        let mut binary = false;
        if o.binary != Binary::Text && !o.null_data {
            binary = rd.fill_buf()?.contains(&0);
            if binary && o.binary == Binary::WithoutMatch {
                return Ok(false);
            }
        }
        let listing = o.files_with || o.files_without || o.count || o.quiet;
        let context = !listing && o.context_given;
        let mut before: VecDeque<(u64, u64, Vec<u8>)> = VecDeque::new();
        let mut after_left = 0usize;
        let mut last_printed: Option<u64> = None;
        let mut count: u64 = 0;
        let mut lineno: u64 = 0;
        let mut offset: u64 = 0;
        let mut buf = Vec::with_capacity(256);
        let mut trailing_only = false;
        loop {
            buf.clear();
            let n = rd.read_until(eol, &mut buf)?;
            if n == 0 {
                break;
            }
            lineno += 1;
            let line_off = offset;
            offset += n as u64;
            let line: &[u8] = if buf.last() == Some(&eol) { &buf[..buf.len() - 1] } else { &buf[..] };
            let selected = self.selected(line);
            if trailing_only {
                // -m reached: GNU grep still prints the trailing context
                if after_left > 0 && !selected {
                    after_left -= 1;
                    self.print_line(name, lineno, line_off, line, false)?;
                    continue;
                }
                break;
            }
            if !selected {
                if context {
                    if after_left > 0 {
                        after_left -= 1;
                        self.print_line(name, lineno, line_off, line, false)?;
                        last_printed = Some(lineno);
                    } else if o.before > 0 {
                        before.push_back((lineno, line_off, line.to_vec()));
                        if before.len() > o.before {
                            before.pop_front();
                        }
                    }
                }
                continue;
            }
            count += 1;
            if o.quiet {
                return Ok(true);
            }
            if o.files_with {
                break;
            }
            if !listing {
                if binary {
                    self.w.flush()?;
                    println!("grep: {}: binary file matches", name);
                    return Ok(true);
                }
                if context {
                    let first = before.front().map(|b| b.0).unwrap_or(lineno);
                    let contiguous = matches!(last_printed, Some(lp) if lp + 1 >= first);
                    if self.printed_something && !contiguous {
                        self.separator()?;
                    }
                    for (ln, off, l) in std::mem::take(&mut before) {
                        self.print_line(name, ln, off, &l, false)?;
                    }
                    after_left = o.after;
                }
                self.print_line(name, lineno, line_off, line, true)?;
                self.printed_something = true;
                last_printed = Some(lineno);
            }
            if let Some(m) = o.max_count {
                if count >= m {
                    if context && after_left > 0 {
                        trailing_only = true;
                        continue;
                    }
                    break;
                }
            }
        }
        if o.count {
            if self.show_name {
                self.name_sep(name, b':')?;
            }
            writeln!(self.w, "{}", count)?;
            self.line_done()?;
        }
        if (o.files_with && count > 0) || (o.files_without && count == 0) {
            colored(&mut self.w, o.color, &o.colors.fname, name.as_bytes())?;
            self.w.write_all(if o.null { b"\0" } else { b"\n" })?;
            self.line_done()?;
        }
        Ok(count > 0)
    }

    fn report(&mut self, name: &str, e: &io::Error) {
        self.errors = true;
        if !self.o.no_messages {
            let _ = self.w.flush();
            eprintln!("grep: {}: {}", name, io_msg(e));
        }
    }

    fn search_path(&mut self, path: &Path, name: &str, found: &mut bool) -> io::Result<()> {
        match fs::File::open(path) {
            Ok(f) => match self.search(f, name) {
                Ok(true) => {
                    *found = true;
                    if self.o.quiet {
                        self.w.flush()?;
                        std::process::exit(0);
                    }
                }
                Ok(false) => {}
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Err(e),
                Err(e) => self.report(name, &e),
            },
            Err(e) => self.report(name, &e),
        }
        Ok(())
    }

    fn walk(&mut self, dir: &Path, strip_dot: bool, found: &mut bool) -> io::Result<()> {
        let mut entries: Vec<PathBuf> = match fs::read_dir(dir) {
            Ok(rd) => rd.filter_map(|e| e.ok()).map(|e| e.path()).collect(),
            Err(e) => {
                self.report(&display(dir, strip_dot), &e);
                return Ok(());
            }
        };
        entries.sort();
        for p in entries {
            let lmeta = match fs::symlink_metadata(&p) {
                Ok(m) => m,
                Err(e) => {
                    self.report(&display(&p, strip_dot), &e);
                    continue;
                }
            };
            let meta = if lmeta.file_type().is_symlink() {
                if !self.o.deref_recursive {
                    continue;
                }
                match fs::metadata(&p) {
                    Ok(m) => m,
                    Err(e) => {
                        self.report(&display(&p, strip_dot), &e);
                        continue;
                    }
                }
            } else {
                lmeta
            };
            if meta.is_dir() {
                if !dir_excluded(self.o, &p) {
                    self.walk(&p, strip_dot, found)?;
                }
                continue;
            }
            if is_device(&meta.file_type()) || !file_selected(self.o, &p, false) {
                continue; // GNU grep skips devices while recursing
            }
            self.search_path(&p, &display(&p, strip_dot), found)?;
        }
        Ok(())
    }
}

// ---- Files ------------------------------------------------------------------------------

fn glob_match(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si) = (0usize, 0usize);
    let (mut star_p, mut star_s) = (usize::MAX, 0usize);
    while si < s.len() {
        if pi < p.len() {
            match p[pi] {
                b'*' => {
                    star_p = pi;
                    star_s = si;
                    pi += 1;
                    continue;
                }
                b'?' => {
                    pi += 1;
                    si += 1;
                    continue;
                }
                b'[' => match class_match(p, pi, s[si]) {
                    Some((true, next)) => {
                        pi = next;
                        si += 1;
                        continue;
                    }
                    Some((false, _)) => {}
                    None if s[si] == b'[' => {
                        pi += 1;
                        si += 1;
                        continue;
                    }
                    None => {}
                },
                b'\\' if pi + 1 < p.len() => {
                    if p[pi + 1] == s[si] {
                        pi += 2;
                        si += 1;
                        continue;
                    }
                }
                c if c == s[si] => {
                    pi += 1;
                    si += 1;
                    continue;
                }
                _ => {}
            }
        }
        if star_p != usize::MAX {
            pi = star_p + 1;
            star_s += 1;
            si = star_s;
            continue;
        }
        return false;
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

fn class_match(p: &[u8], start: usize, c: u8) -> Option<(bool, usize)> {
    let mut i = start + 1;
    let neg = i < p.len() && (p[i] == b'!' || p[i] == b'^');
    if neg {
        i += 1;
    }
    let mut ok = false;
    let mut first = true;
    while i < p.len() {
        if p[i] == b']' && !first {
            return Some((ok != neg, i + 1));
        }
        first = false;
        let lo = p[i];
        if i + 2 < p.len() && p[i + 1] == b'-' && p[i + 2] != b']' {
            ok |= lo <= c && c <= p[i + 2];
            i += 3;
        } else {
            ok |= lo == c;
            i += 1;
        }
    }
    None
}

fn base_name(p: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt;
    p.file_name().map(|n| n.as_bytes().to_vec()).unwrap_or_else(|| p.as_os_str().as_bytes().to_vec())
}

fn file_selected(o: &Opts, path: &Path, command_line: bool) -> bool {
    use std::os::unix::ffi::OsStrExt;
    let name = base_name(path);
    let full = path.as_os_str().as_bytes();
    let m = |g: &String| glob_match(g.as_bytes(), &name) || (command_line && glob_match(g.as_bytes(), full));
    if o.exclude.iter().any(m) {
        return false;
    }
    o.include.is_empty() || o.include.iter().any(m)
}

fn dir_excluded(o: &Opts, path: &Path) -> bool {
    let name = base_name(path);
    o.exclude_dir.iter().any(|g| glob_match(g.as_bytes(), &name))
}

fn is_device(ft: &fs::FileType) -> bool {
    use std::os::unix::fs::FileTypeExt;
    ft.is_block_device() || ft.is_char_device() || ft.is_fifo() || ft.is_socket()
}

fn display(p: &Path, strip_dot: bool) -> String {
    let s = p.to_string_lossy();
    match s.strip_prefix("./") {
        Some(r) if strip_dot => r.to_string(),
        _ => s.into_owned(),
    }
}

fn run() -> io::Result<i32> {
    let (o, patterns, mut files) = parse_args();
    let re = build_regex(&patterns, &o);
    let recursive = o.dirs == DirAction::Recurse;
    let mut implicit_dot = false;
    if files.is_empty() {
        if recursive {
            files.push(".".into());
            implicit_dot = true;
        } else {
            files.push("-".into());
        }
    }
    let show_name = o.with_filename.unwrap_or(files.len() > 1 || recursive);
    let is_tty = unsafe { libc::isatty(libc::STDOUT_FILENO) != 0 };
    let mut ctx = Ctx {
        o: &o,
        re,
        w: io::BufWriter::with_capacity(64 * 1024, io::stdout()),
        flush_each: o.line_buffered || is_tty,
        show_name,
        printed_something: false,
        errors: false,
    };
    let mut found = false;
    for f in &files {
        if f == "-" {
            let label = o.label.clone();
            let stdin = io::stdin();
            match ctx.search(stdin.lock(), &label) {
                Ok(true) => {
                    found = true;
                    if o.quiet {
                        ctx.w.flush()?;
                        return Ok(0);
                    }
                }
                Ok(false) => {}
                Err(e) if e.kind() == io::ErrorKind::BrokenPipe => return Err(e),
                Err(e) => ctx.report(&label, &e),
            }
            continue;
        }
        let path = Path::new(f);
        let meta = match fs::metadata(path) {
            Ok(m) => m,
            Err(e) => {
                ctx.report(f, &e);
                continue;
            }
        };
        if meta.is_dir() {
            match o.dirs {
                DirAction::Skip => {}
                DirAction::Read => {
                    ctx.errors = true;
                    if !o.no_messages {
                        ctx.w.flush()?;
                        eprintln!("grep: {}: Is a directory", f);
                    }
                }
                DirAction::Recurse => {
                    if implicit_dot || !dir_excluded(&o, path) {
                        ctx.walk(path, implicit_dot, &mut found)?;
                    }
                }
            }
            continue;
        }
        if (o.devices_skip && is_device(&meta.file_type())) || !file_selected(&o, path, true) {
            continue;
        }
        ctx.search_path(path, f, &mut found)?;
    }
    ctx.w.flush()?;
    if ctx.errors && !(o.quiet && found) {
        return Ok(2);
    }
    Ok(if found { 0 } else { 1 })
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    match run() {
        Ok(code) => std::process::exit(code),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => std::process::exit(2),
        Err(e) => {
            eprintln!("grep: {}", io_msg(&e));
            std::process::exit(2);
        }
    }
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

#[cfg(test)]
mod tests {
    use super::*;

    fn t(p: &str, basic: bool) -> String {
        translate(p, basic).unwrap()
    }

    #[test]
    fn bre_translation() {
        assert_eq!(t(r"a\(b\)c", true), "a(b)c");
        assert_eq!(t(r"a+b", true), r"a\+b");
        assert_eq!(t(r"a\+b", true), "a+b");
        assert_eq!(t(r"x\{2,3\}", true), "x{2,3}");
        assert_eq!(t(r"a\|b", true), "a|b");
        assert_eq!(t("*a", true), r"\*a");
        assert_eq!(t("a^b$", true), r"a\^b$");
        assert_eq!(t("a$b", true), r"a\$b");
    }

    #[test]
    fn ere_translation() {
        assert_eq!(t("a{x", false), r"a\{x");
        assert_eq!(t("a{2}", false), "a{2}");
        assert_eq!(t("(a|b)+", false), "(a|b)+");
        assert_eq!(t(r"\<foo\>", false), r"\b{start}foo\b{end}");
    }

    #[test]
    fn brackets() {
        assert_eq!(t("[]a]", true), r"[\]a]");
        assert_eq!(t("[^]a]", true), r"[^\]a]");
        assert_eq!(t("[[:digit:]x-]", true), r"[[:digit:]x\-]");
        assert_eq!(t(r"[\]", true), r"[\\]");
        assert!(Regex::new(&t("[a&&b]", false)).is_ok());
    }

    #[test]
    fn word_matching() {
        let re = Matcher::Re(Regex::new("foo").unwrap());
        assert_eq!(find_at(&re, b"foobar foo", 0, true), Some((7, 10)));
        assert_eq!(find_at(&re, b"foobar", 0, true), None);
        let re = Matcher::Re(Regex::new("@x").unwrap());
        assert_eq!(find_at(&re, b"a @x b", 0, true), Some((2, 4)));
        let re = Matcher::Re(Regex::new("fo*").unwrap());
        assert_eq!(find_at(&re, b"foo fooo", 0, true), Some((0, 3)));
    }

    #[test]
    fn globs() {
        assert!(glob_match(b"*.rs", b"main.rs"));
        assert!(!glob_match(b"*.rs", b"main.c"));
        assert!(glob_match(b"[ab]*", b"bcd"));
        assert!(glob_match(b"*.[ch]", b"x.h"));
    }
}
