use regex::{Regex, RegexBuilder};
use std::env;
use std::fs::{self, OpenOptions};
use std::io::{self, Read, Write};
use std::path::Path;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
enum Address { Line(usize), Last, Regex(Regex) }
#[derive(Clone)]
enum Selector { All, One(Address), Range(Address, Address), Neg(Box<Selector>) }
#[derive(Clone)]
enum Command {
    Substitute { re: Regex, replacement: String, global: bool, nth: usize },
    Delete, Print, PrintFirst, Quit(Option<i32>), Append(String), Insert(String), Change(String),
    Number, Translate(Vec<char>, Vec<char>),
}
#[derive(Clone)]
struct ScriptCommand { selector: Selector, command: Command, active: bool, change_done: bool }
#[derive(Default)]
struct Options { quiet: bool, extended: bool, in_place: Option<String>, expressions: Vec<String>, script_files: Vec<String>, files: Vec<String> }
#[derive(Clone)]
struct InputLine { text: String, newline: bool }

pub fn main() { std::process::exit(run()); }

fn run() -> i32 {
    let mut opt = Options::default();
    if let Err(e) = parse_args(&mut opt) { eprintln!("sed: {e}"); return 2; }
    let mut scripts = opt.expressions.clone();
    for f in &opt.script_files {
        match fs::read_to_string(f) { Ok(s) => scripts.push(s), Err(e) => { eprintln!("sed: {f}: {e}"); return 2; } }
    }
    if scripts.is_empty() { eprintln!("sed: missing script"); return 2; }
    let source = scripts.join("\n");
    let parsed = match parse_script(&source, opt.extended) { Ok(v) => v, Err(e) => { eprintln!("sed: {e}"); return 2; } };
    if opt.in_place.is_some() && opt.files.is_empty() { eprintln!("sed: -i requires input files"); return 2; }
    if opt.in_place.is_some() && opt.files.iter().any(|f| f == "-") { eprintln!("sed: cannot edit standard input in place"); return 2; }

    if opt.in_place.is_some() {
        let suffix = opt.in_place.as_deref().unwrap_or("");
        for file in &opt.files {
            let data = match fs::read(file) { Ok(v) => v, Err(e) => { eprintln!("sed: {file}: {e}"); return 2; } };
            let lines = split_lines(&data);
            let output = process(&lines, &parsed, opt.quiet);
            if !suffix.is_empty() {
                let backup = format!("{file}{suffix}");
                if let Err(e) = fs::copy(file, &backup) { eprintln!("sed: {backup}: {e}"); return 2; }
            }
            if let Err(e) = atomic_write(file, output.as_bytes()) { eprintln!("sed: {file}: {e}"); return 2; }
        }
        return 0;
    }

    let mut lines = Vec::new();
    if opt.files.is_empty() {
        let mut data = Vec::new();
        if let Err(e) = io::stdin().read_to_end(&mut data) { eprintln!("sed: stdin: {e}"); return 2; }
        lines = split_lines(&data);
    } else {
        for file in &opt.files {
            let mut data = Vec::new();
            let result = if file == "-" { io::stdin().read_to_end(&mut data).map(|_| ()) } else { fs::File::open(file).and_then(|mut f| f.read_to_end(&mut data).map(|_| ())) };
            if let Err(e) = result { eprintln!("sed: {file}: {e}"); return 2; }
            lines.extend(split_lines(&data));
        }
    }
    print!("{}", process(&lines, &parsed, opt.quiet));
    0
}

fn atomic_write(path: &str, data: &[u8]) -> io::Result<()> {
    let p = Path::new(path);
    let tmp = p.with_extension(format!("sed-tmp-{}", std::process::id()));
    { let mut f = OpenOptions::new().write(true).create(true).truncate(true).open(&tmp)?; f.write_all(data)?; f.sync_all()?; }
    fs::rename(&tmp, p)
}

fn split_lines(data: &[u8]) -> Vec<InputLine> {
    if data.is_empty() { return Vec::new(); }
    let mut out = Vec::new(); let mut start = 0;
    for (i, b) in data.iter().enumerate() { if *b == b'\n' { out.push(InputLine { text: String::from_utf8_lossy(&data[start..i]).into_owned(), newline: true }); start = i + 1; } }
    if start < data.len() { out.push(InputLine { text: String::from_utf8_lossy(&data[start..]).into_owned(), newline: false }); }
    out
}

fn parse_args(o: &mut Options) -> Result<(), String> {
    let a: Vec<String> = env::args().skip(1).collect(); let mut i = 0; let mut have_script = false;
    while i < a.len() {
        let s = &a[i];
        match s.as_str() {
            "--" => { i += 1; while i < a.len() { if !have_script { o.expressions.push(a[i].clone()); have_script = true; } else { o.files.push(a[i].clone()); } i += 1; } break; }
            "-n" | "--quiet" | "--silent" => o.quiet = true,
            "-E" | "-r" | "--regexp-extended" => o.extended = true,
            "-i" | "--in-place" => o.in_place = Some(String::new()),
            "-e" => { i += 1; let v = a.get(i).ok_or("-e requires an expression")?; o.expressions.push(v.clone()); have_script = true; }
            "-f" => { i += 1; let v = a.get(i).ok_or("-f requires a script file")?; o.script_files.push(v.clone()); have_script = true; }
            "-h" | "--help" => { help(); std::process::exit(0); }
            "-V" | "--version" => { println!("sed {}", VERSION); std::process::exit(0); }
            x if x.starts_with("-i") && x.len() > 2 => o.in_place = Some(x[2..].to_string()),
            x if x.starts_with("-e") && x.len() > 2 => { o.expressions.push(x[2..].to_string()); have_script = true; }
            x if x.starts_with("-f") && x.len() > 2 => { o.script_files.push(x[2..].to_string()); have_script = true; }
            x if x.starts_with('-') && x != "-" => return Err(format!("unknown option: {x}")),
            _ if !have_script => { o.expressions.push(s.clone()); have_script = true; }
            _ => o.files.push(s.clone()),
        }
        i += 1;
    }
    Ok(())
}

// Split commands only at unescaped top-level separators; delimiters inside s/// and y/// are preserved.
fn split_script(src: &str) -> Vec<String> {
    let mut out = Vec::new(); let mut cur = String::new(); let mut escaped = false; let mut delim: Option<char> = None; let mut command = ' ';
    for c in src.chars() {
        if let Some(d) = delim {
            cur.push(c);
            if escaped { escaped = false; } else if c == '\\' { escaped = true; } else if c == d { delim = None; }
            continue;
        }
        if escaped { cur.push(c); escaped = false; continue; }
        if c == '\\' { cur.push(c); escaped = true; continue; }
        if command == ' ' && matches!(c, 's' | 'y') { command = c; cur.push(c); continue; }
        if command != ' ' && cur.chars().count() == 1 { delim = Some(c); cur.push(c); continue; }
        if c == ';' || c == '\n' { if !cur.trim().is_empty() { out.push(cur.trim().to_string()); } cur.clear(); command = ' '; }
        else { cur.push(c); if !c.is_whitespace() && command == ' ' { /* command is parsed below */ } }
    }
    if !cur.trim().is_empty() { out.push(cur.trim().to_string()); }
    out
}

fn parse_script(src: &str, extended: bool) -> Result<Vec<ScriptCommand>, String> {
    let mut out = Vec::new();
    for raw in split_script(src) {
        let (selector, expr) = parse_selector(&raw, extended)?;
        let command = parse_command(expr.trim(), extended)?;
        out.push(ScriptCommand { selector, command, active: false, change_done: false });
    }
    Ok(out)
}

fn parse_selector<'a>(s: &'a str, ext: bool) -> Result<(Selector, &'a str), String> {
    let s = s.trim_start(); let (neg, s) = if let Some(v) = s.strip_prefix('!') { (true, v.trim_start()) } else { (false, s) };
    if s.is_empty() { return Err("missing command".into()); }
    let starts_addr = s.starts_with('$') || s.starts_with('/') || s.as_bytes()[0].is_ascii_digit();
    let (sel, rest) = if !starts_addr { (Selector::All, s) } else {
        let (a, n) = parse_address(s, ext)?; let r = &s[n..];
        if let Some(r2) = r.strip_prefix(',') { let (b, used) = parse_address(r2, ext)?; (Selector::Range(a, b), &r2[used..]) }
        else { (Selector::One(a), r) }
    };
    Ok((if neg { Selector::Neg(Box::new(sel)) } else { sel }, rest.trim_start()))
}

fn parse_address(s: &str, ext: bool) -> Result<(Address, usize), String> {
    if s.starts_with('$') { return Ok((Address::Last, 1)); }
    if let Some(rest) = s.strip_prefix('/') { let (p, n) = read_delimited(rest, '/')?; return Ok((Address::Regex(build_regex(&p, ext, false)?), n + 2)); }
    let n = s.bytes().take_while(|b| b.is_ascii_digit()).count();
    if n == 0 { return Err("invalid address".into()); }
    let v = s[..n].parse::<usize>().map_err(|_| "invalid line address")?;
    if v == 0 { return Err("line address must be greater than zero".into()); }
    Ok((Address::Line(v), n))
}

fn read_delimited(s: &str, d: char) -> Result<(String, usize), String> {
    let mut out = String::new(); let mut esc = false;
    for (i, c) in s.char_indices() {
        if esc { out.push('\\'); out.push(c); esc = false; }
        else if c == '\\' { esc = true; }
        else if c == d { return Ok((out, i + c.len_utf8())); }
        else { out.push(c); }
    }
    Err("unterminated expression".into())
}

fn basic_to_extended(p: &str) -> String {
    let mut out = String::new(); let mut it = p.chars().peekable();
    while let Some(c) = it.next() {
        if c == '\\' { if let Some(n) = it.next() { if matches!(n, '+' | '?' | '|' | '(' | ')' | '{' | '}') { out.push(n); } else { out.push('\\'); out.push(n); } } else { out.push('\\'); } }
        else if matches!(c, '+' | '?' | '|' | '(' | ')' | '{' | '}') { out.push('\\'); out.push(c); }
        else { out.push(c); }
    }
    out
}

fn build_regex(p: &str, ext: bool, insensitive: bool) -> Result<Regex, String> {
    // Small fallback for the common literal form: \(literal\)\1 (or ERE equivalent).
    // More complex backreferences are rejected explicitly rather than misinterpreted.
    let expanded = expand_simple_backref(p, ext);
    let source = expanded.as_deref().unwrap_or(p);
    let bytes = source.as_bytes();
    for i in 0..bytes.len().saturating_sub(1) {
        if bytes[i] == b'\\' && (b'1'..=b'9').contains(&bytes[i + 1]) {
            return Err("this sed backreference pattern is outside the small fallback's supported subset".into());
        }
    }
    let converted = if ext { source.to_string() } else { basic_to_extended(source) };
    RegexBuilder::new(&converted).case_insensitive(insensitive).build().map_err(|e| format!("invalid regex: {e}"))
}

fn expand_simple_backref(p: &str, ext: bool) -> Option<String> {
    let (open, close, reference) = if ext { ("(", ")", "\\1") } else { ("\\(", "\\)", "\\1") };
    let start = p.find(open)?;
    let body_start = start + open.len();
    let end_rel = p[body_start..].find(close)?;
    let body_end = body_start + end_rel;
    let body = &p[body_start..body_end];
    if !p[body_end + close.len()..].starts_with(reference) { return None; }
    // Only literal group contents are expanded; regex operators need a real backref engine.
    if body.chars().any(|c| ".^$*+?{}[]()|\\".contains(c)) { return None; }
    let literal = regex::escape(body);
    let mut out = String::new();
    out.push_str(&p[..start]); out.push_str(&literal); out.push_str(&literal);
    out.push_str(&p[body_end + close.len() + reference.len()..]);
    Some(out)
}

fn parse_command(s: &str, ext: bool) -> Result<Command, String> {
    if s.is_empty() { return Err("missing command".into()); }
    let c = s.chars().next().unwrap();
    match c {
        'd' if s == "d" => Ok(Command::Delete), 'p' if s == "p" => Ok(Command::Print), 'P' if s == "P" => Ok(Command::PrintFirst),
        'q' => Ok(Command::Quit(parse_exit_code(&s[1..])?)), 'Q' => Ok(Command::Quit(parse_exit_code(&s[1..])?)),
        '=' if s == "=" => Ok(Command::Number),
        'a' | 'i' | 'c' => { let t = parse_text(&s[1..])?; Ok(match c { 'a' => Command::Append(t), 'i' => Command::Insert(t), _ => Command::Change(t) }) }
        's' => parse_substitution(s, ext), 'y' => parse_translate(s),
        _ => Err(format!("unsupported or malformed command: {s}")),
    }
}
fn parse_exit_code(s: &str) -> Result<Option<i32>, String> { let t = s.trim(); if t.is_empty() { Ok(None) } else { t.parse::<i32>().map(Some).map_err(|_| "invalid quit exit status".into()) } }
fn parse_text(s: &str) -> Result<String, String> { let t = s.trim_start(); let t = t.strip_prefix('\\').unwrap_or(t); Ok(t.replace("\\n", "\n")) }

fn parse_substitution(s: &str, ext: bool) -> Result<Command, String> {
    let mut it = s.chars(); it.next(); let d = it.next().ok_or("missing substitution delimiter")?; let rest = &s[2..];
    let (pat, n1) = read_delimited(rest, d)?; let rest = &rest[n1..]; let (rep, n2) = read_delimited(rest, d)?; let flags = rest[n2..].trim();
    let mut global = false; let mut nth = 1; let mut insensitive = false;
    for f in flags.chars() { match f { 'g' => global = true, 'i' | 'I' => insensitive = true, 'p' => {}, '1'..='9' => nth = f.to_digit(10).unwrap() as usize, c if c.is_whitespace() => {}, _ => return Err(format!("unknown substitution flag '{f}'")) } }
    let re = build_regex(&pat, ext, insensitive)?;
    // Tiny replacement compatibility layer: unescaped & means whole match; \& means literal ampersand.
    let replacement = translate_replacement(&rep);
    Ok(Command::Substitute { re, replacement, global, nth })
}
fn translate_replacement(s: &str) -> String {
    let mut out = String::new(); let mut it = s.chars().peekable();
    while let Some(c) = it.next() { if c == '\\' { if let Some(n) = it.next() { if n == '&' { out.push('&'); } else if n.is_ascii_digit() { out.push('$'); out.push(n); } else { out.push('\\'); out.push(n); } } else { out.push('\\'); } } else if c == '&' { out.push_str("$0"); } else { out.push(c); } }
    out
}
fn parse_translate(s: &str) -> Result<Command, String> {
    let mut it = s.chars(); it.next(); let d = it.next().ok_or("missing translation delimiter")?; let rest = &s[2..];
    let (a, n) = read_delimited(rest, d)?; let (b, _) = read_delimited(&rest[n..], d)?;
    let from: Vec<char> = a.chars().collect(); let to: Vec<char> = b.chars().collect();
    if from.len() != to.len() { return Err("translation strings must have equal length".into()); }
    Ok(Command::Translate(from, to))
}

fn addr(a: &Address, line: &str, n: usize, last: usize) -> bool { match a { Address::Line(x) => *x == n, Address::Last => n == last, Address::Regex(r) => r.is_match(line) } }
fn selected(sel: &Selector, active: &mut bool, line: &str, n: usize, last: usize) -> bool {
    match sel {
        Selector::All => true,
        Selector::One(a) => addr(a, line, n, last),
        Selector::Range(a, b) => {
            if !*active { if !addr(a, line, n, last) { return false; } *active = true; if addr(b, line, n, last) { *active = false; } true }
            else { let yes = true; if addr(b, line, n, last) { *active = false; } yes }
        }
        Selector::Neg(inner) => !selected(inner, active, line, n, last),
    }
}
fn append_text(out: &mut String, s: &str) { out.push_str(s); if !s.ends_with('\n') { out.push('\n'); } }

fn process(lines: &[InputLine], script: &[ScriptCommand], quiet: bool) -> String {
    let mut cmds = script.to_vec(); let mut out = String::new(); let last = lines.len();
    for (idx, original) in lines.iter().enumerate() {
        let n = idx + 1; let mut pattern = original.text.clone(); let mut deleted = false; let mut explicit_print = false; let mut changed = false; let mut quit = None; let mut inserts = Vec::new(); let mut appends = Vec::new();
        for sc in &mut cmds {
            if !selected(&sc.selector, &mut sc.active, &pattern, n, last) { continue; }
            match &sc.command {
                Command::Substitute { re, replacement, global, nth } => {
                    if *global { pattern = re.replace_all(&pattern, replacement.as_str()).into_owned(); }
                    else if *nth == 1 { pattern = re.replace(&pattern, replacement.as_str()).into_owned(); }
                    else { pattern = replace_nth(re, &pattern, replacement, *nth); }
                }
                Command::Delete => { deleted = true; break; }
                Command::Print => { append_text(&mut out, &pattern); explicit_print = true; }
                Command::PrintFirst => { append_text(&mut out, pattern.split('\n').next().unwrap_or("")); explicit_print = true; }
                Command::Quit(code) => { quit = Some(*code); break; }
                Command::Append(t) => appends.push(t.clone()), Command::Insert(t) => inserts.push(t.clone()),
                Command::Change(t) => { if matches!(&sc.selector, Selector::Range(_, _)) { if !sc.change_done { append_text(&mut out, t); sc.change_done = true; } deleted = true; } else { pattern = t.clone(); changed = true; } }
                Command::Number => { append_text(&mut out, &n.to_string()); }
                Command::Translate(a, b) => { pattern = pattern.chars().map(|c| a.iter().position(|x| *x == c).map(|p| b[p]).unwrap_or(c)).collect(); }
            }
        }
        for t in inserts { append_text(&mut out, &t); }
        if !deleted && !quiet { out.push_str(&pattern); if original.newline || idx + 1 < lines.len() || changed { out.push('\n'); } }
        for t in appends { append_text(&mut out, &t); }
        if let Some(code) = quit { if let Some(c) = code { if c != 0 { /* status is returned by process in a future extension */ } } break; }
        let _ = explicit_print;
    }
    out
}
fn replace_nth(re: &Regex, input: &str, replacement: &str, nth: usize) -> String {
    let mut count = 0; let mut result = String::new(); let mut last = 0;
    for m in re.find_iter(input) { count += 1; if count == nth { result.push_str(&input[last..m.start()]); result.push_str(&re.replace(&input[m.start()..m.end()], replacement).to_string()); last = m.end(); } }
    result.push_str(&input[last..]); result
}

fn help() { println!("sed {VERSION} - stream editor\nUsage: sed [OPTION]... SCRIPT [FILE...]\n  -n, --quiet       suppress automatic printing\n  -e SCRIPT         add script\n  -f FILE           read script file\n  -E, -r            use extended regular expressions\n  -i[SUFFIX]        edit files in place, optionally making a backup\n  -h, --help        display help\n  -V, --version     display version\nCommands: s, d, p, P, q, Q, a, i, c, =, y\nAddresses: N, $, /REGEX/, ADDR,ADDR, ADDR!\n"); }
