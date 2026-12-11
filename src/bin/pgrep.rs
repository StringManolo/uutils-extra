// pgrep - look up processes based on name and other attributes (procps-ng compatible subset).
//
// This file is also the engine of `pkill`: pkill.rs includes it and calls `run(true)`.

use regex::{Regex, RegexBuilder};
use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::io::{self, Write};
use std::os::unix::fs::MetadataExt;
use std::path::Path;

const VERSION: &str = env!("CARGO_PKG_VERSION");

// ---- signals (numbers come from libc so they are right on every architecture) -----------

fn signal_table() -> Vec<(&'static str, i32)> {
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
    for (n, v) in signal_table() {
        if n == name {
            return Some(v);
        }
    }
    match name {
        "IOT" => return Some(libc::SIGABRT),
        "CLD" => return Some(libc::SIGCHLD),
        "POLL" => return Some(libc::SIGIO),
        "RTMIN" => return Some(libc::SIGRTMIN()),
        "RTMAX" => return Some(libc::SIGRTMAX()),
        _ => {}
    }
    if let Some(r) = name.strip_prefix("RTMIN+") {
        return r.parse::<i32>().ok().map(|k| libc::SIGRTMIN() + k);
    }
    if let Some(r) = name.strip_prefix("RTMAX-") {
        return r.parse::<i32>().ok().map(|k| libc::SIGRTMAX() - k);
    }
    None
}

fn signal_name(n: i32) -> String {
    for (name, v) in signal_table() {
        if v == n {
            return name.to_string();
        }
    }
    if n == libc::SIGRTMIN() {
        return "RTMIN".into();
    }
    if n == libc::SIGRTMAX() {
        return "RTMAX".into();
    }
    n.to_string()
}

// ---- process table -------------------------------------------------------------------------

#[derive(Clone, Default)]
struct Proc {
    pid: i32, // thread id when -w is used
    tgid: i32,
    comm: String,
    state: char,
    ppid: i32,
    pgrp: i32,
    session: i32,
    tty_nr: u64,
    start: u64, // clock ticks since boot
    ruid: u32,
    euid: u32,
    rgid: u32,
    sig_cgt: u64,
}

fn read_proc(pid: i32, tid: Option<i32>) -> Option<Proc> {
    let base = match tid {
        Some(t) => format!("/proc/{}/task/{}", pid, t),
        None => format!("/proc/{}", pid),
    };
    let stat = fs::read_to_string(format!("{}/stat", base)).ok()?;
    let open = stat.find('(')?;
    let close = stat.rfind(')')?;
    let comm = stat[open + 1..close].to_string();
    let rest: Vec<&str> = stat[close + 1..].split_whitespace().collect();
    // rest[0] = state (field 3)
    let get = |i: usize| rest.get(i).and_then(|v| v.parse::<i64>().ok()).unwrap_or(0);
    let mut p = Proc {
        pid: tid.unwrap_or(pid),
        tgid: pid,
        comm,
        state: rest.first().and_then(|s| s.chars().next()).unwrap_or('?'),
        ppid: get(1) as i32,
        pgrp: get(2) as i32,
        session: get(3) as i32,
        tty_nr: get(4) as u64,
        start: rest.get(19).and_then(|v| v.parse().ok()).unwrap_or(0),
        ..Default::default()
    };
    if let Ok(status) = fs::read_to_string(format!("{}/status", base)) {
        for l in status.lines() {
            if let Some(v) = l.strip_prefix("Uid:") {
                let f: Vec<u32> = v.split_whitespace().filter_map(|x| x.parse().ok()).collect();
                if f.len() >= 2 {
                    p.ruid = f[0];
                    p.euid = f[1];
                }
            } else if let Some(v) = l.strip_prefix("Gid:") {
                p.rgid = v.split_whitespace().next().and_then(|x| x.parse().ok()).unwrap_or(0);
            } else if let Some(v) = l.strip_prefix("SigCgt:") {
                p.sig_cgt = u64::from_str_radix(v.trim(), 16).unwrap_or(0);
            }
        }
    }
    Some(p)
}

fn cmdline(p: &Proc) -> String {
    match fs::read(format!("/proc/{}/cmdline", p.tgid)) {
        Ok(b) if !b.is_empty() => {
            let s: Vec<String> =
                b.split(|&c| c == 0).filter(|x| !x.is_empty()).map(|x| String::from_utf8_lossy(x).into_owned()).collect();
            s.join(" ")
        }
        _ => format!("[{}]", p.comm),
    }
}

fn tty_name(tty_nr: u64) -> Option<String> {
    if tty_nr == 0 {
        return None;
    }
    let major = (tty_nr >> 8) & 0xfff;
    let minor = (tty_nr & 0xff) | ((tty_nr >> 12) & 0xfff00);
    match major {
        136..=143 => Some(format!("pts/{}", minor + (major - 136) * 256)),
        4 if minor < 64 => Some(format!("tty{}", minor)),
        4 => Some(format!("ttyS{}", minor - 64)),
        5 if minor == 0 => Some("tty".into()),
        188 => Some(format!("ttyUSB{}", minor)),
        _ => None,
    }
}

fn uptime_ticks() -> f64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| s.split_whitespace().next().and_then(|v| v.parse::<f64>().ok()))
        .unwrap_or(0.0)
}

fn clk_tck() -> f64 {
    let v = unsafe { libc::sysconf(libc::_SC_CLK_TCK) };
    if v > 0 {
        v as f64
    } else {
        100.0
    }
}

fn parse_ids(path: &str) -> HashMap<String, u32> {
    let mut m = HashMap::new();
    if let Ok(s) = fs::read_to_string(path) {
        for l in s.lines() {
            let f: Vec<&str> = l.split(':').collect();
            if f.len() >= 3 {
                if let Ok(id) = f[2].parse() {
                    m.entry(f[0].to_string()).or_insert(id);
                }
            }
        }
    }
    m
}

fn lookup_ids(list: &str, file: &str, kind: &str) -> Vec<u32> {
    let table = parse_ids(file);
    let mut out = Vec::new();
    for item in list.split(',').filter(|s| !s.is_empty()) {
        match item.parse::<u32>() {
            Ok(n) => out.push(n),
            Err(_) => match table.get(item) {
                Some(n) => out.push(*n),
                None => fatal(2, &format!("invalid {} name: {}", kind, item)),
            },
        }
    }
    out
}

fn tool(pkill: bool) -> &'static str {
    if pkill {
        "pkill"
    } else {
        "pgrep"
    }
}

fn fatal(code: i32, msg: &str) -> ! {
    let t = if env::args().next().map(|a| a.ends_with("pkill")).unwrap_or(false) { "pkill" } else { "pgrep" };
    eprintln!("{}: {}", t, msg);
    if code == 2 {
        eprintln!("Try `{} --help' for more information.", t);
    }
    std::process::exit(code);
}

fn print_help(pkill: bool) {
    if pkill {
        println!("Usage:\n pkill [options] <pattern>\n\nOptions:");
        println!(" -<sig>, --signal <sig>    signal to send (either number or name)");
        println!(" -e, --echo                display what is killed");
    } else {
        println!("Usage:\n pgrep [options] <pattern>\n\nOptions:");
        println!(" -d, --delimiter <string>  specify output delimiter");
        println!(" -l, --list-name           list PID and process name");
        println!(" -a, --list-full           list PID and full command line");
        println!(" -w, --lightweight         list all TID");
    }
    println!(" -c, --count               count of matching processes");
    println!(" -f, --full                use full process name to match");
    println!(" -g, --pgroup <PGID,...>   match listed process group IDs");
    println!(" -G, --group <GID,...>     match real group IDs");
    println!(" -i, --ignore-case         match case insensitively");
    println!(" -n, --newest              select most recently started");
    println!(" -o, --oldest              select least recently started");
    println!(" -O, --older <seconds>     select where older than seconds");
    println!(" -P, --parent <PPID,...>   match only child processes of the given parent");
    println!(" -s, --session <SID,...>   match session IDs");
    println!(" -t, --terminal <tty,...>  match by controlling terminal");
    println!(" -u, --euid <ID,...>       match by effective IDs");
    println!(" -U, --uid <ID,...>        match by real IDs");
    println!(" -v, --inverse             negates the matching");
    println!(" -x, --exact               match exactly with the command name");
    println!(" -F, --pidfile <file>      read PIDs from file");
    println!(" -L, --logpidfile          fail if PID file is not locked");
    println!(" -r, --runstates <state>   match runstates [D,S,Z,...]");
    println!(" -A, --ignore-ancestors    exclude our ancestors from results");
    println!("     --cgroup <grp,...>    match by cgroup v2 names");
    println!("     --ns <PID>            match the processes that belong to the same namespace as <pid>");
    println!("     --nslist <ns,...>     list which namespaces will be considered for the --ns option.");
    println!("                           Available namespaces: ipc, mnt, net, pid, user, uts");
    println!(" -H, --require-handler     match only if signal handler is present");
    println!(" -h, --help                display this help and exit");
    println!(" -V, --version             output version information and exit");
}

struct Cfg {
    pkill: bool,
    signal: i32,
    echo: bool,
    count: bool,
    delimiter: String,
    list_name: bool,
    list_full: bool,
    full: bool,
    icase: bool,
    newest: bool,
    oldest: bool,
    older: Option<u64>,
    inverse: bool,
    exact: bool,
    lightweight: bool,
    ignore_ancestors: bool,
    require_handler: bool,
    pgroup: Option<Vec<i32>>,
    rgroup: Option<Vec<u32>>,
    parent: Option<Vec<i32>>,
    session: Option<Vec<i32>>,
    terminal: Option<Vec<String>>,
    euid: Option<Vec<u32>>,
    ruid: Option<Vec<u32>>,
    pidfile: Option<Vec<i32>>,
    runstates: Option<String>,
    cgroup: Option<Vec<String>>,
    ns_pid: Option<i32>,
    nslist: Vec<String>,
}

fn parse_int_list(s: &str, what: &str) -> Vec<i32> {
    s.split(',')
        .filter(|x| !x.is_empty())
        .map(|x| x.parse::<i32>().unwrap_or_else(|_| fatal(2, &format!("invalid {}: {}", what, x))))
        .collect()
}

fn own_ancestors() -> HashSet<i32> {
    let mut set = HashSet::new();
    let mut pid = unsafe { libc::getppid() };
    while pid > 1 && set.insert(pid) {
        match read_proc(pid, None) {
            Some(p) => pid = p.ppid,
            None => break,
        }
    }
    set
}

pub fn run(pkill: bool) -> ! {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let mut c = Cfg {
        pkill,
        signal: libc::SIGTERM,
        echo: false,
        count: false,
        delimiter: "\n".into(),
        list_name: false,
        list_full: false,
        full: false,
        icase: false,
        newest: false,
        oldest: false,
        older: None,
        inverse: false,
        exact: false,
        lightweight: false,
        ignore_ancestors: false,
        require_handler: false,
        pgroup: None,
        rgroup: None,
        parent: None,
        session: None,
        terminal: None,
        euid: None,
        ruid: None,
        pidfile: None,
        runstates: None,
        cgroup: None,
        ns_pid: None,
        nslist: vec!["ipc", "mnt", "net", "pid", "user", "uts"].into_iter().map(String::from).collect(),
    };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut positional: Vec<String> = Vec::new();
    let mut i = 0;
    let mut only_pos = false;
    let need = |i: &mut usize, name: &str| -> String {
        *i += 1;
        match args.get(*i) {
            Some(v) => v.clone(),
            None => fatal(2, &format!("option requires an argument -- '{}'", name)),
        }
    };
    while i < args.len() {
        let a = args[i].clone();
        if only_pos || !a.starts_with('-') || a == "-" {
            positional.push(a);
            i += 1;
            continue;
        }
        if a == "--" {
            only_pos = true;
            i += 1;
            continue;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (long.to_string(), None),
            };
            let names = [
                "signal", "echo", "count", "delimiter", "list-name", "list-full", "full", "pgroup", "group", "ignore-case",
                "newest", "oldest", "older", "parent", "session", "terminal", "euid", "uid", "inverse", "lightweight",
                "exact", "pidfile", "logpidfile", "runstates", "ignore-ancestors", "cgroup", "ns", "nslist",
                "require-handler", "help", "version", "queue",
            ];
            let cands: Vec<&&str> = if names.contains(&name.as_str()) {
                names.iter().filter(|n| **n == name).collect()
            } else {
                names.iter().filter(|n| n.starts_with(&name)).collect()
            };
            if cands.len() != 1 {
                fatal(2, &format!("unrecognized option '--{}'", name));
            }
            let name = *cands[0];
            let takes = matches!(
                name,
                "signal" | "delimiter" | "pgroup" | "group" | "older" | "parent" | "session" | "terminal" | "euid" | "uid"
                    | "pidfile" | "runstates" | "cgroup" | "ns" | "nslist" | "queue"
            );
            let val = if takes {
                match inline {
                    Some(v) => v,
                    None => need(&mut i, name),
                }
            } else {
                String::new()
            };
            apply(&mut c, name, &val);
            i += 1;
            continue;
        }
        // short cluster; for pkill a leading -SIG / -NUM is the signal
        let body = &a[1..];
        if pkill && i == 0 && parse_signal(body).is_some() {
            match parse_signal(body) {
                Some(s) => c.signal = s,
                None => fatal(2, &format!("Unknown signal name: {}", body)),
            }
            i += 1;
            continue;
        }
        let chars: Vec<char> = body.chars().collect();
        let mut j = 0;
        while j < chars.len() {
            let ch = chars[j];
            j += 1;
            let long = match ch {
                'e' => "echo",
                'c' => "count",
                'd' => "delimiter",
                'l' => "list-name",
                'a' => "list-full",
                'f' => "full",
                'g' => "pgroup",
                'G' => "group",
                'i' => "ignore-case",
                'n' => "newest",
                'o' => "oldest",
                'O' => "older",
                'P' => "parent",
                's' => "session",
                't' => "terminal",
                'u' => "euid",
                'U' => "uid",
                'v' => "inverse",
                'w' => "lightweight",
                'x' => "exact",
                'F' => "pidfile",
                'L' => "logpidfile",
                'r' => "runstates",
                'A' => "ignore-ancestors",
                'H' => "require-handler",
                'h' => "help",
                'V' => "version",
                'q' => "queue",
                _ => fatal(2, &format!("invalid option -- '{}'", ch)),
            };
            if matches!(ch, 'd' | 'g' | 'G' | 'O' | 'P' | 's' | 't' | 'u' | 'U' | 'F' | 'r' | 'q') {
                let rest: String = chars[j..].iter().collect();
                let val = if !rest.is_empty() { rest } else { need(&mut i, &ch.to_string()) };
                apply(&mut c, long, &val);
                break;
            }
            apply(&mut c, long, "");
        }
        i += 1;
    }

    // pattern
    let pattern = positional.first().cloned();
    if positional.len() > 1 {
        fatal(2, "only one pattern can be provided");
    }
    let has_filter = c.pgroup.is_some()
        || c.rgroup.is_some()
        || c.parent.is_some()
        || c.session.is_some()
        || c.terminal.is_some()
        || c.euid.is_some()
        || c.ruid.is_some()
        || c.pidfile.is_some()
        || c.runstates.is_some()
        || c.cgroup.is_some()
        || c.ns_pid.is_some()
        || c.older.is_some()
        || c.ignore_ancestors;
    if pattern.is_none() && !has_filter {
        fatal(2, "no matching criteria specified");
    }
    let re = pattern.as_ref().map(|p| {
        let pat = if c.exact { format!("^(?:{})$", p) } else { p.clone() };
        RegexBuilder::new(&pat)
            .case_insensitive(c.icase)
            .build()
            .unwrap_or_else(|e| fatal(2, &format!("regex error: {}", e.to_string().lines().last().unwrap_or(""))))
    });
    if let (Some(p), false) = (&pattern, c.full) {
        if p.chars().count() > 15 && !c.exact || (c.exact && p.chars().count() > 15) {
            eprintln!(
                "{}: pattern that searches for process name longer than 15 characters will result in zero matches",
                tool(pkill)
            );
            eprintln!("Try `{} -f' option to match against the complete command line.", tool(pkill));
        }
    }

    let matched = select(&c, re.as_ref());
    finish(&c, matched)
}

fn apply(c: &mut Cfg, name: &str, val: &str) {
    match name {
        "signal" => match parse_signal(val) {
            Some(s) => c.signal = s,
            None => fatal(2, &format!("Unknown signal name: {}", val)),
        },
        "echo" => c.echo = true,
        "count" => c.count = true,
        "delimiter" => c.delimiter = val.to_string(),
        "list-name" => c.list_name = true,
        "list-full" => c.list_full = true,
        "full" => c.full = true,
        "pgroup" => {
            let mut v = parse_int_list(val, "process group");
            for x in v.iter_mut() {
                if *x == 0 {
                    *x = unsafe { libc::getpgrp() };
                }
            }
            c.pgroup = Some(v)
        }
        "group" => c.rgroup = Some(lookup_ids(val, "/etc/group", "group")),
        "ignore-case" => c.icase = true,
        "newest" => c.newest = true,
        "oldest" => c.oldest = true,
        "older" => c.older = Some(val.parse().unwrap_or_else(|_| fatal(2, "invalid age"))),
        "parent" => c.parent = Some(parse_int_list(val, "parent")),
        "session" => {
            let mut v = parse_int_list(val, "session id");
            for x in v.iter_mut() {
                if *x == 0 {
                    *x = unsafe { libc::getsid(0) };
                }
            }
            c.session = Some(v)
        }
        "terminal" => {
            c.terminal = Some(val.split(',').map(|t| t.trim_start_matches("/dev/").to_string()).collect())
        }
        "euid" => c.euid = Some(lookup_ids(val, "/etc/passwd", "user")),
        "uid" => c.ruid = Some(lookup_ids(val, "/etc/passwd", "user")),
        "inverse" => c.inverse = true,
        "lightweight" => c.lightweight = true,
        "exact" => c.exact = true,
        "pidfile" => match fs::read_to_string(val) {
            Ok(s) => match s.trim().parse::<i32>() {
                Ok(p) => c.pidfile = Some(vec![p]),
                Err(_) => fatal(3, &format!("pidfile not valid")),
            },
            Err(e) => fatal(3, &format!("cannot open pidfile: {}", e)),
        },
        "logpidfile" => {}
        "runstates" => c.runstates = Some(val.to_string()),
        "ignore-ancestors" => c.ignore_ancestors = true,
        "cgroup" => c.cgroup = Some(val.split(',').map(String::from).collect()),
        "ns" => c.ns_pid = Some(val.parse().unwrap_or_else(|_| fatal(2, "invalid pid for --ns"))),
        "nslist" => c.nslist = val.split(',').map(String::from).collect(),
        "require-handler" => c.require_handler = true,
        "queue" => {}
        "help" => {
            print_help(c.pkill);
            std::process::exit(0);
        }
        "version" => {
            println!("{} (uutils-extra) {}", tool(c.pkill), VERSION);
            std::process::exit(0);
        }
        _ => {}
    }
}

fn ns_id(pid: i32, ns: &str) -> Option<String> {
    fs::read_link(format!("/proc/{}/ns/{}", pid, ns)).ok().map(|p| p.to_string_lossy().into_owned())
}

fn select(c: &Cfg, re: Option<&Regex>) -> Vec<Proc> {
    let me = std::process::id() as i32;
    let ancestors = if c.ignore_ancestors { own_ancestors() } else { HashSet::new() };
    let tck = clk_tck();
    let up = uptime_ticks();
    let ns_ref: Vec<(String, Option<String>)> = match c.ns_pid {
        Some(p) => c.nslist.iter().map(|n| (n.clone(), ns_id(p, n))).collect(),
        None => vec![],
    };
    let mut result = Vec::new();
    let Ok(dir) = fs::read_dir("/proc") else { fatal(3, "cannot open /proc") };
    for ent in dir.flatten() {
        let Some(pid) = ent.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
        let mut procs = Vec::new();
        if c.lightweight {
            if let Ok(tasks) = fs::read_dir(format!("/proc/{}/task", pid)) {
                for t in tasks.flatten() {
                    if let Some(tid) = t.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) {
                        if let Some(p) = read_proc(pid, Some(tid)) {
                            procs.push(p);
                        }
                    }
                }
            }
        } else if let Some(p) = read_proc(pid, None) {
            procs.push(p);
        }
        for p in procs {
            if p.tgid == me {
                continue;
            }
            let mut ok = true;
            if let Some(re) = re {
                let hay = if c.full { cmdline_for_match(&p) } else { p.comm.clone() };
                ok = if c.full && c.exact { re.is_match(&hay) } else { re.is_match(&hay) };
            }
            if ok {
                if let Some(v) = &c.pgroup {
                    ok = v.contains(&p.pgrp);
                }
            }
            if ok {
                if let Some(v) = &c.rgroup {
                    ok = v.contains(&p.rgid);
                }
            }
            if ok {
                if let Some(v) = &c.parent {
                    ok = v.contains(&p.ppid);
                }
            }
            if ok {
                if let Some(v) = &c.session {
                    ok = v.contains(&p.session);
                }
            }
            if ok {
                if let Some(v) = &c.terminal {
                    ok = tty_name(p.tty_nr).map(|t| v.contains(&t)).unwrap_or(false);
                }
            }
            if ok {
                if let Some(v) = &c.euid {
                    ok = v.contains(&p.euid);
                }
            }
            if ok {
                if let Some(v) = &c.ruid {
                    ok = v.contains(&p.ruid);
                }
            }
            if ok {
                if let Some(v) = &c.pidfile {
                    ok = v.contains(&p.tgid);
                }
            }
            if ok {
                if let Some(s) = &c.runstates {
                    ok = s.contains(p.state);
                }
            }
            if ok {
                if let Some(secs) = c.older {
                    let age = up - p.start as f64 / tck;
                    ok = age >= secs as f64;
                }
            }
            if ok && c.ignore_ancestors {
                ok = !ancestors.contains(&p.tgid);
            }
            if ok {
                if let Some(groups) = &c.cgroup {
                    let cg = fs::read_to_string(format!("/proc/{}/cgroup", p.tgid)).unwrap_or_default();
                    ok = cg.lines().any(|l| {
                        let path = l.splitn(3, ':').nth(2).unwrap_or("");
                        groups.iter().any(|g| g == path)
                    });
                }
            }
            if ok && c.ns_pid.is_some() {
                ok = ns_ref.iter().all(|(n, id)| id.is_some() && ns_id(p.tgid, n) == *id);
            }
            if ok && c.require_handler && c.pkill {
                let bit = 1u64 << (c.signal as u32 - 1).min(63);
                ok = p.sig_cgt & bit != 0;
            }
            if ok != c.inverse {
                result.push(p);
            }
        }
    }
    // newest / oldest
    if c.newest || c.oldest {
        if result.is_empty() {
            return result;
        }
        let pick = if c.newest {
            result.iter().max_by_key(|p| (p.start, p.pid)).cloned()
        } else {
            result.iter().min_by_key(|p| (p.start, p.pid)).cloned()
        };
        result = pick.into_iter().collect();
    } else {
        result.sort_by_key(|p| (p.tgid, p.pid));
    }
    result
}

fn cmdline_for_match(p: &Proc) -> String {
    match fs::read(format!("/proc/{}/cmdline", p.tgid)) {
        Ok(b) if !b.is_empty() => {
            let parts: Vec<String> =
                b.split(|&c| c == 0).filter(|x| !x.is_empty()).map(|x| String::from_utf8_lossy(x).into_owned()).collect();
            parts.join(" ")
        }
        _ => p.comm.clone(),
    }
}

fn finish(c: &Cfg, matched: Vec<Proc>) -> ! {
    let mut out = io::BufWriter::new(io::stdout());
    let mut status = if matched.is_empty() { 1 } else { 0 };
    if c.pkill {
        let mut killed = 0;
        let mut failed = false;
        for p in &matched {
            let pid = p.pid;
            let r = unsafe { libc::kill(pid, c.signal) };
            if r == 0 {
                killed += 1;
                if c.echo {
                    let _ = writeln!(out, "{} killed (pid {})", p.comm, pid);
                }
            } else {
                let e = io::Error::last_os_error();
                if e.raw_os_error() != Some(libc::ESRCH) {
                    let _ = out.flush();
                    let msg = e.to_string();
                    let msg = msg.split(" (os error").next().unwrap_or("").to_string();
                    eprintln!("pkill: killing pid {} failed: {}", pid, msg);
                    failed = true;
                }
            }
        }
        if c.count {
            let _ = writeln!(out, "{}", matched.len());
        }
        if matched.is_empty() {
            status = 1;
        } else if killed == 0 && failed {
            status = 1;
        } else {
            status = 0;
        }
    } else if c.count {
        let _ = writeln!(out, "{}", matched.len());
    } else {
        let mut first = true;
        for p in &matched {
            if !first {
                let _ = out.write_all(c.delimiter.as_bytes());
            }
            first = false;
            if c.list_full {
                let _ = write!(out, "{} {}", p.pid, cmdline(p));
            } else if c.list_name {
                let _ = write!(out, "{} {}", p.pid, p.comm);
            } else {
                let _ = write!(out, "{}", p.pid);
            }
        }
        if !matched.is_empty() {
            let _ = out.write_all(if c.delimiter == "\n" { b"\n" } else { b"\n" });
        }
    }
    let _ = out.flush();
    std::process::exit(status);
}

#[allow(dead_code)]
fn unused(_: &Path) -> u64 {
    fs::metadata("/").map(|m| m.ino()).unwrap_or(0)
}

#[allow(dead_code)]
fn show_signal_list() {
    for (n, v) in signal_table() {
        println!("{:>2}) SIG{}", v, n);
    }
    let _ = signal_name(1);
}

pub fn main() {
    run(false)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn signals() {
        assert_eq!(parse_signal("HUP"), Some(libc::SIGHUP));
        assert_eq!(parse_signal("sigkill"), Some(libc::SIGKILL));
        assert_eq!(parse_signal("9"), Some(9));
        assert_eq!(parse_signal("nope"), None);
        assert_eq!(signal_name(libc::SIGTERM), "TERM");
    }

    #[test]
    fn ttys() {
        assert_eq!(tty_name(34817), Some("pts/1".into()));
        assert_eq!(tty_name(0), None);
    }
}
