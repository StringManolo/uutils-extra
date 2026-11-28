use std::collections::{HashMap, HashSet};
use std::env;
use std::fs;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Debug)]
struct Proc {
    pid: i32,
    tgid: i32,
    comm: String,
    state: char,
    ppid: i32,
    pgrp: i32,
    session: i32,
    tty_nr: i64,
    tpgid: i32,
    utime: u64,
    stime: u64,
    cutime: i64,
    cstime: i64,
    starttime: u64,
    vsize: u64,
    rss: u64,
    minflt: u64,
    majflt: u64,
    flags: u64,
    priority: i64,
    nice: i64,
    num_threads: u64,
    processor: i64,
    rt_priority: u64,
    policy: u64,
    wchan: u64,
    uid: u32,
    euid: u32,
    suid: u32,
    fsuid: u32,
    gid: u32,
    egid: u32,
    sgid: u32,
    fsgid: u32,
    path: String,
}

#[derive(Default)]
struct Options {
    all: bool,
    all_ttys: bool,
    no_tty: bool,
    bsd: bool,
    full: bool,
    extra_full: bool,
    long_fmt: bool,
    unix_fmt: bool,
    format_headers: HashMap<String, String>,
    forest: bool,
    threads: bool,
    no_headers: bool,
    pid: Option<Vec<i32>>,
    ppid: Option<Vec<i32>>,
    pgrp: Option<Vec<i32>>,
    sid: Option<Vec<i32>>,
    uid: Option<Vec<u32>>,
    euid: Option<Vec<u32>>,
    gid: Option<Vec<u32>>,
    tty: Option<Vec<String>>,
    comm: Option<Vec<String>>,
    format: Option<Vec<String>>,
    sort: Vec<(String, bool)>,
}

pub fn main() -> ExitCode {
    run()
}

fn run() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut opt = Options::default();

    if let Err(e) = parse_args(&args, &mut opt) {
        eprintln!("ps: {e}");
        return ExitCode::from(1);
    }

    let procs = match collect_procs(opt.threads) {
        Ok(p) => p,
        Err(e) => {
            eprintln!("ps: {e}");
            return ExitCode::from(1);
        }
    };

    let page_size = unsafe {
        libc::sysconf(libc::_SC_PAGESIZE)
    }.max(1) as u64;

    let hz = unsafe {
        libc::sysconf(libc::_SC_CLK_TCK)
    }.max(1) as u64;

    let uptime = uptime_secs();
    let mem_total = mem_total_kb().saturating_mul(1024);
    let boot = boot_time_secs();
    let my_pid = std::process::id() as i32;
    let my_tty = current_tty_nr();

    let mut selected: Vec<&Proc> = procs.iter().filter(|p| {
        if let Some(ref v) = opt.pid {
            if !v.contains(&p.pid) {
                return false;
            }
        }

        if let Some(ref v) = opt.ppid {
            if !v.contains(&p.ppid) {
                return false;
            }
        }

        if let Some(ref v) = opt.pgrp {
            if !v.contains(&p.pgrp) {
                return false;
            }
        }

        if let Some(ref v) = opt.sid {
            if !v.contains(&p.session) {
                return false;
            }
        }

        if let Some(ref v) = opt.uid {
            if !v.contains(&p.uid) {
                return false;
            }
        }

        if let Some(ref v) = opt.euid {
            if !v.contains(&p.euid) {
                return false;
            }
        }

        if let Some(ref v) = opt.gid {
            if !v.contains(&p.gid) {
                return false;
            }
        }

        if let Some(ref v) = opt.comm {
            if !v.iter().any(|s| s == &p.comm) {
                return false;
            }
        }

        if let Some(ref v) = opt.tty {
            let tty = format_tty(p.tty_nr);
            if !v.iter().any(|s| {
                s == &tty || s == tty.trim_start_matches("/dev/")
            }) {
                return false;
            }
        }

        let has_explicit_selector = opt.pid.is_some()
            || opt.ppid.is_some() || opt.pgrp.is_some() || opt.sid.is_some()
            || opt.uid.is_some() || opt.euid.is_some() || opt.gid.is_some()
            || opt.tty.is_some() || opt.comm.is_some();

        if !opt.all && !has_explicit_selector {
            if opt.all_ttys && opt.no_tty {
                // `ax`: all processes.
            } else if opt.all_ttys {
                if p.tty_nr == 0 || p.session == p.pid {
                    return false;
                }
            } else if opt.no_tty {
                if p.tty_nr != 0 && p.tty_nr != my_tty && p.pid != my_pid {
                    return false;
                }
            } else if p.tty_nr != my_tty && p.pid != my_pid {
                return false;
            }
        }

        true
    }).collect();

    sort_procs(&mut selected, &opt.sort, hz, uptime, page_size, mem_total);

    let fmt = opt.format.clone().unwrap_or_else(|| {
        if opt.bsd {
            vec![
                "user".into(), "pid".into(), "%cpu".into(),
                "%mem".into(), "vsz".into(), "rss".into(),
                "tty".into(), "stat".into(), "start".into(),
                "time".into(), "args".into(),
            ]
        } else if opt.long_fmt {
            vec!["flags".into(), "state".into(), "uid".into(), "pid".into(),
                "ppid".into(), "c".into(), "pri".into(), "ni".into(),
                "addr".into(), "sz".into(), "wchan".into(), "tty".into(), "time".into(),
                "args".into()]
        } else if opt.extra_full {
            vec!["uid".into(), "pid".into(), "ppid".into(), "c".into(),
                "sz".into(), "rss".into(), "psr".into(), "stime".into(),
                "tty".into(), "time".into(), "args".into()]
        } else if opt.unix_fmt || opt.full {
            vec![
                "uid".into(), "pid".into(), "ppid".into(),
                "c".into(), "stime".into(), "tty".into(),
                "time".into(), "args".into(),
            ]
        } else {
            vec![
                "pid".into(), "tty".into(), "time".into(),
                "comm".into(),
            ]
        }
    });

    if opt.forest {
        print_forest(
            &selected, &fmt, &opt, page_size, hz,
            uptime, mem_total, boot
        );
    } else {
        print_table(
            &selected, &fmt, &opt, page_size, hz,
            uptime, mem_total, boot
        );
    }

    ExitCode::SUCCESS
}

// -----------------------------------------------------------------------------
// ARGUMENT PARSING
// -----------------------------------------------------------------------------

fn parse_args(args: &[String], opt: &mut Options) -> Result<(), String> {
    let mut i = 0;

    while i < args.len() {
        let a = args[i].as_str();

        match a {
            "--help" | "-h" => {
                print_help();
                std::process::exit(0);
            }

            "--version" => {
                println!("ps (uutils-extra) {VERSION}");
                std::process::exit(0);
            }

            "-e" | "-A" | "--all" => opt.all = true,

            "-eo" => {
                opt.all = true;
                opt.format = Some(parse_format(next_arg(args, &mut i, a)?, &mut opt.format_headers));
            }

            "-a" => opt.all_ttys = true,

            "-x" => opt.no_tty = true,

            "-ax" | "ax" => {
                opt.all_ttys = true;
                opt.no_tty = true;
            }

            "-f" => opt.full = true,

            "-F" => opt.extra_full = true,

            "-l" => opt.long_fmt = true,

            "-ef" => {
                opt.all = true;
                opt.full = true;
                opt.unix_fmt = true;
            }

            "-eF" => {
                opt.all = true;
                opt.extra_full = true;
            }

            "aux" | "-aux" => {
                opt.bsd = true;
                opt.all = true;
            }

            "--forest" | "forest" => opt.forest = true,

            "-H" => opt.forest = true,

            "-T" | "-L" => opt.threads = true,

            "--no-headers" => opt.no_headers = true,

            "-p" | "--pid" => {
                opt.pid = Some(parse_int_list(next_arg(args, &mut i, a)?)?);
            }

            "--ppid" => {
                opt.ppid = Some(parse_int_list(next_arg(args, &mut i, a)?)?);
            }

            "-P" => {
                opt.ppid = Some(parse_int_list(next_arg(args, &mut i, a)?)?);
            }

            "--pgrp" | "-g" => {
                opt.pgrp = Some(parse_int_list(next_arg(args, &mut i, a)?)?);
            }

            "--sid" | "-s" => {
                opt.sid = Some(parse_int_list(next_arg(args, &mut i, a)?)?);
            }

            "-u" | "--user" => {
                opt.euid = Some(parse_user_list(next_arg(args, &mut i, a)?)?);
            }

            "-U" | "--User" => {
                opt.uid = Some(parse_user_list(next_arg(args, &mut i, a)?)?);
            }

            "-G" | "--Group" => {
                opt.gid = Some(parse_group_list(next_arg(args, &mut i, a)?)?);
            }

            "-t" | "--tty" => {
                opt.tty = Some(parse_string_list(next_arg(args, &mut i, a)?));
            }

            "-C" | "--command" => {
                opt.comm = Some(parse_string_list(next_arg(args, &mut i, a)?));
            }

            "-o" | "--format" => {
                opt.format = Some(parse_format(next_arg(args, &mut i, a)?, &mut opt.format_headers));
            }

            "-O" => {
                let mut fields = vec!["pid".to_string()];
                fields.extend(parse_format(next_arg(args, &mut i, a)?, &mut opt.format_headers));
                opt.format = Some(fields);
            }

            "--sort" => {
                opt.sort = parse_sort(next_arg(args, &mut i, a)?)?;
            }

            s if s.starts_with("--sort=") => {
                opt.sort = parse_sort(&s[7..])?;
            }

            s if s.starts_with("-p") && s.len() > 2 => {
                opt.pid = Some(parse_int_list(&s[2..])?);
            }

            s if s.starts_with("-u") && s.len() > 2 => {
                opt.euid = Some(parse_user_list(&s[2..])?);
            }

            s if s.starts_with("-eo") && s.len() > 3 => {
                opt.all = true;
                opt.format = Some(parse_format(&s[3..], &mut opt.format_headers));
            }

            s if s.starts_with("-o") && s.len() > 2 => {
                opt.format = Some(parse_format(&s[2..], &mut opt.format_headers));
            }

            s if s.starts_with('-') => {
                return Err(format!("unrecognized option '{s}'"));
            }

            _ => {}
        }

        i += 1;
    }

    Ok(())
}

fn next_arg<'a>(
    args: &'a [String],
    i: &mut usize,
    option: &str,
) -> Result<&'a str, String> {
    *i += 1;

    args.get(*i)
        .map(|s| s.as_str())
        .ok_or_else(|| format!("option '{option}' requires an argument"))
}

fn parse_int_list(s: &str) -> Result<Vec<i32>, String> {
    s.split(',')
        .map(|x| {
            x.parse::<i32>()
                .map_err(|_| format!("invalid numeric value '{x}'"))
        })
        .collect()
}

fn parse_string_list(s: &str) -> Vec<String> {
    s.split(',')
        .map(|x| x.to_string())
        .collect()
}

fn parse_format(s: &str, headers: &mut HashMap<String, String>) -> Vec<String> {
    s.split(',')
        .filter_map(|part| {
            let part = part.trim();
            if part.is_empty() { return None; }
            let (name, label) = match part.split_once('=') {
                Some((name, label)) => (name.trim(), Some(label.trim())),
                None => (part, None),
            };
            let key = name.to_lowercase();
            if let Some(label) = label {
                headers.insert(key.clone(), label.to_string());
            }
            Some(key)
        })
        .collect()
}

fn parse_sort(s: &str) -> Result<Vec<(String, bool)>, String> {
    let mut result = Vec::new();

    for field in s.split(',') {
        let field = field.trim();

        if field.is_empty() {
            continue;
        }

        let (descending, name) = if let Some(v) = field.strip_prefix('-') {
            (true, v)
        } else {
            (false, field.strip_prefix('+').unwrap_or(field))
        };

        let name = name.to_lowercase();

        if !is_known_field(&name) {
            return Err(format!("unknown sort key '{name}'"));
        }

        result.push((name, descending));
    }

    Ok(result)
}

fn parse_user_list(s: &str) -> Result<Vec<u32>, String> {
    s.split(',')
        .map(|name| resolve_uid(name))
        .collect()
}

fn parse_group_list(s: &str) -> Result<Vec<u32>, String> {
    s.split(',')
        .map(|name| resolve_gid(name))
        .collect()
}

fn resolve_uid(name: &str) -> Result<u32, String> {
    if let Ok(uid) = name.parse::<u32>() {
        return Ok(uid);
    }

    if let Ok(data) = fs::read_to_string("/etc/passwd") {
        for line in data.lines() {
            let f: Vec<&str> = line.split(':').collect();

            if f.len() >= 3 && f[0] == name {
                if let Ok(uid) = f[2].parse() {
                    return Ok(uid);
                }
            }
        }
    }

    Err(format!("unknown user '{name}'"))
}

fn resolve_gid(name: &str) -> Result<u32, String> {
    if let Ok(gid) = name.parse::<u32>() {
        return Ok(gid);
    }

    if let Ok(data) = fs::read_to_string("/etc/group") {
        for line in data.lines() {
            let f: Vec<&str> = line.split(':').collect();

            if f.len() >= 3 && f[0] == name {
                if let Ok(gid) = f[2].parse() {
                    return Ok(gid);
                }
            }
        }
    }

    Err(format!("unknown group '{name}'"))
}

// -----------------------------------------------------------------------------
// /PROC READING
// -----------------------------------------------------------------------------

fn collect_procs(threads: bool) -> std::io::Result<Vec<Proc>> {
    let mut out = Vec::new();

    for entry in fs::read_dir("/proc")? {
        let entry = match entry {
            Ok(v) => v,
            Err(_) => continue,
        };

        let name = entry.file_name();
        let name = name.to_string_lossy();

        let tgid = match name.parse::<i32>() {
            Ok(v) => v,
            Err(_) => continue,
        };

        if threads {
            let task_path = format!("/proc/{tgid}/task");

            let tasks = match fs::read_dir(&task_path) {
                Ok(v) => v,
                Err(_) => continue,
            };

            for task in tasks {
                let task = match task {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                let tid = match task.file_name().to_string_lossy().parse::<i32>() {
                    Ok(v) => v,
                    Err(_) => continue,
                };

                let path = format!("{task_path}/{tid}/stat");

                if let Ok(stat) = fs::read_to_string(&path) {
                    if let Some(mut p) = parse_stat(&stat) {
                        p.tgid = tgid;
                        p.path = format!("/proc/{tgid}");
                        p.uid = uid_of(tgid, 0);
                        p.euid = uid_of(tgid, 1);
                        p.suid = uid_of(tgid, 2);
                        p.fsuid = uid_of(tgid, 3);
                        p.gid = gid_of(tgid, 0);
                        p.egid = gid_of(tgid, 1);
                        p.sgid = gid_of(tgid, 2);
                        p.fsgid = gid_of(tgid, 3);
                        out.push(p);
                    }
                }
            }
        } else {
            if let Ok(p) = read_proc(tgid) {
                out.push(p);
            }
        }
    }

    Ok(out)
}

fn read_proc(pid: i32) -> std::io::Result<Proc> {
    let path = format!("/proc/{pid}/stat");
    let stat = fs::read_to_string(&path)?;

    let mut p = parse_stat(&stat)
        .ok_or_else(|| {
            std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                "invalid process stat"
            )
        })?;

    p.tgid = pid;
    p.path = format!("/proc/{pid}");

    p.uid = uid_of(pid, 0);
    p.euid = uid_of(pid, 1);
    p.suid = uid_of(pid, 2);
    p.fsuid = uid_of(pid, 3);

    p.gid = gid_of(pid, 0);
    p.egid = gid_of(pid, 1);
    p.sgid = gid_of(pid, 2);
    p.fsgid = gid_of(pid, 3);

    Ok(p)
}

fn parse_stat(s: &str) -> Option<Proc> {
    let open = s.find('(')?;
    let close = s.rfind(')')?;

    let pid: i32 = s[..open].trim().parse().ok()?;
    let comm = s[open + 1..close].to_string();

    let rest = s.get(close + 2..)?;
    let f: Vec<&str> = rest.split_whitespace().collect();

    if f.len() < 22 {
        return None;
    }

    Some(Proc {
        pid,
        tgid: pid,
        comm,
        state: f[0].chars().next()?,
        ppid: f[1].parse().ok()?,
        pgrp: f[2].parse().ok()?,
        session: f[3].parse().ok()?,
        tty_nr: f[4].parse().ok()?,
        tpgid: f[5].parse().ok()?,
        minflt: f[7].parse().ok()?,
        majflt: f[9].parse().ok()?,
        flags: f[6].parse().unwrap_or(0),
        utime: f[11].parse().ok()?,
        stime: f[12].parse().ok()?,
        cutime: f[13].parse().ok()?,
        cstime: f[14].parse().ok()?,
        priority: f[15].parse().ok()?,
        nice: f[16].parse().ok()?,
        num_threads: f[17].parse().ok()?,
        starttime: f[19].parse().ok()?,
        vsize: f[20].parse().ok()?,
        rss: f[21].parse().ok()?,
        processor: f.get(36).and_then(|v| v.parse().ok()).unwrap_or(-1),
        rt_priority: f.get(37).and_then(|v| v.parse().ok()).unwrap_or(0),
        policy: f.get(38).and_then(|v| v.parse().ok()).unwrap_or(0),
        wchan: f.get(32).and_then(|v| v.parse().ok()).unwrap_or(0),
        uid: 0,
        euid: 0,
        suid: 0,
        fsuid: 0,
        gid: 0,
        egid: 0,
        sgid: 0,
        fsgid: 0,
        path: String::new(),
    })
}

fn uid_of(pid: i32, index: usize) -> u32 {
    read_status_id(pid, "Uid:", index)
}

fn gid_of(pid: i32, index: usize) -> u32 {
    read_status_id(pid, "Gid:", index)
}

fn read_status_id(pid: i32, key: &str, index: usize) -> u32 {
    let path = format!("/proc/{pid}/status");

    fs::read_to_string(path)
        .ok()
        .and_then(|data| {
            data.lines()
                .find(|line| line.starts_with(key))
                .and_then(|line| line.split_whitespace().nth(index + 1))
                .and_then(|value| value.parse().ok())
        })
        .unwrap_or(u32::MAX)
}

// -----------------------------------------------------------------------------
// COMMAND LINE AND USER/GROUP NAMES
// -----------------------------------------------------------------------------

fn cmdline(pid: i32) -> Option<String> {
    let data = fs::read(format!("/proc/{pid}/cmdline")).ok()?;

    if data.is_empty() {
        return None;
    }

    let mut result = String::from_utf8_lossy(&data)
        .replace('\0', " ");

    result = result.trim().to_string();

    if result.is_empty() {
        None
    } else {
        Some(result)
    }
}

fn process_cmd(p: &Proc) -> String {
    cmdline(p.tgid)
        .unwrap_or_else(|| format!("[{}]", p.comm))
}

fn uid_name(uid: u32) -> String {
    if uid == u32::MAX {
        return "?".into();
    }

    if let Ok(data) = fs::read_to_string("/etc/passwd") {
        for line in data.lines() {
            let f: Vec<&str> = line.split(':').collect();

            if f.len() >= 3 && f[2].parse::<u32>().ok() == Some(uid) {
                return f[0].to_string();
            }
        }
    }

    uid.to_string()
}

fn gid_name(gid: u32) -> String {
    if gid == u32::MAX {
        return "?".into();
    }

    if let Ok(data) = fs::read_to_string("/etc/group") {
        for line in data.lines() {
            let f: Vec<&str> = line.split(':').collect();

            if f.len() >= 3 && f[2].parse::<u32>().ok() == Some(gid) {
                return f[0].to_string();
            }
        }
    }

    gid.to_string()
}

// -----------------------------------------------------------------------------
fn read_wchan(p: &Proc) -> Option<String> {
    let path = format!("{}/task/{}/wchan", p.path, p.pid);
    let value = fs::read_to_string(path).ok()?;
    let value = value.trim();
    if value.is_empty() || value == "0" || value == "0x0" { None }
    else { Some(value.to_string()) }
}

// SYSTEM INFORMATION
// -----------------------------------------------------------------------------

fn uptime_secs() -> u64 {
    fs::read_to_string("/proc/uptime")
        .ok()
        .and_then(|s| {
            s.split_whitespace()
                .next()?
                .parse::<f64>()
                .ok()
                .map(|v| v.max(0.0) as u64)
        })
        .unwrap_or(0)
}

fn mem_total_kb() -> u64 {
    fs::read_to_string("/proc/meminfo")
        .ok()
        .and_then(|s| {
            s.lines()
                .find(|l| l.starts_with("MemTotal:"))
                .and_then(|l| l.split_whitespace().nth(1))
                .and_then(|v| v.parse().ok())
        })
        .unwrap_or(0)
}

fn boot_time_secs() -> i64 {
    let now = unsafe {
        libc::time(std::ptr::null_mut())
    } as i64;

    now - uptime_secs() as i64
}

fn current_tty_nr() -> i64 {
    fs::read_to_string("/proc/self/stat")
        .ok()
        .and_then(|s| parse_stat(&s))
        .map(|p| p.tty_nr)
        .unwrap_or(0)
}

// -----------------------------------------------------------------------------
// FORMATTING
// -----------------------------------------------------------------------------

fn format_tty(tty_nr: i64) -> String {
    if tty_nr == 0 {
        return "?".into();
    }

    let dev = tty_nr as u32;

    let major = (dev >> 8) & 0xfff;
    let minor = (dev & 0xff) | ((dev >> 12) & 0xfff00);

    if (136..=143).contains(&major) {
        format!("pts/{}", (major - 136) * 256 + minor)
    } else if major == 4 {
        format!("tty{}", minor)
    } else if major == 5 {
        "tty".into()
    } else {
        format!("{}:{}", major, minor)
    }
}

fn format_time(ticks: u64, hz: u64) -> String {
    let total = ticks / hz.max(1);

    let ss = total % 60;
    let mm = (total / 60) % 60;
    let hh = (total / 3600) % 24;
    let dd = total / 86400;

    if dd > 0 {
        format!("{}-{:02}:{:02}:{:02}", dd, hh, mm, ss)
    } else if hh > 0 {
        format!("{:02}:{:02}:{:02}", hh, mm, ss)
    } else {
        format!("{:02}:{:02}", mm, ss)
    }
}

fn format_start(starttime: u64, hz: u64, boot: i64) -> String {
    let secs = boot + (starttime / hz.max(1)) as i64;

    let mut t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe {
        std::mem::zeroed()
    };

    unsafe {
        libc::localtime_r(&mut t, &mut tm);
    }

    let now = unsafe {
        libc::time(std::ptr::null_mut())
    };

    let mut now_t = now;
    let mut now_tm: libc::tm = unsafe {
        std::mem::zeroed()
    };

    unsafe {
        libc::localtime_r(&mut now_t, &mut now_tm);
    }

    if tm.tm_year == now_tm.tm_year
        && tm.tm_yday == now_tm.tm_yday
    {
        format!("{:02}:{:02}", tm.tm_hour, tm.tm_min)
    } else if tm.tm_year == now_tm.tm_year {
        let months = [
            "Jan", "Feb", "Mar", "Apr", "May", "Jun",
            "Jul", "Aug", "Sep", "Oct", "Nov", "Dec"
        ];

        let month = tm.tm_mon.clamp(0, 11) as usize;

        format!("{}{:02}", months[month], tm.tm_mday)
    } else {
        format!("{:04}", tm.tm_year + 1900)
    }
}

fn elapsed_secs(p: &Proc, uptime: u64, hz: u64) -> u64 {
    uptime.saturating_sub(p.starttime / hz.max(1))
}

fn cpu_percent(p: &Proc, uptime: u64, hz: u64) -> f64 {
    let elapsed = elapsed_secs(p, uptime, hz);

    if elapsed == 0 {
        return 0.0;
    }

    (p.utime.saturating_add(p.stime) as f64)
        / (hz.max(1) as f64 * elapsed as f64)
        * 100.0
}

fn memory_percent(p: &Proc, page_size: u64, mem_total: u64) -> f64 {
    if mem_total == 0 {
        return 0.0;
    }

    (p.rss.saturating_mul(page_size) as f64)
        / mem_total as f64
        * 100.0
}

fn proc_stat(p: &Proc) -> String {
    let mut result = String::new();

    result.push(p.state);

    if p.nice < 0 {
        result.push('<');
    } else if p.nice > 0 {
        result.push('N');
    }

    if p.num_threads > 1 {
        result.push('l');
    }

    if p.session == p.pid {
        result.push('s');
    }

    if p.tpgid == p.pgrp && p.tty_nr != 0 {
        result.push('+');
    }

    result
}

// -----------------------------------------------------------------------------
// FIELD NAMES
// -----------------------------------------------------------------------------

fn is_known_field(f: &str) -> bool {
    matches!(
        f,
        "pid" | "ppid" | "tgid" | "comm" | "cmd" | "args"
        | "user" | "uid" | "euser" | "euid" | "suid"
        | "fuid" | "group" | "gid" | "egroup" | "egid"
        | "sgid" | "fgid" | "tty" | "tt" | "stat"
        | "state" | "time" | "cputime" | "etime"
        | "etimes" | "start" | "stime" | "start_time"
        | "%cpu" | "pcpu" | "%mem" | "pmem"
        | "vsz" | "vsize" | "sz" | "addr" | "rss" | "rsz"
        | "min_flt" | "maj_flt" | "minflt" | "majflt"
        | "pri" | "priority" | "ni" | "nice"
        | "nlwp" | "threads" | "psr" | "processor"
        | "rtprio" | "policy" | "wchan"
        | "pgrp" | "pgid" | "sid" | "session"
        | "c" | "flags"
    )
}

fn field_header(f: &str) -> String {
    match f {
        "pid" => "PID",
        "ppid" => "PPID",
        "tgid" => "TGID",
        "comm" => "COMMAND",
        "cmd" | "args" => "COMMAND",
        "user" | "uid" => "USER",
        "euser" | "euid" => "EUSER",
        "suid" => "SUID",
        "fuid" => "FSUID",
        "group" | "gid" => "GROUP",
        "egroup" | "egid" => "EGROUP",
        "sgid" => "SGID",
        "fgid" => "FSGID",
        "tty" | "tt" => "TT",
        "stat" | "state" => "STAT",
        "time" | "cputime" => "TIME",
        "etime" => "ELAPSED",
        "etimes" => "ELAPSED",
        "start" | "stime" => "START",
        "start_time" => "START_TIME",
        "%cpu" | "pcpu" => "%CPU",
        "%mem" | "pmem" => "%MEM",
        "vsz" | "vsize" => "VSZ",
        "sz" => "SZ",
        "addr" => "ADDR",
        "rss" | "rsz" => "RSS",
        "min_flt" | "minflt" => "MINFLT",
        "maj_flt" | "majflt" => "MAJFLT",
        "pri" | "priority" => "PRI",
        "ni" | "nice" => "NI",
        "nlwp" | "threads" => "NLWP",
        "psr" | "processor" => "PSR",
        "rtprio" => "RTPRIO",
        "policy" => "POL",
        "wchan" => "WCHAN",
        "pgrp" | "pgid" => "PGID",
        "sid" | "session" => "SID",
        "c" => "C",
        "flags" => "F",
        _ => return f.to_uppercase(),
    }.to_string()
}

fn field_value(
    p: &Proc,
    f: &str,
    page_size: u64,
    hz: u64,
    uptime: u64,
    mem_total: u64,
    boot: i64,
) -> String {
    match f {
        "pid" => p.pid.to_string(),
        "ppid" => p.ppid.to_string(),
        "tgid" => p.tgid.to_string(),
        "comm" => p.comm.clone(),
        "cmd" | "args" => process_cmd(p),

        "user" | "uid" => uid_name(p.uid),
        "euser" | "euid" => uid_name(p.euid),
        "suid" => uid_name(p.suid),
        "fuid" => uid_name(p.fsuid),

        "group" | "gid" => gid_name(p.gid),
        "egroup" | "egid" => gid_name(p.egid),
        "sgid" => gid_name(p.sgid),
        "fgid" => gid_name(p.fsgid),

        "tty" | "tt" => format_tty(p.tty_nr),
        "stat" => proc_stat(p),
        "state" => p.state.to_string(),

        "time" | "cputime" => {
            format_time(p.utime.saturating_add(p.stime), hz)
        }

        "etime" => {
            format_time(elapsed_secs(p, uptime, hz), 1)
        }

        "etimes" => elapsed_secs(p, uptime, hz).to_string(),

        "start" | "stime" => format_start(p.starttime, hz, boot),

        "start_time" => {
            (boot + (p.starttime / hz.max(1)) as i64).to_string()
        }

        "%cpu" | "pcpu" => {
            format!("{:.1}", cpu_percent(p, uptime, hz))
        }

        "%mem" | "pmem" => {
            format!("{:.1}", memory_percent(p, page_size, mem_total))
        }

        "vsz" | "vsize" => (p.vsize / 1024).to_string(),
        "sz" => (p.vsize / page_size.max(1)).to_string(),
        "addr" => "-".into(),

        "rss" | "rsz" => {
            (p.rss.saturating_mul(page_size) / 1024).to_string()
        }

        "min_flt" | "minflt" => p.minflt.to_string(),
        "maj_flt" | "majflt" => p.majflt.to_string(),

        "pri" | "priority" => p.priority.to_string(),
        "ni" | "nice" => p.nice.to_string(),

        "nlwp" | "threads" => p.num_threads.to_string(),

        "psr" | "processor" => p.processor.to_string(),

        "rtprio" => p.rt_priority.to_string(),
        "policy" => p.policy.to_string(),
        "wchan" => read_wchan(p).unwrap_or_else(|| p.wchan.to_string()),

        "pgrp" | "pgid" => p.pgrp.to_string(),
        "sid" | "session" => p.session.to_string(),

        "c" => cpu_percent(p, uptime, hz).round().to_string(),

        "flags" => format!("{:x}", p.flags),

        _ => "-".into(),
    }
}

// -----------------------------------------------------------------------------
// SORTING
// -----------------------------------------------------------------------------

fn sort_procs(
    procs: &mut Vec<&Proc>,
    keys: &[(String, bool)],
    hz: u64,
    uptime: u64,
    page_size: u64,
    mem_total: u64,
) {
    procs.sort_by(|a, b| {
        for (key, descending) in keys {
            let mut cmp = compare_field(
                a, b, key, hz, uptime, page_size, mem_total
            );

            if *descending {
                cmp = cmp.reverse();
            }

            if cmp != std::cmp::Ordering::Equal {
                return cmp;
            }
        }

        a.pid.cmp(&b.pid)
    });
}

fn compare_field(
    a: &Proc,
    b: &Proc,
    key: &str,
    hz: u64,
    uptime: u64,
    page_size: u64,
    mem_total: u64,
) -> std::cmp::Ordering {
    match key {
        "pid" => a.pid.cmp(&b.pid),
        "ppid" => a.ppid.cmp(&b.ppid),
        "tgid" => a.tgid.cmp(&b.tgid),
        "pgrp" | "pgid" => a.pgrp.cmp(&b.pgrp),
        "sid" | "session" => a.session.cmp(&b.session),

        "uid" => a.uid.cmp(&b.uid),
        "euid" => a.euid.cmp(&b.euid),
        "gid" => a.gid.cmp(&b.gid),
        "egid" => a.egid.cmp(&b.egid),

        "%cpu" | "pcpu" => cpu_percent(a, uptime, hz)
            .partial_cmp(&cpu_percent(b, uptime, hz))
            .unwrap_or(std::cmp::Ordering::Equal),

        "%mem" | "pmem" => memory_percent(a, page_size, mem_total)
            .partial_cmp(&memory_percent(b, page_size, mem_total))
            .unwrap_or(std::cmp::Ordering::Equal),

        "rss" | "rsz" => a.rss.cmp(&b.rss),
        "vsz" | "vsize" | "sz" => a.vsize.cmp(&b.vsize),
        "flags" => a.flags.cmp(&b.flags),
        "minflt" | "min_flt" => a.minflt.cmp(&b.minflt),
        "majflt" | "maj_flt" => a.majflt.cmp(&b.majflt),
        "priority" | "pri" => a.priority.cmp(&b.priority),
        "nice" | "ni" => a.nice.cmp(&b.nice),
        "nlwp" | "threads" => a.num_threads.cmp(&b.num_threads),
        "psr" | "processor" => a.processor.cmp(&b.processor),
        "etime" | "etimes" => {
            elapsed_secs(a, uptime, hz).cmp(&elapsed_secs(b, uptime, hz))
        }
        "time" | "cputime" => {
            (a.utime + a.stime).cmp(&(b.utime + b.stime))
        }
        "comm" => a.comm.to_lowercase().cmp(&b.comm.to_lowercase()),
        "state" | "stat" => proc_stat(a).cmp(&proc_stat(b)),
        "wchan" => read_wchan(a).cmp(&read_wchan(b)),
        "tty" => a.tty_nr.cmp(&b.tty_nr),
        "args" | "cmd" => {
            process_cmd(a).cmp(&process_cmd(b))
        }
        "user" => uid_name(a.uid).cmp(&uid_name(b.uid)),
        "group" => gid_name(a.gid).cmp(&gid_name(b.gid)),
        _ => a.pid.cmp(&b.pid),
    }
}

// -----------------------------------------------------------------------------
// OUTPUT
// -----------------------------------------------------------------------------

fn print_table(
    procs: &[&Proc],
    fmt: &[String],
    opt: &Options,
    page_size: u64,
    hz: u64,
    uptime: u64,
    mem_total: u64,
    boot: i64,
) {
    let rows: Vec<Vec<String>> = procs.iter().map(|p| fmt.iter().map(|f|
        field_value(p, f, page_size, hz, uptime, mem_total, boot)
    ).collect()).collect();

    let headers: Vec<String> = fmt.iter().map(|f|
        opt.format_headers.get(f).cloned().unwrap_or_else(|| field_header(f))
    ).collect();

    let mut widths: Vec<usize> = headers.iter().map(|h| h.chars().count()).collect();
    for row in &rows {
        for (i, value) in row.iter().enumerate() {
            if i < widths.len() { widths[i] = widths[i].max(value.chars().count()); }
        }
    }

    if !opt.no_headers {
        println!("{}", render_aligned(&headers, fmt, &widths));
    }
    for row in &rows {
        println!("{}", render_aligned(row, fmt, &widths));
    }
}

fn render_aligned(values: &[String], fmt: &[String], widths: &[usize]) -> String {
    values.iter().enumerate().map(|(i, value)| {
        let width = widths.get(i).copied().unwrap_or(value.chars().count());
        let left = matches!(fmt.get(i).map(String::as_str),
            Some("comm" | "cmd" | "args" | "user" | "euser" | "group" | "egroup" | "wchan"));
        if left { format!("{value:<width$}") } else { format!("{value:>width$}") }
    }).collect::<Vec<_>>().join(" ")
}

fn render_row(
    p: &Proc,
    fmt: &[String],
    page_size: u64,
    hz: u64,
    uptime: u64,
    mem_total: u64,
    boot: i64,
) -> String {
    fmt.iter()
        .map(|f| {
            field_value(
                p, f, page_size, hz, uptime, mem_total, boot
            )
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn print_forest(
    procs: &[&Proc],
    fmt: &[String],
    opt: &Options,
    page_size: u64,
    hz: u64,
    uptime: u64,
    mem_total: u64,
    boot: i64,
) {
    if !opt.no_headers {
        println!(
            "{}",
            fmt.iter()
                .map(|f| opt.format_headers.get(f).cloned().unwrap_or_else(|| field_header(f)))
                .collect::<Vec<_>>()
                .join(" ")
        );
    }

    let mut by_pid: HashMap<i32, &Proc> = HashMap::new();
    let mut children: HashMap<i32, Vec<i32>> = HashMap::new();

    for p in procs {
        by_pid.insert(p.pid, p);
        children.entry(p.ppid).or_default().push(p.pid);
    }

    for v in children.values_mut() {
        v.sort_unstable();
    }

    let selected: HashSet<i32> = procs.iter().map(|p| p.pid).collect();

    let mut roots: Vec<i32> = procs.iter()
        .filter(|p| {
            !selected.contains(&p.ppid) || p.pid == p.ppid
        })
        .map(|p| p.pid)
        .collect();

    roots.sort_unstable();

    let mut visited = HashSet::new();

    for pid in roots {
        print_tree_node(
            pid, 0, &children, &by_pid, &mut visited,
            fmt, page_size, hz, uptime, mem_total, boot
        );
    }

    // Handle orphaned processes and unusual parent cycles.
    let mut remaining: Vec<i32> = procs.iter()
        .map(|p| p.pid)
        .filter(|pid| !visited.contains(pid))
        .collect();

    remaining.sort_unstable();

    for pid in remaining {
        print_tree_node(
            pid, 0, &children, &by_pid, &mut visited,
            fmt, page_size, hz, uptime, mem_total, boot
        );
    }
}

fn print_tree_node(
    pid: i32,
    depth: usize,
    children: &HashMap<i32, Vec<i32>>,
    by_pid: &HashMap<i32, &Proc>,
    visited: &mut HashSet<i32>,
    fmt: &[String],
    page_size: u64,
    hz: u64,
    uptime: u64,
    mem_total: u64,
    boot: i64,
) {
    if !visited.insert(pid) {
        return;
    }

    if let Some(p) = by_pid.get(&pid) {
        let row = render_row(
            p, fmt, page_size, hz, uptime, mem_total, boot
        );

        println!("{}{}", "  ".repeat(depth), row);
    }

    if let Some(kids) = children.get(&pid) {
        for child in kids {
            print_tree_node(
                *child, depth + 1, children, by_pid, visited,
                fmt, page_size, hz, uptime, mem_total, boot
            );
        }
    }
}

// -----------------------------------------------------------------------------
// HELP
// -----------------------------------------------------------------------------

fn print_help() {
    println!("Usage: ps [options]");
    println!("Report a snapshot of current processes.");
    println!();
    println!("Selection:");
    println!("  -e, -A, --all       Select all processes");
    println!("  -a                  Select processes with any TTY (except session leaders)");
    println!("  -x                  Include processes without a TTY");
    println!("  ax                  Select all processes");
    println!("  -p, --pid LIST      Select by PID");
    println!("  -P, --ppid LIST     Select by parent PID");
    println!("  -g, --pgrp LIST     Select by process group");
    println!("  -s, --sid LIST      Select by session ID");
    println!("  -u, --user LIST     Select by effective user");
    println!("  -U, --User LIST     Select by real user");
    println!("  -G, --Group LIST    Select by real group");
    println!("  -t, --tty LIST      Select by terminal");
    println!("  -C, --command LIST  Select by command name");
    println!();
    println!("Output:");
    println!("  -f                  Full format");
    println!("  -F                  Extra full format");
    println!("  -l                  Long format");
    println!("  -eo FORMAT          All processes with custom output");
    println!("  -ef                 UNIX full format, all processes");
    println!("  -eF                 Extra full format, all processes");
    println!("  aux                 BSD format, all processes");
    println!("  -o FORMAT           Custom output fields");
    println!("  -O FORMAT           Custom output with PID prefix");
    println!("  -H, --forest        Display process hierarchy");
    println!("  -T, -L              Display threads");
    println!("  --no-headers        Suppress column headers");
    println!("  --sort=KEY          Sort output");
    println!();
    println!("Sort syntax:");
    println!("  --sort=pid");
    println!("  --sort=-%mem");
    println!("  --sort=-%cpu,pid");
    println!();
    println!("Fields:");
    println!("  pid,ppid,tgid,comm,cmd,args,user,uid,euser,euid,");
    println!("  suid,fuid,group,gid,egroup,egid,sgid,fgid,tty,");
    println!("  stat,state,time,cputime,etime,etimes,start,stime,");
    println!("  start_time,%cpu,pcpu,%mem,pmem,vsz,vsize,rss,rsz,");
    println!("  minflt,majflt,min_flt,maj_flt,pri,priority,ni,nice,");
    println!("  nlwp,threads,psr,processor,rtprio,policy,wchan,");
    println!("  pgrp,pgid,sid,session,c,flags");
    println!();
    println!("  --help              Display this help");
    println!("  --version           Display version information");
}
