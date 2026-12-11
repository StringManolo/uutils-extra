// watch - execute a program periodically, showing output fullscreen (procps compatible subset).

use std::collections::HashSet;
use std::env;
use std::ffi::CString;
use std::fs::File;
use std::io::{self, Read, Write};
use std::os::unix::io::FromRawFd;
use std::process::{self, Command, Stdio};
use std::sync::atomic::{AtomicBool, Ordering};
use std::thread;
use std::time::{Duration, Instant};

const VERSION: &str = env!("CARGO_PKG_VERSION");

static STOP: AtomicBool = AtomicBool::new(false);

extern "C" fn on_signal(_: libc::c_int) {
    STOP.store(true, Ordering::SeqCst);
}

struct Opts {
    interval: f64,
    diff: bool,
    permanent: bool,
    no_title: bool,
    beep: bool,
    errexit: bool,
    chgexit: bool,
    equexit: Option<u32>,
    color: bool,
    precise: bool,
    exec: bool,
    wrap: bool,
    command: Vec<String>,
}

fn help() {
    println!(
        "
Usage:
 watch [options] command

Options:
  -b, --beep             beep if command has a non-zero exit
  -c, --color            interpret ANSI color and style sequences
  -C, --no-color         do not interpret ANSI color and style sequences
  -d, --differences[=<permanent>]
                         highlight changes between updates
  -e, --errexit          exit if command has a non-zero exit
  -g, --chgexit          exit when output from command changes
  -q, --equexit <cycles>
                         exit when output from command does not change
  -n, --interval <secs>  seconds to wait between updates
  -p, --precise          attempt run command in precise intervals
  -r, --no-rerun         do not rerun program on window resize
  -t, --no-title         turn off header
  -w, --no-wrap          turn off line wrapping
  -x, --exec             pass command to exec instead of \"sh -c\"

 -h, --help     display this help and exit
 -v, --version  output version information and exit

For more details see watch(1)."
    );
}

fn die(msg: &str) -> ! {
    eprintln!("watch: {}", msg);
    process::exit(1);
}

fn parse_interval(v: &str) -> f64 {
    match v.replace(',', ".").parse::<f64>() {
        Ok(n) if n.is_finite() && n >= 0.0 => n.max(0.1),
        _ => die(&format!("failed to parse argument: '{}'", v)),
    }
}

fn parse_args() -> Opts {
    let mut o = Opts {
        interval: env::var("WATCH_INTERVAL").ok().map(|v| parse_interval(&v)).unwrap_or(2.0),
        diff: false,
        permanent: false,
        no_title: false,
        beep: false,
        errexit: false,
        chgexit: false,
        equexit: None,
        color: false,
        precise: false,
        exec: false,
        wrap: true,
        command: vec![],
    };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    while i < args.len() {
        let a = args[i].clone();
        if a == "--" {
            i += 1;
            break;
        }
        if !a.starts_with('-') || a == "-" {
            break;
        }
        i += 1;
        if let Some(long) = a.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            let val = |i: &mut usize| -> String {
                inline.clone().unwrap_or_else(|| {
                    *i += 1;
                    args.get(*i - 1).cloned().unwrap_or_else(|| die(&format!("option '--{}' requires an argument", name)))
                })
            };
            match name {
                "beep" => o.beep = true,
                "color" => o.color = true,
                "no-color" => o.color = false,
                "differences" => {
                    o.diff = true;
                    o.permanent = inline.as_deref().map(|v| v == "permanent").unwrap_or(false);
                }
                "errexit" => o.errexit = true,
                "chgexit" => o.chgexit = true,
                "equexit" => o.equexit = Some(val(&mut i).parse().unwrap_or_else(|_| die("failed to parse cycles"))),
                "interval" => o.interval = parse_interval(&val(&mut i)),
                "precise" => o.precise = true,
                "no-rerun" => {}
                "no-title" => o.no_title = true,
                "no-wrap" => o.wrap = false,
                "exec" => o.exec = true,
                "help" => {
                    help();
                    process::exit(0);
                }
                "version" => {
                    println!("watch (uutils-extra) {}", VERSION);
                    process::exit(0);
                }
                _ => die(&format!("unrecognized option '--{}'", name)),
            }
            continue;
        }
        let chars: Vec<char> = a[1..].chars().collect();
        let mut j = 0;
        while j < chars.len() {
            let c = chars[j];
            j += 1;
            match c {
                'b' => o.beep = true,
                'c' => o.color = true,
                'C' => o.color = false,
                'd' => {
                    o.diff = true;
                    // -d=permanent / -dpermanent
                    let rest: String = chars[j..].iter().collect();
                    if rest.trim_start_matches('=') == "permanent" {
                        o.permanent = true;
                        j = chars.len();
                    }
                }
                'e' => o.errexit = true,
                'g' => o.chgexit = true,
                'p' => o.precise = true,
                'r' => {}
                't' => o.no_title = true,
                'w' => o.wrap = false,
                'x' => o.exec = true,
                'h' => {
                    help();
                    process::exit(0);
                }
                'v' | 'V' => {
                    println!("watch (uutils-extra) {}", VERSION);
                    process::exit(0);
                }
                'n' | 'q' => {
                    let rest: String = chars[j..].iter().collect();
                    j = chars.len();
                    let v = if !rest.is_empty() {
                        rest
                    } else {
                        i += 1;
                        args.get(i - 1).cloned().unwrap_or_else(|| die(&format!("option requires an argument -- '{}'", c)))
                    };
                    if c == 'n' {
                        o.interval = parse_interval(&v);
                    } else {
                        o.equexit = Some(v.parse().unwrap_or_else(|_| die("failed to parse cycles")));
                    }
                }
                _ => die(&format!("invalid option -- '{}'", c)),
            }
        }
    }
    o.command = args[i..].to_vec();
    if o.command.is_empty() {
        eprintln!("Usage: watch [options] command\nTry 'watch --help' for more information.");
        process::exit(1);
    }
    o
}

fn term_size() -> Option<(usize, usize)> {
    let mut ws: libc::winsize = unsafe { std::mem::zeroed() };
    let r = unsafe { libc::ioctl(libc::STDOUT_FILENO, libc::TIOCGWINSZ as _, &mut ws) };
    if r == 0 && ws.ws_col > 0 && ws.ws_row > 0 {
        Some((ws.ws_col as usize, ws.ws_row as usize))
    } else {
        None
    }
}

fn hostname() -> String {
    let mut buf = [0u8; 256];
    unsafe {
        if libc::gethostname(buf.as_mut_ptr() as *mut libc::c_char, buf.len()) != 0 {
            return String::new();
        }
    }
    let end = buf.iter().position(|&b| b == 0).unwrap_or(buf.len());
    String::from_utf8_lossy(&buf[..end]).into_owned()
}

fn now_string() -> String {
    let t: libc::time_t = unsafe { libc::time(std::ptr::null_mut()) };
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&t, &mut tm);
    }
    let f = CString::new("%a %b %e %H:%M:%S %Y").unwrap();
    let mut buf = vec![0u8; 64];
    let n = unsafe { libc::strftime(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), f.as_ptr(), &tm) };
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

/// Runs the command with stdout and stderr merged; returns (output, exit status).
fn run(o: &Opts) -> io::Result<(Vec<u8>, i32)> {
    let mut fds = [0 as libc::c_int; 2];
    if unsafe { libc::pipe(fds.as_mut_ptr()) } != 0 {
        return Err(io::Error::last_os_error());
    }
    let (rfd, wfd) = (fds[0], fds[1]);
    let wfd2 = unsafe { libc::dup(wfd) };
    let mut cmd = if o.exec {
        let mut c = Command::new(&o.command[0]);
        c.args(&o.command[1..]);
        c
    } else {
        let mut c = Command::new("sh");
        c.arg("-c").arg(o.command.join(" "));
        c
    };
    cmd.stdin(Stdio::null());
    cmd.stdout(unsafe { Stdio::from(File::from_raw_fd(wfd)) });
    cmd.stderr(unsafe { Stdio::from(File::from_raw_fd(wfd2)) });
    let mut child = match cmd.spawn() {
        Ok(c) => c,
        Err(e) => {
            unsafe {
                libc::close(rfd);
            }
            return Err(e);
        }
    };
    drop(cmd); // closes the parent's copies of the write ends
    let mut reader = unsafe { File::from_raw_fd(rfd) };
    let mut out = Vec::new();
    reader.read_to_end(&mut out)?;
    let status = child.wait()?;
    Ok((out, status.code().unwrap_or(128)))
}

/// Splits into display lines, applying wrapping/truncation; ANSI sequences count as zero width.
fn layout(out: &[u8], width: usize, wrap: bool, color: bool) -> Vec<Vec<char>> {
    let text = String::from_utf8_lossy(out);
    let mut lines: Vec<Vec<char>> = Vec::new();
    for raw in text.split('\n') {
        let mut cur: Vec<char> = Vec::new();
        let mut col = 0;
        let mut chars = raw.chars().peekable();
        let mut pushed_any = false;
        while let Some(c) = chars.next() {
            pushed_any = true;
            if c == '\x1b' && color {
                // keep the whole escape sequence, zero width
                cur.push(c);
                if chars.peek() == Some(&'[') {
                    while let Some(n) = chars.next() {
                        cur.push(n);
                        if n.is_ascii_alphabetic() {
                            break;
                        }
                    }
                }
                continue;
            }
            if c == '\r' || (c.is_control() && c != '\t') {
                continue;
            }
            if c == '\t' {
                let n = 8 - col % 8;
                for _ in 0..n {
                    if col >= width {
                        if wrap {
                            lines.push(std::mem::take(&mut cur));
                            col = 0;
                        } else {
                            break;
                        }
                    }
                    cur.push(' ');
                    col += 1;
                }
                continue;
            }
            if col >= width {
                if wrap {
                    lines.push(std::mem::take(&mut cur));
                    col = 0;
                } else {
                    continue;
                }
            }
            cur.push(c);
            col += 1;
        }
        let _ = pushed_any;
        lines.push(cur);
    }
    if lines.last().map(|l| l.is_empty()).unwrap_or(false) {
        lines.pop(); // the newline that ends the output
    }
    lines
}

fn main_loop(o: &Opts) -> i32 {
    let tty = unsafe { libc::isatty(libc::STDOUT_FILENO) } != 0;
    let host = hostname();
    let mut stdout = io::stdout();
    let mut prev: Option<Vec<Vec<char>>> = None;
    let mut permanent: HashSet<(usize, usize)> = HashSet::new();
    let mut unchanged = 0u32;
    let mut cycle_start = Instant::now();
    if tty {
        let _ = write!(stdout, "\x1b[?1049h\x1b[?25l\x1b[2J");
    }
    let restore = |stdout: &mut io::Stdout| {
        if tty {
            let _ = write!(stdout, "\x1b[?25h\x1b[?1049l");
            let _ = stdout.flush();
        }
    };
    let mut message: Option<String> = None;
    loop {
        let (width, height) = if tty { term_size().unwrap_or((80, 24)) } else { (80, 24) };
        let (out, status) = match run(o) {
            Ok(r) => r,
            Err(e) => {
                restore(&mut stdout);
                eprintln!("watch: unable to run '{}': {}", o.command.join(" "), e.to_string().split(" (os error").next().unwrap_or(""));
                return 2;
            }
        };
        let lines = layout(&out, width, o.wrap, o.color);
        let mut frame = String::new();
        if tty {
            frame.push_str("\x1b[H");
        }
        let mut used = 0;
        if !o.no_title {
            let left = format!("Every {:.1}s: {}", o.interval, o.command.join(" "));
            let right = format!("{}: {}", host, now_string());
            let l: String = left.chars().take(width.saturating_sub(right.chars().count() + 1)).collect();
            let pad = width.saturating_sub(l.chars().count() + right.chars().count());
            frame.push_str(&l);
            frame.push_str(&" ".repeat(pad));
            frame.push_str(&right);
            frame.push_str(if tty { "\x1b[K\n\x1b[K\n" } else { "\n\n" });
            used = 2;
        }
        let room = if tty { height.saturating_sub(used) } else { usize::MAX };
        let changed_now = prev.as_ref().map(|p| p != &lines).unwrap_or(false);
        for (ln, line) in lines.iter().take(room).enumerate() {
            let mut hl = false;
            for (col, &ch) in line.iter().enumerate() {
                let differs = o.diff
                    && prev.as_ref().map(|p| p.get(ln).and_then(|l| l.get(col)) != Some(&ch)).unwrap_or(false);
                if differs && o.permanent {
                    permanent.insert((ln, col));
                }
                let on = o.diff && tty && (differs || (o.permanent && permanent.contains(&(ln, col))));
                if on && !hl {
                    frame.push_str("\x1b[7m");
                    hl = true;
                } else if !on && hl {
                    frame.push_str("\x1b[27m");
                    hl = false;
                }
                frame.push(ch);
            }
            if hl {
                frame.push_str("\x1b[27m");
            }
            if o.color && tty {
                frame.push_str("\x1b[0m");
            }
            frame.push_str(if tty { "\x1b[K\n" } else { "\n" });
        }
        if tty {
            frame.push_str("\x1b[J");
            if let Some(m) = &message {
                frame.push_str(m);
            }
        }
        let _ = stdout.write_all(frame.as_bytes());
        if o.beep && status != 0 {
            let _ = stdout.write_all(b"\x07");
        }
        let _ = stdout.flush();

        if o.errexit && status != 0 {
            restore(&mut stdout);
            eprintln!("watch: command exit with a non-zero status ({})", status);
            return 8;
        }
        if changed_now {
            unchanged = 0;
            if o.chgexit {
                restore(&mut stdout);
                return 0;
            }
        } else if prev.is_some() {
            unchanged += 1;
            if o.equexit.map(|n| unchanged >= n).unwrap_or(false) {
                restore(&mut stdout);
                return 0;
            }
        }
        prev = Some(lines);
        message = None;

        // wait for the next cycle
        let wait = Duration::from_secs_f64(o.interval);
        let deadline = if o.precise { cycle_start + wait } else { Instant::now() + wait };
        while Instant::now() < deadline {
            if STOP.load(Ordering::SeqCst) {
                break;
            }
            thread::sleep(Duration::from_millis(50).min(deadline.saturating_duration_since(Instant::now())));
        }
        cycle_start = if o.precise { deadline } else { Instant::now() };
        if STOP.load(Ordering::SeqCst) {
            break;
        }
    }
    restore(&mut stdout);
    0
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let o = parse_args();
    unsafe {
        libc::signal(libc::SIGINT, on_signal as usize as libc::sighandler_t);
        libc::signal(libc::SIGTERM, on_signal as usize as libc::sighandler_t);
        libc::signal(libc::SIGHUP, on_signal as usize as libc::sighandler_t);
    }
    process::exit(main_loop(&o));
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn layout_wraps_and_truncates() {
        let l = layout(b"abcdefgh\nxy\n", 5, true, false);
        assert_eq!(l.len(), 3);
        assert_eq!(l[0].iter().collect::<String>(), "abcde");
        assert_eq!(l[1].iter().collect::<String>(), "fgh");
        let l = layout(b"abcdefgh\n", 5, false, false);
        assert_eq!(l.len(), 1);
        assert_eq!(l[0].len(), 5);
    }

    #[test]
    fn intervals() {
        assert_eq!(parse_interval("0.5"), 0.5);
        assert_eq!(parse_interval("0"), 0.1);
        assert_eq!(parse_interval("1,5"), 1.5);
    }
}
