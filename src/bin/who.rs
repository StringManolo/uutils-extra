// who - show who is logged on (GNU coreutils compatible output).
//
// The utmp record layout read here is the fixed 384-byte Linux/glibc one, written in native
// byte order, which is the same on every Linux architecture.

use std::env;
use std::ffi::CStr;
use std::fs;
use std::io::Write;
use std::os::unix::fs::MetadataExt;
use std::path::PathBuf;
use std::process;
use std::time::{SystemTime, UNIX_EPOCH};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const UTMP_RECORD_SIZE: usize = 384;

const EMPTY: i16 = 0;
const RUN_LVL: i16 = 1;
const BOOT_TIME: i16 = 2;
const NEW_TIME: i16 = 3;
const INIT_PROCESS: i16 = 5;
const LOGIN_PROCESS: i16 = 6;
const USER_PROCESS: i16 = 7;
const DEAD_PROCESS: i16 = 8;

#[derive(Default)]
struct Options {
    boot: bool,
    dead: bool,
    heading: bool,
    login: bool,
    process: bool,
    count: bool,
    runlevel: bool,
    short: bool,
    time_change: bool,
    mesg: bool,
    users: bool,
    am_i: bool,
    all: bool,
    file: Option<PathBuf>,
}

struct Record {
    kind: i16,
    pid: i32,
    line: String,
    id: String,
    user: String,
    host: String,
    timestamp: i64,
    termination: i16,
    exit: i16,
}

fn field_string(data: &[u8]) -> String {
    let end = data.iter().position(|b| *b == 0).unwrap_or(data.len());
    String::from_utf8_lossy(&data[..end]).into_owned()
}

fn read_i16(d: &[u8], o: usize) -> i16 {
    i16::from_ne_bytes([d[o], d[o + 1]])
}

fn read_i32(d: &[u8], o: usize) -> i32 {
    i32::from_ne_bytes([d[o], d[o + 1], d[o + 2], d[o + 3]])
}

fn parse_record(d: &[u8]) -> Option<Record> {
    if d.len() < UTMP_RECORD_SIZE {
        return None;
    }
    let kind = read_i16(d, 0);
    if !(EMPTY..=DEAD_PROCESS).contains(&kind) {
        return None;
    }
    // type 0, pid 4, line 8, id 40, user 44, host 76, exit 332, session 336, time 340
    Some(Record {
        kind,
        pid: read_i32(d, 4),
        line: field_string(&d[8..40]),
        id: field_string(&d[40..44]),
        user: field_string(&d[44..76]),
        host: field_string(&d[76..332]),
        timestamp: read_i32(d, 340) as i64,
        termination: read_i16(d, 332),
        exit: read_i16(d, 334),
    })
}

fn find_utmp() -> Option<PathBuf> {
    if let Some(p) = env::var_os("UTMP_FILE") {
        let p = PathBuf::from(p);
        if p.is_file() {
            return Some(p);
        }
    }
    ["/var/run/utmp", "/run/utmp", "/var/adm/utmp"].iter().map(PathBuf::from).find(|p| p.is_file())
}

fn iso_time_format() -> bool {
    // Like GNU: the C/POSIX locale uses "%b %e %H:%M", every other locale the ISO style.
    for v in ["LC_ALL", "LC_TIME", "LANG"] {
        if let Some(x) = env::var_os(v) {
            let x = x.to_string_lossy().into_owned();
            if !x.is_empty() {
                return x != "C" && x != "POSIX";
            }
        }
    }
    false
}

fn strftime(fmt: &str, secs: i64) -> String {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&t, &mut tm);
    }
    let c = std::ffi::CString::new(fmt).unwrap();
    let mut buf = vec![0u8; 64];
    let n = unsafe { libc::strftime(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), c.as_ptr(), &tm) };
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

fn now() -> i64 {
    SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0)
}

fn print_help() {
    println!(
        "Usage: who [OPTION]... [ FILE | ARG1 ARG2 ]
Print information about users who are currently logged in.

  -a, --all         same as -b -d --login -p -r -t -T -u
  -b, --boot        time of last system boot
  -d, --dead        print dead processes
  -H, --heading     print line of column headings
  -l, --login       print system login processes
      --lookup      attempt to canonicalize hostnames via DNS (accepted; no lookup is done)
  -m                only hostname and user associated with stdin
  -p, --process     print active processes spawned by init
  -q, --count       all login names and number of users logged on
  -r, --runlevel    print current runlevel
  -s, --short       print only name, line, and time (default)
  -t, --time        print last system clock change
  -T, -w, --mesg    add user's message status as +, - or ?
  -u, --users       list users logged in
      --message     same as -T
      --writable    same as -T
      --utmp FILE   use FILE instead of the default utmp file
      --help        display this help and exit
      --version     output version information and exit

If FILE is not specified, use /var/run/utmp.  /var/log/wtmp as FILE is common.
If ARG1 ARG2 given, -m presumed: 'am i' or 'mom likes' are usual."
    );
}

fn parse_args() -> Options {
    let mut o = Options::default();
    let mut operands: Vec<String> = Vec::new();
    let mut args = env::args().skip(1);
    let mut only_operands = false;
    while let Some(a) = args.next() {
        if only_operands || !a.starts_with('-') || a == "-" {
            operands.push(a);
            continue;
        }
        if a == "--" {
            only_operands = true;
            continue;
        }
        if let Some(l) = a.strip_prefix("--") {
            match l {
                "all" => o.all = true,
                "boot" => o.boot = true,
                "dead" => o.dead = true,
                "heading" => o.heading = true,
                "login" => o.login = true,
                "lookup" => {}
                "process" => o.process = true,
                "count" => o.count = true,
                "runlevel" => o.runlevel = true,
                "short" => o.short = true,
                "time" => o.time_change = true,
                "mesg" | "message" | "writable" => o.mesg = true,
                "users" => o.users = true,
                "utmp" => {
                    o.file = Some(PathBuf::from(args.next().unwrap_or_else(|| {
                        eprintln!("who: option '--utmp' requires an argument");
                        process::exit(1);
                    })))
                }
                "help" => {
                    print_help();
                    process::exit(0);
                }
                "version" => {
                    println!("who (uutils-extra) {}", VERSION);
                    process::exit(0);
                }
                _ => {
                    eprintln!("who: unrecognized option '--{}'", l);
                    eprintln!("Try 'who --help' for more information.");
                    process::exit(1);
                }
            }
            continue;
        }
        for c in a[1..].chars() {
            match c {
                'a' => o.all = true,
                'b' => o.boot = true,
                'd' => o.dead = true,
                'H' => o.heading = true,
                'l' => o.login = true,
                'm' => o.am_i = true,
                'p' => o.process = true,
                'q' => o.count = true,
                'r' => o.runlevel = true,
                's' => o.short = true,
                't' => o.time_change = true,
                'T' | 'w' => o.mesg = true,
                'u' => o.users = true,
                'i' => {}
                _ => {
                    eprintln!("who: invalid option -- '{}'", c);
                    eprintln!("Try 'who --help' for more information.");
                    process::exit(1);
                }
            }
        }
    }
    match operands.len() {
        0 => {}
        1 => o.file = Some(PathBuf::from(&operands[0])),
        2 => o.am_i = true,
        _ => {
            eprintln!("who: extra operand '{}'", operands[2]);
            eprintln!("Try 'who --help' for more information.");
            process::exit(1);
        }
    }
    if o.all {
        o.boot = true;
        o.dead = true;
        o.login = true;
        o.process = true;
        o.runlevel = true;
        o.time_change = true;
        o.mesg = true;
        o.users = true;
    }
    o
}

#[derive(Clone, Copy)]
struct Fmt {
    mesg: bool,
    long: bool, // PID column
    idle: bool, // IDLE column
    exit: bool,
    iso: bool,
}

impl Fmt {
    fn time_str(&self, t: i64) -> String {
        if self.iso {
            strftime("%Y-%m-%d %H:%M", t)
        } else {
            strftime("%b %e %H:%M", t)
        }
    }

    fn time_width(&self) -> usize {
        if self.iso {
            16
        } else {
            12
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn line(&self, name: &str, mesg: char, line: &str, time: &str, idle: &str, pid: Option<i32>, comment: &str, exit: &str) -> String {
        let mut s = format!("{:<8}", name);
        if self.mesg {
            s.push(' ');
            s.push(mesg);
        }
        s.push_str(&format!(" {:<12} {:<w$}", line, time, w = self.time_width()));
        if self.idle {
            s.push_str(&format!(" {:<6}", idle));
        }
        if self.long {
            match pid {
                Some(p) => s.push_str(&format!(" {:>10}", p)),
                None => s.push_str(&format!(" {:>10}", "")),
            }
        }
        if !comment.is_empty() {
            s.push(' ');
            s.push_str(comment);
        }
        s.push_str(exit);
        s.trim_end().to_string()
    }

    fn heading(&self) -> String {
        let mut s = format!("{:<8}", "NAME");
        if self.mesg {
            s.push_str("  ");
        }
        s.push_str(&format!(" {:<12} {:<w$}", "LINE", "TIME", w = self.time_width()));
        if self.idle {
            s.push_str(&format!(" {:<6}", "IDLE"));
        }
        if self.long {
            s.push_str(&format!(" {:>10}", "PID"));
        }
        s.push_str(" COMMENT");
        if self.exit {
            s.push_str("  EXIT");
        }
        s
    }

    // boot / runlevel / clock-change lines have no name, idle or pid columns
    fn special(&self, label: &str, t: i64, comment: &str) -> String {
        let mut s = format!("{:<8}", "");
        if self.mesg {
            s.push_str("  ");
        }
        s.push_str(&format!(" {:<12} {}", label, self.time_str(t)));
        if !comment.is_empty() {
            s.push_str(&format!(" {}", comment));
        }
        s
    }
}

fn device_info(line: &str) -> (char, String) {
    // message state and idle time from the terminal device
    if line.is_empty() || line.starts_with(':') {
        return ('?', "  ?".into());
    }
    let path = if line.starts_with('/') { line.to_string() } else { format!("/dev/{}", line) };
    match fs::metadata(&path) {
        Ok(m) => {
            let mesg = if m.mode() & 0o020 != 0 { '+' } else { '-' };
            let idle = now() - m.atime();
            let s = if idle < 60 {
                "  .".to_string()
            } else if idle < 86400 {
                format!("{:02}:{:02}", idle / 3600, (idle % 3600) / 60)
            } else {
                " old".to_string()
            };
            (mesg, s)
        }
        Err(_) => ('?', "  ?".into()),
    }
}

fn host_comment(host: &str) -> String {
    if host.is_empty() {
        String::new()
    } else {
        format!("({})", host)
    }
}

fn run() -> i32 {
    let o = parse_args();
    let path = match o.file.clone().or_else(find_utmp) {
        Some(p) => p,
        None => {
            if o.count {
                println!("\n# users=0");
            }
            return 0;
        }
    };
    let data = match fs::read(&path) {
        Ok(d) => d,
        Err(e) => {
            eprintln!("who: {}: {}", path.display(), e.to_string().split(" (os error").next().unwrap_or(""));
            return 1;
        }
    };
    let records: Vec<Record> =
        data.chunks_exact(UTMP_RECORD_SIZE).filter_map(parse_record).filter(|r| r.kind != EMPTY).collect();

    let users: Vec<&Record> = records.iter().filter(|r| r.kind == USER_PROCESS && !r.user.is_empty()).collect();
    if o.count {
        let names: Vec<&str> = users.iter().map(|r| r.user.as_str()).collect();
        println!("{}", names.join(" "));
        println!("# users={}", users.len());
        return 0;
    }

    let selectors = o.boot || o.dead || o.login || o.process || o.runlevel || o.time_change;
    let show_users = o.users || o.am_i || !selectors;
    let long = !o.short && (o.users || o.dead || o.login || o.process || o.boot || o.runlevel || o.time_change || o.all);
    let idle = !o.short && (o.users || o.dead || o.login || o.all);
    let f = Fmt { mesg: o.mesg, long, idle, exit: o.dead, iso: iso_time_format() };
    let fl = f;
    let mut out: Vec<String> = Vec::new();
    if o.heading {
        out.push(f.heading());
    }

    let my_tty: Option<String> = if o.am_i {
        let p = unsafe { libc::ttyname(libc::STDIN_FILENO) };
        if p.is_null() {
            None
        } else {
            let s = unsafe { CStr::from_ptr(p) }.to_string_lossy().into_owned();
            Some(s.strip_prefix("/dev/").unwrap_or(&s).to_string())
        }
    } else {
        None
    };

    for r in &records {
        match r.kind {
            USER_PROCESS if show_users && !r.user.is_empty() => {
                if o.am_i && my_tty.as_deref() != Some(r.line.as_str()) {
                    continue;
                }
                let (mesg, idle) = device_info(&r.line);
                let idle = if f.idle { idle } else { String::new() };
                out.push(f.line(&r.user, mesg, &r.line, &f.time_str(r.timestamp), &idle, Some(r.pid), &host_comment(&r.host), ""));
            }
            BOOT_TIME if o.boot && !o.am_i => out.push(f.special("system boot", r.timestamp, "")),
            RUN_LVL if o.runlevel && !o.am_i => {
                let cur = (r.pid & 0xff) as u8;
                let last = ((r.pid >> 8) & 0xff) as u8;
                let name = format!("run-level {}", if cur == 0 { '?' } else { cur as char });
                let comment = if last != 0 { format!("last={}", last as char) } else { String::new() };
                out.push(f.special(&name, r.timestamp, &comment));
            }
            NEW_TIME if o.time_change && !o.am_i => out.push(f.special("clock change", r.timestamp, "")),
            DEAD_PROCESS if o.dead && !o.am_i => {
                let exit = format!("  term={} exit={}", r.termination, r.exit);
                out.push(fl.line("", ' ', &r.line, &f.time_str(r.timestamp), "", Some(r.pid), &format!("id={}", r.id), &exit));
            }
            LOGIN_PROCESS if o.login && !o.am_i => {
                out.push(fl.line("LOGIN", ' ', &r.line, &f.time_str(r.timestamp), "", Some(r.pid), &format!("id={}", r.id), ""));
            }
            INIT_PROCESS if o.process && !o.am_i => {
                out.push(fl.line("", ' ', &r.line, &f.time_str(r.timestamp), "", Some(r.pid), &format!("id={}", r.id), ""));
            }
            _ => {}
        }
    }
    let stdout = std::io::stdout();
    let mut w = std::io::BufWriter::new(stdout.lock());
    for l in out {
        if writeln!(w, "{}", l).is_err() {
            break;
        }
    }
    0
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    process::exit(run());
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn heading_widths() {
        let f = Fmt { mesg: false, long: false, idle: false, exit: false, iso: false };
        assert_eq!(f.heading(), "NAME     LINE         TIME         COMMENT");
        let f = Fmt { mesg: false, long: true, idle: true, exit: false, iso: false };
        assert_eq!(f.heading(), "NAME     LINE         TIME         IDLE          PID COMMENT");
    }
}
