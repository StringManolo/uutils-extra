// xxd - make a hex dump, or do the reverse (xxd compatible subset).
//
// Normal, binary (-b), little-endian (-e), plain PostScript (-p) and C include (-i) output,
// autoskip (-a), EBCDIC (-E), and reverse conversion (-r) including patching with -s.

use std::env;
use std::fs::{self, File};
use std::io::{self, BufWriter, Read, Seek, SeekFrom, Write};
use std::process;

const VERSION_LINE: &str = "xxd 2023-10-25 by Juergen Weigert et al. (uutils-extra)";

#[derive(Default)]
struct Opts {
    autoskip: bool,
    bits: bool,
    capitalize: bool,
    cols: Option<usize>,
    ebcdic: bool,
    little: bool,
    group: Option<usize>,
    include: bool,
    len: Option<u64>,
    name: Option<String>,
    offset: i64,
    plain: bool,
    reverse: bool,
    decimal: bool,
    seek: Option<(bool, bool, u64)>, // (relative '+', negative, value)
    upper: bool,
    input: Option<String>,
    output: Option<String>,
}

fn usage() -> ! {
    eprintln!(
        "Usage:
       xxd [options] [infile [outfile]]
    or
       xxd -r [-s [-]offset] [-c cols] [-ps] [infile [outfile]]
Options:
    -a          toggle autoskip: A single '*' replaces nul-lines.  Default off.
    -b          binary digit dump (incompatible with -ps,-i).  Default hex.
    -C          capitalize variable names in C include file style (-i).
    -c cols     format <cols> octets per line. Default 16 (-i: 12, -ps: 30, -b: 6).
    -E          show characters in EBCDIC. Default ASCII.
    -e          little-endian dump (incompatible with -ps,-i,-r).
    -g bytes    number of octets per group in normal output. Default 2 (-e: 4).
    -h          print this summary.
    -i          output in C include file style.
    -l len      stop after <len> octets.
    -n name     set the variable name used in C include output (-i).
    -o off      add <off> to the displayed file position.
    -ps         output in postscript plain hexdump style.
    -r          reverse operation: convert (or patch) hexdump into binary.
    -r -s off   revert with <off> added to file positions found in hexdump.
    -d          show offset in decimal instead of hex.
    -s [+][-]seek  start at <seek> bytes abs. (or +: rel.) infile offset.
    -u          use upper case hex letters.
    -R when     colorize the output; <when> can be 'always', 'auto' or 'never'. Default: 'auto'.
    -v          show version: \"{}\".",
        VERSION_LINE
    );
    process::exit(1);
}

fn die(msg: &str) -> ! {
    eprintln!("xxd: {}", msg);
    process::exit(1);
}

fn parse_num(s: &str) -> Option<u64> {
    let s = s.trim();
    if let Some(h) = s.strip_prefix("0x").or_else(|| s.strip_prefix("0X")) {
        u64::from_str_radix(h, 16).ok()
    } else if s.len() > 1 && s.starts_with('0') && s.bytes().all(|b| (b'0'..=b'7').contains(&b)) {
        u64::from_str_radix(&s[1..], 8).ok()
    } else {
        s.parse().ok()
    }
}

fn parse_args() -> Opts {
    let mut o = Opts::default();
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    let mut files: Vec<String> = Vec::new();
    while i < args.len() {
        let a = &args[i];
        i += 1;
        // options may carry their value glued on (-c8) or in the next argument
        let mut value = |glued: &str| -> String {
            if !glued.is_empty() {
                glued.to_string()
            } else if i < args.len() {
                i += 1;
                args[i - 1].clone()
            } else {
                usage()
            }
        };
        if a == "-" || !a.starts_with('-') {
            files.push(a.clone());
            continue;
        }
        if a == "--" {
            files.extend(args[i..].iter().cloned());
            break;
        }
        if a == "-ps" || a == "-postscript" || a == "-plain" {
            o.plain = true;
            continue;
        }
        if a == "-i" || a == "-include" {
            o.include = true;
            continue;
        }
        if a == "-bits" {
            o.bits = true;
            continue;
        }
        if a == "-version" || a == "--version" {
            println!("{}", VERSION_LINE);
            process::exit(0);
        }
        if a == "--help" || a == "-help" {
            usage();
        }
        let body = &a[1..];
        let c = body.chars().next().unwrap();
        let rest = &body[c.len_utf8()..];
        match c {
            'a' => o.autoskip = !o.autoskip,
            'b' => o.bits = true,
            'C' => o.capitalize = true,
            'E' => o.ebcdic = true,
            'e' => o.little = true,
            'd' => o.decimal = true,
            'i' => o.include = true,
            'p' => o.plain = true,
            'r' => o.reverse = true,
            'u' => o.upper = true,
            'h' => usage(),
            'v' => {
                println!("{}", VERSION_LINE);
                process::exit(0);
            }
            'c' => {
                let v = value(rest);
                o.cols = Some(parse_num(&v).filter(|n| (1..=256).contains(n)).unwrap_or_else(|| die(&format!("invalid number of columns (max. 256): {}", v))) as usize);
            }
            'g' => {
                let v = value(rest);
                o.group = Some(parse_num(&v).unwrap_or_else(|| die(&format!("invalid group size: {}", v))) as usize);
            }
            'l' => {
                let v = value(rest);
                o.len = Some(parse_num(&v).unwrap_or_else(|| die(&format!("invalid length: {}", v))));
            }
            'n' => o.name = Some(value(rest)),
            'o' => {
                let v = value(rest);
                let (neg, n) = match v.strip_prefix('-') {
                    Some(x) => (true, x),
                    None => (false, v.strip_prefix('+').unwrap_or(&v)),
                };
                let n = parse_num(n).unwrap_or_else(|| die(&format!("invalid offset: {}", v))) as i64;
                o.offset = if neg { -n } else { n };
            }
            's' => {
                let v = value(rest);
                let (rel, r) = match v.strip_prefix('+') {
                    Some(x) => (true, x),
                    None => (false, v.as_str()),
                };
                let (neg, r) = match r.strip_prefix('-') {
                    Some(x) => (true, x),
                    None => (false, r),
                };
                let n = parse_num(r).unwrap_or_else(|| die(&format!("invalid seek: {}", v)));
                o.seek = Some((rel, neg, n));
            }
            'R' => {
                value(rest);
            }
            _ => usage(),
        }
    }
    if files.len() > 2 {
        usage();
    }
    o.input = files.first().cloned().filter(|f| f != "-");
    o.output = files.get(1).cloned().filter(|f| f != "-");
    o
}

const EBCDIC: [u8; 256] = {
    // EBCDIC (code page 037) to ASCII for printable characters; others map to '.'
    let mut t = [b'.'; 256];
    let map: &[(u8, u8)] = &[
        (0x40, b' '), (0x4B, b'.'), (0x4C, b'<'), (0x4D, b'('), (0x4E, b'+'), (0x4F, b'|'), (0x50, b'&'),
        (0x5A, b'!'), (0x5B, b'$'), (0x5C, b'*'), (0x5D, b')'), (0x5E, b';'), (0x60, b'-'), (0x61, b'/'),
        (0x6B, b','), (0x6C, b'%'), (0x6D, b'_'), (0x6E, b'>'), (0x6F, b'?'), (0x7A, b':'), (0x7B, b'#'),
        (0x7C, b'@'), (0x7D, b'\''), (0x7E, b'='), (0x7F, b'"'),
    ];
    let mut i = 0;
    while i < map.len() {
        t[map[i].0 as usize] = map[i].1;
        i += 1;
    }
    let mut k = 0;
    while k < 9 {
        t[0x81 + k] = b'a' + k as u8;
        t[0x91 + k] = b'j' + k as u8;
        t[0xC1 + k] = b'A' + k as u8;
        t[0xD1 + k] = b'J' + k as u8;
        k += 1;
    }
    let mut k = 0;
    while k < 8 {
        t[0xA2 + k] = b's' + k as u8;
        t[0xE2 + k] = b'S' + k as u8;
        k += 1;
    }
    let mut k = 0;
    while k < 10 {
        t[0xF0 + k] = b'0' + k as u8;
        k += 1;
    }
    t
};

fn read_all(o: &Opts) -> io::Result<(Vec<u8>, bool)> {
    match &o.input {
        Some(f) => {
            let mut file = File::open(f).map_err(|e| io::Error::new(e.kind(), format!("{}: {}", f, msg(&e))))?;
            let mut data = Vec::new();
            if let Some((rel, neg, n)) = o.seek {
                let size = file.metadata().map(|m| m.len() as i64).unwrap_or(0);
                let pos = if neg { size - n as i64 } else { n as i64 };
                let _ = rel;
                file.seek(SeekFrom::Start(pos.max(0) as u64))?;
            }
            match o.len {
                Some(l) => {
                    file.take(l).read_to_end(&mut data)?;
                }
                None => {
                    file.read_to_end(&mut data)?;
                }
            }
            Ok((data, true))
        }
        None => {
            let mut data = Vec::new();
            let stdin = io::stdin();
            let mut lock = stdin.lock();
            let mut skip = o.seek.map(|(_, neg, n)| if neg { 0 } else { n }).unwrap_or(0);
            let mut sink = [0u8; 8192];
            while skip > 0 {
                let want = (sink.len() as u64).min(skip) as usize;
                let n = lock.read(&mut sink[..want])?;
                if n == 0 {
                    break;
                }
                skip -= n as u64;
            }
            match o.len {
                Some(l) => {
                    lock.take(l).read_to_end(&mut data)?;
                }
                None => {
                    lock.read_to_end(&mut data)?;
                }
            }
            Ok((data, false))
        }
    }
}

fn msg(e: &io::Error) -> String {
    let s = e.to_string();
    s.split(" (os error").next().unwrap_or("").to_string()
}

fn hex(b: u8, upper: bool) -> [u8; 2] {
    let d = if upper { b"0123456789ABCDEF" } else { b"0123456789abcdef" };
    [d[(b >> 4) as usize], d[(b & 15) as usize]]
}

fn dump(o: &Opts, data: &[u8], start: u64, out: &mut dyn Write, from_file: bool) -> io::Result<()> {
    if o.plain {
        let cols = o.cols.unwrap_or(30);
        for chunk in data.chunks(cols) {
            let mut line = Vec::with_capacity(cols * 2 + 1);
            for &b in chunk {
                line.extend_from_slice(&hex(b, o.upper));
            }
            line.push(b'\n');
            out.write_all(&line)?;
        }
        return Ok(());
    }
    if o.include {
        let cols = o.cols.unwrap_or(12);
        let base = o.name.clone().or_else(|| if from_file { o.input.clone() } else { None });
        let ident = base.map(|n| {
            let s: String = n.chars().map(|c| if c.is_ascii_alphanumeric() { c } else { '_' }).collect();
            if o.capitalize {
                s.to_uppercase()
            } else {
                s
            }
        });
        if let Some(id) = &ident {
            writeln!(out, "unsigned char {}[] = {{", id)?;
        }
        for (n, chunk) in data.chunks(cols).enumerate() {
            let items: Vec<String> = chunk
                .iter()
                .map(|&b| {
                    let h = hex(b, o.upper);
                    format!("0x{}{}", h[0] as char, h[1] as char)
                })
                .collect();
            let last = (n + 1) * cols >= data.len();
            writeln!(out, "  {}{}", items.join(", "), if last { "" } else { "," })?;
        }
        if let Some(id) = &ident {
            writeln!(out, "}};")?;
            writeln!(out, "unsigned int {}_len = {};", id, data.len())?;
        }
        return Ok(());
    }
    // normal / binary / little-endian
    let (cols, group) = if o.bits {
        (o.cols.unwrap_or(6), o.group.unwrap_or(1))
    } else if o.little {
        (o.cols.unwrap_or(16), o.group.unwrap_or(4))
    } else {
        (o.cols.unwrap_or(16), o.group.unwrap_or(2))
    };
    let group = if group == 0 { cols.max(1) } else { group };
    let digits = if o.bits { 8 } else { 2 };
    let mut skipped = false;
    let mut prev_zero = false;
    let mut pos = start.wrapping_add(o.offset as u64);
    let total = data.len();
    let mut idx = 0;
    while idx < total {
        let chunk = &data[idx..(idx + cols).min(total)];
        let zero_line = chunk.len() == cols && chunk.iter().all(|&b| b == 0);
        if o.autoskip && zero_line && prev_zero && idx + cols < total {
            if !skipped {
                out.write_all(b"*\n")?;
                skipped = true;
            }
            idx += cols;
            pos += cols as u64;
            continue;
        }
        skipped = false;
        prev_zero = zero_line;
        let mut line = String::new();
        if o.decimal {
            line.push_str(&format!("{:08}: ", pos));
        } else {
            line.push_str(&format!("{:08x}: ", pos));
        }
        let mut n = 0;
        while n < cols {
            let gend = (n + group).min(cols);
            for k in 0..(gend - n) {
                // little-endian reverses the bytes inside a group
                let src = if o.little { gend - 1 - k } else { n + k };
                if src < chunk.len() {
                    let b = chunk[src];
                    if o.bits {
                        line.push_str(&format!("{:08b}", b));
                    } else {
                        let h = hex(b, o.upper);
                        line.push(h[0] as char);
                        line.push(h[1] as char);
                    }
                } else {
                    for _ in 0..digits {
                        line.push(' ');
                    }
                }
            }
            if !(group >= cols && cols == 0) {
                line.push(' ');
            }
            n = gend;
        }
        // the text column (little-endian dumps keep one more blank, like xxd)
        line.push(' ');
        if o.little {
            line.push(' ');
        }
        let mut tail = Vec::with_capacity(cols);
        for &b in chunk {
            let ch = if o.ebcdic { EBCDIC[b as usize] } else { b };
            tail.push(if (0x20..0x7f).contains(&ch) { ch } else { b'.' });
        }
        out.write_all(line.as_bytes())?;
        out.write_all(&tail)?;
        out.write_all(b"\n")?;
        idx += cols;
        pos += cols as u64;
    }
    Ok(())
}

fn reverse(o: &Opts, text: &[u8], out_path: Option<&str>, out: &mut dyn Write) -> io::Result<()> {
    let cols_ignored = o.cols;
    let _ = cols_ignored;
    let base: i64 = o.seek.map(|(_, neg, n)| if neg { -(n as i64) } else { n as i64 }).unwrap_or(0);
    let mut buf: Vec<u8> = Vec::new();
    let mut patch_file = None;
    if let Some(p) = out_path {
        if let Ok(existing) = fs::read(p) {
            // patching an existing file: keep its content
            buf = existing;
            patch_file = Some(p.to_string());
        }
    }
    let mut cursor: usize = 0;
    let line_pos = |s: &str| -> Option<(u64, usize)> {
        // "offset: rest"
        let c = s.find(':')?;
        let off = u64::from_str_radix(s[..c].trim(), if o.decimal { 10 } else { 16 }).ok()?;
        Some((off, c + 1))
    };
    let set = |buf: &mut Vec<u8>, pos: usize, byte: u8| {
        if pos >= buf.len() {
            buf.resize(pos + 1, 0);
        }
        buf[pos] = byte;
    };
    let text = String::from_utf8_lossy(text);
    if o.plain {
        let mut pending: Option<u8> = None;
        for ch in text.chars() {
            if let Some(d) = ch.to_digit(16) {
                match pending.take() {
                    None => pending = Some(d as u8),
                    Some(h) => {
                        let at = cursor.wrapping_add(base.max(0) as usize);
                        set(&mut buf, at, (h << 4) | d as u8);
                        cursor += 1;
                    }
                }
            }
        }
    } else {
        for line in text.lines() {
            let Some((off, rest)) = line_pos(line) else { continue };
            let mut pos = (off as i64 + base).max(0) as usize;
            let body = &line[rest..];
            let b = body.as_bytes();
            let mut i = 0;
            let mut spaces = 0;
            let mut hexchars = 0;
            while i < b.len() {
                let c = b[i];
                if c == b' ' {
                    spaces += 1;
                    // two spaces after at least one byte: the ASCII column starts
                    if spaces >= 2 && hexchars > 0 {
                        break;
                    }
                    i += 1;
                    continue;
                }
                spaces = 0;
                if c.is_ascii_hexdigit() && i + 1 < b.len() && b[i + 1].is_ascii_hexdigit() {
                    let v = (hex_val(c) << 4) | hex_val(b[i + 1]);
                    set(&mut buf, pos, v);
                    pos += 1;
                    hexchars += 1;
                    i += 2;
                } else {
                    break;
                }
            }
        }
    }
    match patch_file {
        Some(p) => fs::write(p, &buf),
        None => out.write_all(&buf),
    }
}

fn hex_val(c: u8) -> u8 {
    (c as char).to_digit(16).unwrap_or(0) as u8
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let o = parse_args();
    let (data, from_file) = match read_all(&o) {
        Ok(x) => x,
        Err(e) => {
            eprintln!("xxd: {}", msg(&e));
            process::exit(2);
        }
    };
    let start = match (&o.seek, o.input.is_some()) {
        (Some((_, neg, n)), true) => {
            if *neg {
                let size = fs::metadata(o.input.as_ref().unwrap()).map(|m| m.len()).unwrap_or(0);
                size.saturating_sub(*n)
            } else {
                *n
            }
        }
        (Some((_, false, n)), false) => *n,
        _ => 0,
    };
    let stdout = io::stdout();
    let mut sink: Box<dyn Write> = match &o.output {
        Some(p) if !o.reverse => match File::create(p) {
            Ok(f) => Box::new(BufWriter::new(f)),
            Err(e) => {
                eprintln!("xxd: {}: {}", p, msg(&e));
                process::exit(3);
            }
        },
        _ => Box::new(BufWriter::new(stdout.lock())),
    };
    let r = if o.reverse { reverse(&o, &data, o.output.as_deref(), &mut *sink) } else { dump(&o, &data, start, &mut *sink, from_file) };
    let r = r.and_then(|_| sink.flush());
    if let Err(e) = r {
        if e.kind() != io::ErrorKind::BrokenPipe {
            eprintln!("xxd: {}", msg(&e));
            process::exit(3);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn dump_str(o: &Opts, d: &[u8]) -> String {
        let mut v = Vec::new();
        dump(o, d, 0, &mut v, false).unwrap();
        String::from_utf8(v).unwrap()
    }

    #[test]
    fn normal() {
        let o = Opts::default();
        assert_eq!(dump_str(&o, b"hello\n"), format!("00000000: 6865 6c6c 6f0a {}hello.\n", " ".repeat(26)));
    }

    #[test]
    fn reverse_roundtrip() {
        let o = Opts::default();
        let d: Vec<u8> = (0..=255u8).collect();
        let text = dump_str(&o, &d);
        let mut out = Vec::new();
        let ro = Opts { reverse: true, ..Default::default() };
        reverse(&ro, text.as_bytes(), None, &mut out).unwrap();
        assert_eq!(out, d);
    }
}
