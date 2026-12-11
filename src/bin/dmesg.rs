// dmesg - print or control the kernel ring buffer (util-linux compatible subset).
//
// Records are read from /dev/kmsg (structured: priority, sequence, timestamp, message) and,
// when that is not available, from the syslog(2) interface ("<pri>[ts] message" text).

use std::env;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read, Write};
use std::os::unix::io::AsRawFd;
use std::time::{SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");

// syslog(2) actions
const ACT_READ_ALL: i32 = 3;
const ACT_READ_CLEAR: i32 = 4;
const ACT_CLEAR: i32 = 5;
const ACT_CONSOLE_OFF: i32 = 6;
const ACT_CONSOLE_ON: i32 = 7;
const ACT_CONSOLE_LEVEL: i32 = 8;
const ACT_SIZE_BUFFER: i32 = 10;

const LEVELS: [&str; 8] = ["emerg", "alert", "crit", "err", "warn", "notice", "info", "debug"];
const FACILITIES: [&str; 12] =
    ["kern", "user", "mail", "daemon", "auth", "syslog", "lpr", "news", "uucp", "cron", "authpriv", "ftp"];

#[derive(Clone, Copy, PartialEq)]
enum TimeFmt {
    Normal,
    NoTime,
    Ctime,
    Reltime,
    Delta,
    Iso,
}

struct Opts {
    time: TimeFmt,
    delta_also: bool,
    decode: bool,
    raw: bool,
    json: bool,
    color: bool,
    follow: bool,
    follow_new: bool,
    read_clear: bool,
    clear: bool,
    console_off: bool,
    console_on: bool,
    console_level: Option<i32>,
    levels: Vec<u8>,
    facilities: Vec<u8>,
    since: Option<i64>, // microseconds since the epoch
    until: Option<i64>,
    syslog_only: bool,
    bufsize: Option<usize>,
    file: Option<String>,
}

struct Rec {
    pri: u8,
    ts_us: Option<i64>, // microseconds since boot
    msg: Vec<u8>,
}

fn usage_err(msg: &str) -> ! {
    eprintln!("dmesg: {}", msg);
    eprintln!("Try 'dmesg --help' for more information.");
    std::process::exit(1);
}

fn print_help() {
    print!(
        "Usage:
 dmesg [options]
 dmesg --clear
 dmesg --read-clear [options]
 dmesg --console-level <level>
 dmesg --console-on|--console-off

Display or control the kernel ring buffer.

Options:
 -C, --clear                 clear the kernel ring buffer
 -c, --read-clear            read and clear all messages
 -D, --console-off           disable printing messages to console
 -E, --console-on            enable printing messages to console
 -F, --file <file>           use the file instead of the kernel log buffer
 -f, --facility <list>       restrict output to defined facilities
 -H, --human                 human readable output
 -J, --json                  use JSON output format
 -k, --kernel                display kernel messages
 -L, --color[=<when>]        colorize messages (auto, always or never)
 -l, --level <list>          restrict output to defined levels
 -n, --console-level <level> set level of messages printed to console
 -P, --nopager               do not pipe output into a pager
 -r, --raw                   print the raw message buffer
     --noescape              do not escape unprintable character
 -S, --syslog                force to use syslog(2) rather than /dev/kmsg
 -s, --buffer-size <size>    buffer size to query the kernel ring buffer
 -T, --ctime                 show human-readable timestamp (may be inaccurate!)
 -t, --notime                don't show any timestamp with messages
     --time-format <format>  show timestamp using the given format:
                               [delta|reltime|ctime|notime|iso]
 -u, --userspace             display userspace messages
 -w, --follow                wait for new messages
 -W, --follow-new            wait and print only new messages
 -x, --decode                decode facility and level to readable string
 -d, --show-delta            show time delta between printed messages
 -e, --reltime               show local time and time delta in readable format
     --since <time>          display the logs since the specified time
     --until <time>          display the logs until the specified time
 -h, --help                  display this help
 -V, --version               display version

Supported log facilities:
    kern user mail daemon auth syslog lpr news
Supported log levels (priorities):
   emerg alert crit err warn notice info debug
"
    );
}

// ---- helpers --------------------------------------------------------------------------------

fn syslog_call(action: i32, buf: Option<&mut [u8]>, len: i32) -> io::Result<usize> {
    let (ptr, n) = match buf {
        Some(b) => (b.as_mut_ptr() as *mut libc::c_char, b.len() as i32),
        None => (std::ptr::null_mut(), len),
    };
    let r = unsafe { libc::syscall(libc::SYS_syslog, action as libc::c_long, ptr, n as libc::c_long) };
    if r < 0 {
        Err(io::Error::last_os_error())
    } else {
        Ok(r as usize)
    }
}

fn io_msg(e: &io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

fn now_us() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_micros() as i64).unwrap_or(0)
}

fn boot_time_us() -> i64 {
    let up = fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()))
        .unwrap_or(0.0);
    now_us() - (up * 1e6) as i64
}

fn strftime(fmt: &str, secs: i64) -> String {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&t, &mut tm);
    }
    let Ok(c) = std::ffi::CString::new(fmt) else { return String::new() };
    let mut buf = vec![0u8; 128];
    let n = unsafe { libc::strftime(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), c.as_ptr(), &tm) };
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

fn parse_list(s: &str, names: &[&str], what: &str) -> Vec<u8> {
    let mut out = Vec::new();
    for item in s.split(',').filter(|x| !x.is_empty()) {
        match names.iter().position(|n| *n == item) {
            Some(i) => out.push(i as u8),
            None => match item.parse::<u8>() {
                Ok(n) if (n as usize) < names.len() || what == "facility" => out.push(n),
                _ => usage_err(&format!("unknown {} '{}'", what, item)),
            },
        }
    }
    out
}

/// "YYYY-MM-DD[ HH:MM[:SS]]", "@epoch", "now", or "N unit ago" -> microseconds since the epoch.
fn parse_time(s: &str) -> Option<i64> {
    let s = s.trim();
    if s == "now" {
        return Some(now_us());
    }
    if let Some(e) = s.strip_prefix('@') {
        return e.parse::<f64>().ok().map(|f| (f * 1e6) as i64);
    }
    if let Some(r) = s.strip_suffix(" ago") {
        let mut it = r.split_whitespace();
        let n: f64 = it.next()?.parse().ok()?;
        let unit = it.next()?.trim_end_matches('s');
        let secs = match unit {
            "sec" | "second" => 1.0,
            "min" | "minute" => 60.0,
            "hour" => 3600.0,
            "day" => 86400.0,
            "week" => 604800.0,
            _ => return None,
        };
        return Some(now_us() - (n * secs * 1e6) as i64);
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
    if r == -1 {
        None
    } else {
        Some(r as i64 * 1_000_000)
    }
}

// ---- argument parsing -----------------------------------------------------------------------

fn parse_args() -> Opts {
    let mut o = Opts {
        time: TimeFmt::Normal,
        delta_also: false,
        decode: false,
        raw: false,
        json: false,
        color: false,
        follow: false,
        follow_new: false,
        read_clear: false,
        clear: false,
        console_off: false,
        console_on: false,
        console_level: None,
        levels: vec![],
        facilities: vec![],
        since: None,
        until: None,
        syslog_only: false,
        bufsize: None,
        file: None,
    };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    let mut color_when: Option<String> = None;
    let mut human = false;
    let next = |i: &mut usize, name: &str| -> String {
        *i += 1;
        args.get(*i).cloned().unwrap_or_else(|| usage_err(&format!("option '{}' requires an argument", name)))
    };
    let set_level = |s: &str| -> i32 {
        if let Some(p) = LEVELS.iter().position(|l| *l == s) {
            p as i32
        } else {
            s.parse().unwrap_or_else(|_| usage_err(&format!("unknown level '{}'", s)))
        }
    };
    while i < args.len() {
        let a = args[i].clone();
        let (key, inline): (String, Option<String>) = if let Some(l) = a.strip_prefix("--") {
            match l.split_once('=') {
                Some((k, v)) => (format!("--{}", k), Some(v.to_string())),
                None => (a.clone(), None),
            }
        } else {
            (a.clone(), None)
        };
        // short cluster handling: -xT, -l err, -lerr ...
        if !a.starts_with("--") && a.starts_with('-') && a.len() > 2 {
            let chars: Vec<char> = a[1..].chars().collect();
            let mut j = 0;
            while j < chars.len() {
                let c = chars[j];
                j += 1;
                if matches!(c, 'l' | 'f' | 'n' | 's' | 'F') {
                    let rest: String = chars[j..].iter().collect();
                    let val = if rest.is_empty() { next(&mut i, &c.to_string()) } else { rest };
                    apply_short(&mut o, c, Some(val), &set_level);
                    break;
                }
                if c == 'L' {
                    color_when = Some("auto".into());
                    continue;
                }
                if c == 'H' {
                    human = true;
                    continue;
                }
                apply_short(&mut o, c, None, &set_level);
            }
            i += 1;
            continue;
        }
        match key.as_str() {
            "-L" => color_when = Some("auto".into()),
            "-H" | "--human" => human = true,
            "--color" => color_when = Some(inline.unwrap_or_else(|| "auto".into())),
            "-l" | "--level" => {
                let v = inline.unwrap_or_else(|| next(&mut i, "--level"));
                o.levels = parse_list(&v, &LEVELS, "level");
            }
            "-f" | "--facility" => {
                let v = inline.unwrap_or_else(|| next(&mut i, "--facility"));
                o.facilities = parse_list(&v, &FACILITIES, "facility");
            }
            "-n" | "--console-level" => {
                let v = inline.unwrap_or_else(|| next(&mut i, "--console-level"));
                o.console_level = Some(set_level(&v));
            }
            "-s" | "--buffer-size" => {
                let v = inline.unwrap_or_else(|| next(&mut i, "--buffer-size"));
                o.bufsize = Some(v.parse().unwrap_or_else(|_| usage_err(&format!("invalid buffer size: {}", v))));
            }
            "-F" | "--file" => o.file = Some(inline.unwrap_or_else(|| next(&mut i, "--file"))),
            "--since" => {
                let v = inline.unwrap_or_else(|| next(&mut i, "--since"));
                o.since = Some(parse_time(&v).unwrap_or_else(|| usage_err(&format!("invalid time argument: {}", v))));
            }
            "--until" => {
                let v = inline.unwrap_or_else(|| next(&mut i, "--until"));
                o.until = Some(parse_time(&v).unwrap_or_else(|| usage_err(&format!("invalid time argument: {}", v))));
            }
            "--time-format" => {
                let v = inline.unwrap_or_else(|| next(&mut i, "--time-format"));
                o.time = match v.as_str() {
                    "ctime" => TimeFmt::Ctime,
                    "notime" => TimeFmt::NoTime,
                    "delta" => TimeFmt::Delta,
                    "reltime" => TimeFmt::Reltime,
                    "iso" => TimeFmt::Iso,
                    _ => usage_err(&format!("unknown time format: {}", v)),
                };
            }
            "--noescape" | "-P" | "--nopager" => {}
            "-h" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            "-V" | "--version" => {
                println!("dmesg (uutils-extra) {}", VERSION);
                std::process::exit(0);
            }
            "--clear" => apply_short(&mut o, 'C', None, &set_level),
            "--read-clear" => apply_short(&mut o, 'c', None, &set_level),
            "--console-off" => apply_short(&mut o, 'D', None, &set_level),
            "--console-on" => apply_short(&mut o, 'E', None, &set_level),
            "--json" => apply_short(&mut o, 'J', None, &set_level),
            "--kernel" => apply_short(&mut o, 'k', None, &set_level),
            "--userspace" => apply_short(&mut o, 'u', None, &set_level),
            "--raw" => apply_short(&mut o, 'r', None, &set_level),
            "--syslog" => apply_short(&mut o, 'S', None, &set_level),
            "--ctime" => apply_short(&mut o, 'T', None, &set_level),
            "--notime" => apply_short(&mut o, 't', None, &set_level),
            "--follow" => apply_short(&mut o, 'w', None, &set_level),
            "--follow-new" => apply_short(&mut o, 'W', None, &set_level),
            "--decode" => apply_short(&mut o, 'x', None, &set_level),
            "--show-delta" => apply_short(&mut o, 'd', None, &set_level),
            "--reltime" => apply_short(&mut o, 'e', None, &set_level),
            s if s.starts_with('-') && s.len() == 2 => {
                let c = s.chars().nth(1).unwrap();
                if matches!(c, 'l' | 'f' | 'n' | 's' | 'F') {
                    let v = next(&mut i, s);
                    apply_short(&mut o, c, Some(v), &set_level);
                } else {
                    apply_short(&mut o, c, None, &set_level);
                }
            }
            s => usage_err(&format!("unrecognized option '{}'", s)),
        }
        i += 1;
    }
    if human {
        o.time = TimeFmt::Reltime;
        o.decode = o.decode;
    }
    o.color = match color_when.as_deref() {
        None | Some("never") => false,
        Some("always") => true,
        Some("auto") => (unsafe { libc::isatty(libc::STDOUT_FILENO) != 0 }) && env::var_os("NO_COLOR").is_none(),
        Some(w) => usage_err(&format!("unknown color mode: {}", w)),
    };
    o
}

fn apply_short(o: &mut Opts, c: char, val: Option<String>, set_level: &dyn Fn(&str) -> i32) {
    match c {
        'C' => o.clear = true,
        'c' => o.read_clear = true,
        'D' => o.console_off = true,
        'E' => o.console_on = true,
        'J' => o.json = true,
        'k' => o.facilities = vec![0],
        'u' => o.facilities = (1..FACILITIES.len() as u8).collect(),
        'r' => o.raw = true,
        'S' => o.syslog_only = true,
        'T' => o.time = TimeFmt::Ctime,
        't' => o.time = TimeFmt::NoTime,
        'w' => o.follow = true,
        'W' => {
            o.follow = true;
            o.follow_new = true;
        }
        'x' => o.decode = true,
        'd' => o.delta_also = true,
        'e' => o.time = TimeFmt::Reltime,
        'P' => {}
        'l' => o.levels = parse_list(&val.unwrap_or_default(), &LEVELS, "level"),
        'f' => o.facilities = parse_list(&val.unwrap_or_default(), &FACILITIES, "facility"),
        'n' => o.console_level = Some(set_level(&val.unwrap_or_default())),
        's' => {
            let v = val.unwrap_or_default();
            o.bufsize = Some(v.parse().unwrap_or_else(|_| usage_err(&format!("invalid buffer size: {}", v))))
        }
        'F' => o.file = val,
        'h' => {
            print_help();
            std::process::exit(0);
        }
        'V' => {
            println!("dmesg (uutils-extra) {}", VERSION);
            std::process::exit(0);
        }
        _ => usage_err(&format!("invalid option -- '{}'", c)),
    }
}

// ---- record parsing -------------------------------------------------------------------------

/// Decodes the \xNN escapes that /dev/kmsg uses for unprintable bytes.
fn unescape(b: &[u8]) -> Vec<u8> {
    let mut out = Vec::with_capacity(b.len());
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'\\' && i + 3 < b.len() + 0 && b[i + 1] == b'x' {
            if let Ok(h) = u8::from_str_radix(&String::from_utf8_lossy(&b[i + 2..i + 4]), 16) {
                out.push(h);
                i += 4;
                continue;
            }
        }
        out.push(b[i]);
        i += 1;
    }
    out
}

/// One /dev/kmsg record: "pri,seq,usec,flags[,...];message\n" plus optional " KEY=VALUE" lines.
fn parse_kmsg(buf: &[u8]) -> Option<Rec> {
    let semi = buf.iter().position(|&b| b == b';')?;
    let header = std::str::from_utf8(&buf[..semi]).ok()?;
    let mut f = header.split(',');
    let pri: u32 = f.next()?.parse().ok()?;
    let _seq = f.next()?;
    let ts: i64 = f.next()?.parse().ok()?;
    let body = &buf[semi + 1..];
    let end = body.iter().position(|&b| b == b'\n').unwrap_or(body.len());
    Some(Rec { pri: (pri & 0xff) as u8, ts_us: Some(ts), msg: unescape(&body[..end]) })
}

/// "<pri>[ sec.usec] message" as produced by syslog(2) and kernel log files.
fn parse_syslog_line(line: &[u8]) -> Rec {
    let mut rest = line;
    let mut pri = 6u8; // kern.info when no prefix
    if rest.first() == Some(&b'<') {
        if let Some(c) = rest.iter().position(|&b| b == b'>') {
            if let Ok(p) = String::from_utf8_lossy(&rest[1..c]).parse::<u32>() {
                pri = (p & 0xff) as u8;
                rest = &rest[c + 1..];
            }
        }
    }
    let mut ts = None;
    if rest.first() == Some(&b'[') {
        if let Some(c) = rest.iter().position(|&b| b == b']') {
            let t = String::from_utf8_lossy(&rest[1..c]).trim().to_string();
            if let Ok(f) = t.parse::<f64>() {
                ts = Some((f * 1e6).round() as i64);
                rest = &rest[c + 1..];
                if rest.first() == Some(&b' ') {
                    rest = &rest[1..];
                }
            }
        }
    }
    Rec { pri, ts_us: ts, msg: rest.to_vec() }
}

// ---- output ---------------------------------------------------------------------------------

struct Printer<'a> {
    o: &'a Opts,
    boot_us: i64,
    last_ts: Option<i64>,
    last_minute: Option<i64>,
    first_json: bool,
}

fn level_color(l: u8) -> &'static str {
    match l {
        0..=2 => "\x1b[1;31m",
        3 => "\x1b[31m",
        4 => "\x1b[1;33m",
        5 => "\x1b[1m",
        7 => "\x1b[2m",
        _ => "",
    }
}

impl<'a> Printer<'a> {
    fn selected(&self, r: &Rec) -> bool {
        let level = r.pri & 7;
        let fac = r.pri >> 3;
        if !self.o.levels.is_empty() && !self.o.levels.contains(&level) {
            return false;
        }
        if !self.o.facilities.is_empty() && !self.o.facilities.contains(&fac) {
            return false;
        }
        if let Some(ts) = r.ts_us {
            let abs = self.boot_us + ts;
            if self.o.since.map(|s| abs < s).unwrap_or(false) || self.o.until.map(|u| abs > u).unwrap_or(false) {
                return false;
            }
        }
        true
    }

    fn timestamp(&mut self, r: &Rec) -> String {
        let Some(ts) = r.ts_us else { return String::new() };
        let delta = self.last_ts.map(|l| ts - l).unwrap_or(0).max(0);
        let abs_secs = (self.boot_us + ts).div_euclid(1_000_000);
        let s = match self.o.time {
            TimeFmt::NoTime => String::new(),
            TimeFmt::Normal => format!("[{:>5}.{:06}]", ts / 1_000_000, ts % 1_000_000),
            TimeFmt::Ctime => format!("[{}]", strftime("%a %b %e %H:%M:%S %Y", abs_secs)),
            TimeFmt::Iso => {
                let tz = strftime("%z", abs_secs);
                let tz = if tz.len() == 5 { format!("{}:{}", &tz[..3], &tz[3..]) } else { tz };
                format!("{},{:06}{}", strftime("%Y-%m-%dT%H:%M:%S", abs_secs), (self.boot_us + ts).rem_euclid(1_000_000), tz)
            }
            TimeFmt::Delta => format!("[<{:>5}.{:06}>]", delta / 1_000_000, delta % 1_000_000),
            TimeFmt::Reltime => {
                let minute = abs_secs / 60;
                let s = if self.last_minute != Some(minute) {
                    format!("[{}]", strftime("%b%d %H:%M", abs_secs))
                } else {
                    format!("[{:>5}+{}.{:06}]", "", delta / 1_000_000, delta % 1_000_000)
                };
                self.last_minute = Some(minute);
                s
            }
        };
        if self.o.delta_also && self.o.time == TimeFmt::Normal {
            self.last_ts = Some(ts);
            return format!("[{:>5}.{:06} <{:>5}.{:06}>]", ts / 1_000_000, ts % 1_000_000, delta / 1_000_000, delta % 1_000_000);
        }
        self.last_ts = Some(ts);
        s
    }

    fn print(&mut self, out: &mut impl Write, r: &Rec) -> io::Result<()> {
        if !self.selected(r) {
            return Ok(());
        }
        let level = (r.pri & 7) as usize;
        let fac = (r.pri >> 3) as usize;
        if self.o.json {
            let ts = r.ts_us.unwrap_or(0);
            let msg = json_escape(&r.msg);
            write!(
                out,
                "{}\n      {{\"pri\": {}, \"time\": {:>5}.{:06}, \"msg\": \"{}\"}}",
                if self.first_json { "" } else { "," },
                r.pri,
                ts / 1_000_000,
                ts % 1_000_000,
                msg
            )?;
            self.first_json = false;
            return Ok(());
        }
        if self.o.raw {
            out.write_all(format!("<{}>", r.pri).as_bytes())?;
            if let (Some(ts), TimeFmt::Normal) = (r.ts_us, self.o.time) {
                write!(out, "[{:>5}.{:06}] ", ts / 1_000_000, ts % 1_000_000)?;
            }
            out.write_all(&r.msg)?;
            return out.write_all(b"\n");
        }
        let ts = self.timestamp(r);
        let color = self.o.color;
        if color && !level_color(level as u8).is_empty() {
            out.write_all(level_color(level as u8).as_bytes())?;
        }
        if self.o.decode {
            let f = FACILITIES.get(fac).copied().unwrap_or("?");
            write!(out, "{:<6}:{:<6}: ", f, LEVELS[level])?;
        }
        if !ts.is_empty() {
            if self.o.time == TimeFmt::Iso {
                write!(out, "{} ", ts)?;
            } else {
                write!(out, "{} ", ts)?;
            }
        }
        out.write_all(&r.msg)?;
        if color {
            out.write_all(b"\x1b[0m")?;
        }
        out.write_all(b"\n")
    }
}

fn json_escape(b: &[u8]) -> String {
    let s = String::from_utf8_lossy(b);
    let mut o = String::new();
    for c in s.chars() {
        match c {
            '"' => o.push_str("\\\""),
            '\\' => o.push_str("\\\\"),
            '\n' => o.push_str("\\n"),
            '\t' => o.push_str("\\t"),
            c if (c as u32) < 0x20 => o.push_str(&format!("\\u{:04x}", c as u32)),
            c => o.push(c),
        }
    }
    o
}

// ---- reading --------------------------------------------------------------------------------

fn set_nonblock(f: &File, on: bool) {
    let fd = f.as_raw_fd();
    unsafe {
        let fl = libc::fcntl(fd, libc::F_GETFL);
        libc::fcntl(fd, libc::F_SETFL, if on { fl | libc::O_NONBLOCK } else { fl & !libc::O_NONBLOCK });
    }
}

/// Reads every record currently in /dev/kmsg. Returns (records, file positioned at the end).
fn read_kmsg(flags_clear_seek: bool) -> io::Result<(Vec<Rec>, File)> {
    let mut f = File::open("/dev/kmsg")?;
    set_nonblock(&f, true);
    let mut recs = Vec::new();
    let mut buf = vec![0u8; 8192 + 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                if let Some(r) = parse_kmsg(&buf[..n]) {
                    recs.push(r);
                }
            }
            Err(e) if e.kind() == io::ErrorKind::WouldBlock => break,
            // a record was overwritten while reading: just continue with the next one
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => continue,
            Err(e) => return Err(e),
        }
    }
    let _ = flags_clear_seek;
    Ok((recs, f))
}

fn read_syslog(o: &Opts, clear: bool) -> io::Result<Vec<Rec>> {
    let size = match o.bufsize {
        Some(s) => s,
        None => syslog_call(ACT_SIZE_BUFFER, None, 0).unwrap_or(0).max(16384),
    };
    let mut buf = vec![0u8; size];
    let n = syslog_call(if clear { ACT_READ_CLEAR } else { ACT_READ_ALL }, Some(&mut buf), 0)?;
    buf.truncate(n);
    Ok(buf.split(|&b| b == b'\n').filter(|l| !l.is_empty()).map(parse_syslog_line).collect())
}

fn follow(f: &mut File, p: &mut Printer, out: &mut impl Write) -> io::Result<()> {
    set_nonblock(f, false);
    let mut buf = vec![0u8; 8192 + 1024];
    loop {
        match f.read(&mut buf) {
            Ok(0) => return Ok(()),
            Ok(n) => {
                if let Some(r) = parse_kmsg(&buf[..n]) {
                    p.print(out, &r)?;
                    out.flush()?;
                }
            }
            Err(e) if e.raw_os_error() == Some(libc::EPIPE) => continue,
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
}

fn main_inner() -> io::Result<i32> {
    let o = parse_args();
    // control-only operations
    let mut did_control = false;
    if o.console_off {
        syslog_call(ACT_CONSOLE_OFF, None, 0).map_err(|e| ctx("klogctl failed", e))?;
        did_control = true;
    }
    if o.console_on {
        syslog_call(ACT_CONSOLE_ON, None, 0).map_err(|e| ctx("klogctl failed", e))?;
        did_control = true;
    }
    if let Some(l) = o.console_level {
        if !(1..=8).contains(&l) {
            usage_err(&format!("invalid console level: {}", l));
        }
        syslog_call(ACT_CONSOLE_LEVEL, None, l).map_err(|e| ctx("klogctl failed", e))?;
        did_control = true;
    }
    if o.clear && !o.read_clear {
        syslog_call(ACT_CLEAR, None, 0).map_err(|e| ctx("clear kernel buffer failed", e))?;
        did_control = true;
    }
    if did_control && !o.read_clear {
        return Ok(0);
    }

    let boot_us = boot_time_us();
    let stdout = io::stdout();
    let mut out = io::BufWriter::new(stdout.lock());
    let mut p = Printer { o: &o, boot_us, last_ts: None, last_minute: None, first_json: true };

    if let Some(path) = &o.file {
        let r: Box<dyn Read> = if path == "-" {
            Box::new(io::stdin())
        } else {
            Box::new(File::open(path).map_err(|e| ctx(&format!("cannot open {}", path), e))?)
        };
        let mut json_started = false;
        for line in BufReader::new(r).split(b'\n') {
            let line = line?;
            if line.is_empty() {
                continue;
            }
            if o.json && !json_started {
                out.write_all(b"{\n   \"dmesg\": [")?;
                json_started = true;
            }
            p.print(&mut out, &parse_syslog_line(&line))?;
        }
        if o.json {
            out.write_all(if json_started { b"\n   ]\n}\n" } else { b"{\n   \"dmesg\": [\n   ]\n}\n" })?;
        }
        return Ok(0);
    }

    let mut kmsg_file: Option<File> = None;
    let recs: Vec<Rec> = if o.syslog_only || o.read_clear {
        // clearing needs syslog(2); /dev/kmsg is read-only
        read_syslog(&o, o.read_clear).map_err(|e| ctx("read kernel buffer failed", e))?
    } else {
        match read_kmsg(false) {
            Ok((r, f)) => {
                kmsg_file = Some(f);
                r
            }
            Err(e) if e.kind() == io::ErrorKind::PermissionDenied && !o.follow => {
                read_syslog(&o, false).map_err(|e2| ctx("read kernel buffer failed", e2))?
            }
            Err(_) if !o.follow => read_syslog(&o, false).map_err(|e| ctx("read kernel buffer failed", e))?,
            Err(e) => return Err(ctx("cannot open /dev/kmsg", e)),
        }
    };
    if o.json {
        out.write_all(b"{\n   \"dmesg\": [")?;
    }
    if !o.follow_new {
        for r in &recs {
            p.print(&mut out, r)?;
        }
    }
    if o.json {
        out.write_all(b"\n   ]\n}\n")?;
    }
    out.flush()?;
    if o.follow {
        let mut f = match kmsg_file {
            Some(f) => f,
            None => File::open("/dev/kmsg").map_err(|e| ctx("cannot open /dev/kmsg", e))?,
        };
        follow(&mut f, &mut p, &mut out)?;
    }
    Ok(0)
}

fn ctx(what: &str, e: io::Error) -> io::Error {
    io::Error::new(e.kind(), format!("{}: {}", what, io_msg(&e)))
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    match main_inner() {
        Ok(c) => std::process::exit(c),
        Err(e) if e.kind() == io::ErrorKind::BrokenPipe => std::process::exit(0),
        Err(e) => {
            eprintln!("dmesg: {}", e);
            std::process::exit(1);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn kmsg_records() {
        let r = parse_kmsg(b"6,339,5140900,-;NET: Registered protocol family 10\n SUBSYSTEM=net\n").unwrap();
        assert_eq!(r.pri, 6);
        assert_eq!(r.ts_us, Some(5140900));
        assert_eq!(r.msg, b"NET: Registered protocol family 10");
        let r = parse_kmsg(b"4,1,2,-;a\\x0ab\n").unwrap();
        assert_eq!(r.msg, b"a\nb");
    }

    #[test]
    fn syslog_lines() {
        let r = parse_syslog_line(b"<6>[    1.500000] hello");
        assert_eq!(r.pri, 6);
        assert_eq!(r.ts_us, Some(1_500_000));
        assert_eq!(r.msg, b"hello");
        let r = parse_syslog_line(b"plain");
        assert_eq!(r.msg, b"plain");
    }

    #[test]
    fn lists() {
        assert_eq!(parse_list("err,warn", &LEVELS, "level"), vec![3, 4]);
        assert_eq!(parse_list("kern,daemon", &FACILITIES, "facility"), vec![0, 3]);
    }

    #[test]
    fn times() {
        assert!(parse_time("2020-01-02 03:04:05").is_some());
        assert!(parse_time("@100").is_some());
        assert!(parse_time("1 hour ago").is_some());
        assert!(parse_time("garbage").is_none());
    }
}
