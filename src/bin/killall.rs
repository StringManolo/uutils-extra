// killall - kill processes by name (psmisc compatible subset).

use regex::RegexBuilder;
use std::env;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::process;
use std::thread;
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn signals() -> Vec<(&'static str, i32)> {
    vec![
        ("HUP", libc::SIGHUP),
        ("INT", libc::SIGINT),
        ("QUIT", libc::SIGQUIT),
        ("ILL", libc::SIGILL),
        ("TRAP", libc::SIGTRAP),
        ("ABRT", libc::SIGABRT),
        ("BUS", libc::SIGBUS),
        ("FPE", libc::SIGFPE),
        ("KILL", libc::SIGKILL),
        ("USR1", libc::SIGUSR1),
        ("SEGV", libc::SIGSEGV),
        ("USR2", libc::SIGUSR2),
        ("PIPE", libc::SIGPIPE),
        ("ALRM", libc::SIGALRM),
        ("TERM", libc::SIGTERM),
        ("CHLD", libc::SIGCHLD),
        ("CONT", libc::SIGCONT),
        ("STOP", libc::SIGSTOP),
        ("TSTP", libc::SIGTSTP),
        ("TTIN", libc::SIGTTIN),
        ("TTOU", libc::SIGTTOU),
        ("URG", libc::SIGURG),
        ("XCPU", libc::SIGXCPU),
        ("XFSZ", libc::SIGXFSZ),
        ("VTALRM", libc::SIGVTALRM),
        ("PROF", libc::SIGPROF),
        ("WINCH", libc::SIGWINCH),
        ("IO", libc::SIGIO),
        ("PWR", libc::SIGPWR),
        ("SYS", libc::SIGSYS),
    ]
}

fn parse_signal(s: &str) -> Option<i32> {
    if let Ok(n) = s.parse::<i32>() {
        return Some(n);
    }
    let up = s.to_ascii_uppercase();
    let name = up.strip_prefix("SIG").unwrap_or(&up);
    signals().into_iter().find(|(n, _)| *n == name).map(|(_, v)| v)
}

#[derive(Default)]
struct Opts {
    exact: bool,
    icase: bool,
    pgroup: bool,
    interactive: bool,
    quiet: bool,
    regex: bool,
    user: Option<u32>,
    verbose: bool,
    wait: bool,
    younger: Option<f64>,
    older: Option<f64>,
    signal: i32,
}

struct Proc {
    pid: i32,
    pgrp: i32,
    comm: String,
    exe_base: Option<String>,
    uid: u32,
    age: f64,
}

fn help() {
    println!("Usage: killall [OPTION]... [--] NAME...");
    println!("       killall -l");
    println!("Send a signal (default TERM) to all processes with the given names.");
    println!();
    println!("  -e, --exact          require an exact match for very long names");
    println!("  -I, --ignore-case    case insensitive process name match");
    println!("  -g, --process-group  kill process group instead of process");
    println!("  -i, --interactive    ask for confirmation before killing");
    println!("  -l, --list           list all known signal names");
    println!("  -q, --quiet          don't print complaints");
    println!("  -r, --regexp         interpret NAME as an extended regular expression");
    println!("  -s, --signal SIGNAL  send this signal instead of SIGTERM (also -SIGNAL)");
    println!("  -u, --user USER      kill only process(es) running as USER");
    println!("  -v, --verbose        report if the signal was successfully sent");
    println!("  -w, --wait           wait for processes to die");
    println!("  -y, --younger-than TIME  kill processes younger than TIME (e.g. 5m, 2h)");
    println!("  -o, --older-than TIME    kill processes older than TIME");
    println!("  -Z, --context, -n, --ns  accepted for compatibility");
    println!("  -V, --version        display version information");
}

fn parse_time(s: &str) -> Option<f64> {
    // psmisc syntax: a number followed by s, m, h, d, w, M or y; sums of several are allowed
    let mut total = 0.0;
    let mut num = String::new();
    for c in s.chars() {
        if c.is_ascii_digit() {
            num.push(c);
            continue;
        }
        let n: f64 = num.parse().ok()?;
        num.clear();
        total += n * match c {
            's' => 1.0,
            'm' => 60.0,
            'h' => 3600.0,
            'd' => 86400.0,
            'w' => 604800.0,
            'M' => 2_592_000.0,
            'y' => 31_536_000.0,
            _ => return None,
        };
    }
    if !num.is_empty() {
        return None;
    }
    Some(total)
}

fn uid_of(name: &str) -> Option<u32> {
    if let Ok(n) = name.parse() {
        return Some(n);
    }
    let s = fs::read_to_string("/etc/passwd").ok()?;
    s.lines().find_map(|l| {
        let f: Vec<&str> = l.split(':').collect();
        (f.len() > 2 && f[0] == name).then(|| f[2].parse().ok()).flatten()
    })
}

fn scan() -> Vec<Proc> {
    let uptime: f64 = fs::read_to_string("/proc/uptime").ok().and_then(|s| s.split_whitespace().next().and_then(|v| v.parse().ok())).unwrap_or(0.0);
    let tck = {
        let v = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
        if v > 0 {
            v as f64
        } else {
            100.0
        }
    };
    let mut v = Vec::new();
    let Ok(rd) = fs::read_dir("/proc") else { return v };
    for e in rd.flatten() {
        let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
        let Ok(stat) = fs::read_to_string(format!("/proc/{}/stat", pid)) else { continue };
        let (Some(o), Some(c)) = (stat.find('('), stat.rfind(')')) else { continue };
        let comm = stat[o + 1..c].to_string();
        let rest: Vec<&str> = stat[c + 1..].split_whitespace().collect();
        if rest.first() == Some(&"Z") {
            continue; // nothing to kill in a zombie
        }
        let pgrp = rest.get(2).and_then(|x| x.parse().ok()).unwrap_or(0);
        let start: f64 = rest.get(19).and_then(|x| x.parse().ok()).unwrap_or(0.0);
        let uid = fs::metadata(format!("/proc/{}", pid)).map(|m| m.uid()).unwrap_or(0);
        let exe_base = fs::read_link(format!("/proc/{}/exe", pid))
            .ok()
            .map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").rsplit('/').next().unwrap_or("").to_string());
        v.push(Proc { pid, pgrp, comm, exe_base, uid, age: uptime - start / tck });
    }
    v
}

fn name_matches(o: &Opts, p: &Proc, pat: &str, re: &Option<regex::Regex>) -> bool {
    let fold = |s: &str| if o.icase { s.to_lowercase() } else { s.to_string() };
    if let Some(re) = re {
        return re.is_match(&p.comm) || p.exe_base.as_deref().map(|e| re.is_match(e)).unwrap_or(false);
    }
    let want = fold(pat.rsplit('/').next().unwrap_or(pat));
    // comm holds only 15 characters; longer names are compared with the executable's name
    if want.len() > 15 {
        return p.exe_base.as_deref().map(|e| fold(e) == want).unwrap_or(false) || (!o.exact && fold(&p.comm) == want[..15]);
    }
    fold(&p.comm) == want
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let args: Vec<String> = env::args().skip(1).collect();
    let mut o = Opts { signal: libc::SIGTERM, ..Default::default() };
    let mut names: Vec<String> = Vec::new();
    let mut i = 0;
    let mut only = false;
    while i < args.len() {
        let a = args[i].clone();
        i += 1;
        if only || !a.starts_with('-') || a == "-" {
            names.push(a);
            continue;
        }
        if a == "--" {
            only = true;
            continue;
        }
        let take = |i: &mut usize, what: &str| -> String {
            if *i >= args.len() {
                eprintln!("killall: option '{}' requires an argument", what);
                process::exit(1);
            }
            *i += 1;
            args[*i - 1].clone()
        };
        if let Some(long) = a.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            match name {
                "exact" => o.exact = true,
                "ignore-case" => o.icase = true,
                "process-group" => o.pgroup = true,
                "interactive" => o.interactive = true,
                "list" => {
                    println!("{}", signals().iter().map(|s| s.0).collect::<Vec<_>>().join(" "));
                    return;
                }
                "quiet" => o.quiet = true,
                "regexp" => o.regex = true,
                "signal" => {
                    let v = inline.unwrap_or_else(|| take(&mut i, "--signal"));
                    o.signal = parse_signal(&v).unwrap_or_else(|| {
                        eprintln!("killall: Unknown signal {}", v);
                        process::exit(1)
                    });
                }
                "user" => {
                    let v = inline.unwrap_or_else(|| take(&mut i, "--user"));
                    o.user = Some(uid_of(&v).unwrap_or_else(|| {
                        eprintln!("killall: Cannot find user {}", v);
                        process::exit(1)
                    }));
                }
                "verbose" => o.verbose = true,
                "wait" => o.wait = true,
                "younger-than" => o.younger = parse_time(&inline.unwrap_or_else(|| take(&mut i, "--younger-than"))),
                "older-than" => o.older = parse_time(&inline.unwrap_or_else(|| take(&mut i, "--older-than"))),
                "context" | "ns" => {}
                "help" => {
                    help();
                    return;
                }
                "version" => {
                    println!("killall (uutils-extra) {}", VERSION);
                    return;
                }
                _ => {
                    eprintln!("killall: unrecognized option '--{}'", name);
                    process::exit(1);
                }
            }
            continue;
        }
        // -SIGNAL (name or number) takes precedence over a flag cluster
        if parse_signal(&a[1..]).is_some() && !a[1..].chars().all(|c| "eIgilqrvwoyZnuVh".contains(c)) {
            o.signal = parse_signal(&a[1..]).unwrap();
            continue;
        }
        let chars: Vec<char> = a[1..].chars().collect();
        let mut j = 0;
        while j < chars.len() {
            let c = chars[j];
            j += 1;
            match c {
                'e' => o.exact = true,
                'I' => o.icase = true,
                'g' => o.pgroup = true,
                'i' => o.interactive = true,
                'l' => {
                    println!("{}", signals().iter().map(|s| s.0).collect::<Vec<_>>().join(" "));
                    return;
                }
                'q' => o.quiet = true,
                'r' => o.regex = true,
                'v' => o.verbose = true,
                'w' => o.wait = true,
                'Z' | 'n' => {}
                'V' => {
                    println!("killall (uutils-extra) {}", VERSION);
                    return;
                }
                'h' => {
                    help();
                    return;
                }
                's' | 'u' | 'y' | 'o' => {
                    let rest: String = chars[j..].iter().collect();
                    j = chars.len();
                    let v = if rest.is_empty() { take(&mut i, &c.to_string()) } else { rest };
                    match c {
                        's' => {
                            o.signal = parse_signal(&v).unwrap_or_else(|| {
                                eprintln!("killall: Unknown signal {}", v);
                                process::exit(1)
                            })
                        }
                        'u' => {
                            o.user = Some(uid_of(&v).unwrap_or_else(|| {
                                eprintln!("killall: Cannot find user {}", v);
                                process::exit(1)
                            }))
                        }
                        'y' => o.younger = parse_time(&v),
                        _ => o.older = parse_time(&v),
                    }
                }
                _ => {
                    eprintln!("killall: invalid option -- '{}'", c);
                    process::exit(1);
                }
            }
        }
    }
    if names.is_empty() {
        help();
        process::exit(1);
    }
    let me = process::id() as i32;
    let procs = scan();
    let mut status = 0;
    let mut killed: Vec<i32> = Vec::new();
    for name in &names {
        let re = if o.regex {
            match RegexBuilder::new(name).case_insensitive(o.icase).build() {
                Ok(r) => Some(r),
                Err(e) => {
                    eprintln!("killall: Regular expression error: {}", e.to_string().lines().last().unwrap_or(""));
                    process::exit(1);
                }
            }
        } else {
            None
        };
        let mut found = false;
        let mut done_groups: Vec<i32> = Vec::new();
        for p in &procs {
            if p.pid == me || !name_matches(&o, p, name, &re) {
                continue;
            }
            if o.user.map(|u| u != p.uid).unwrap_or(false) {
                continue;
            }
            if o.younger.map(|t| p.age > t).unwrap_or(false) || o.older.map(|t| p.age < t).unwrap_or(false) {
                continue;
            }
            found = true;
            if o.interactive {
                eprint!("Kill {}({}) ? (y/N) ", p.comm, if o.pgroup { p.pgrp } else { p.pid });
                let _ = io::stderr().flush();
                let mut ans = String::new();
                if io::stdin().read_line(&mut ans).is_err() || !ans.trim_start().starts_with(['y', 'Y']) {
                    continue;
                }
            }
            let target = if o.pgroup {
                if done_groups.contains(&p.pgrp) {
                    continue;
                }
                done_groups.push(p.pgrp);
                -p.pgrp
            } else {
                p.pid
            };
            let r = unsafe { libc::kill(target, o.signal) };
            if r == 0 {
                killed.push(p.pid);
                if o.verbose {
                    eprintln!("Killed {}({}) with signal {}", p.comm, p.pid, o.signal);
                }
            } else {
                let e = io::Error::last_os_error();
                if e.raw_os_error() != Some(libc::ESRCH) {
                    if !o.quiet {
                        eprintln!("{}({}): {}", p.comm, p.pid, e.to_string().split(" (os error").next().unwrap_or(""));
                    }
                    status = 1;
                }
            }
        }
        if !found {
            if !o.quiet {
                eprintln!("{}: no process found", name);
            }
            status = 1;
        }
    }
    if o.wait {
        while killed.iter().any(|&p| unsafe { libc::kill(p, 0) } == 0 && fs::read_to_string(format!("/proc/{}/stat", p)).map(|s| !s.contains(") Z")).unwrap_or(false)) {
            thread::sleep(Duration::from_millis(100));
        }
    }
    process::exit(status);
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn times() {
        assert_eq!(parse_time("5m"), Some(300.0));
        assert_eq!(parse_time("1h30m"), Some(5400.0));
        assert_eq!(parse_time("5"), None);
    }

    #[test]
    fn sigs() {
        assert_eq!(parse_signal("kill"), Some(libc::SIGKILL));
        assert_eq!(parse_signal("SIGHUP"), Some(libc::SIGHUP));
        assert_eq!(parse_signal("x"), None);
    }
}
