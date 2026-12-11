use regex::{Regex, RegexBuilder};
use std::env;
use std::fs;
use std::process::ExitCode;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Default)]
struct Opts {
    full: bool,
    exact: bool,
    inverse: bool,
    ignore_case: bool,
    list_name: bool,
    list_full: bool,
    count: bool,
    newest: bool,
    oldest: bool,
    delim: Option<String>,
    euid: Vec<u32>,
    uid: Vec<u32>,
    gid: Vec<u32>,
    parent: Vec<i32>,
    pgrp: Vec<i32>,
    session: Vec<i32>,
    terminal: Vec<String>,
}

struct Proc {
    pid: i32,
    comm: String,
    starttime: u64,
    ppid: i32,
    pgrp: i32,
    session: i32,
    tty_nr: i64,
}

struct Status {
    uid: Option<(u32, u32)>,
    gid: Option<(u32, u32)>,
}

pub fn main() -> ExitCode {
    let args: Vec<String> = env::args().skip(1).collect();

    let (opts, pattern) = match parse_args(&args) {
        Ok(v) => v,
        Err(code) => return code,
    };

    if opts.newest && opts.oldest {
        eprintln!("pgrep: options -n and -o are mutually exclusive");
        return ExitCode::from(2);
    }

    let pattern = if opts.exact {
        format!(r"\A(?:{})\z", pattern)
    } else {
        pattern
    };

    let re = match RegexBuilder::new(&pattern)
        .case_insensitive(opts.ignore_case)
        .build()
    {
        Ok(r) => r,
        Err(e) => {
            eprintln!("pgrep: invalid pattern: {e}");
            return ExitCode::from(2);
        }
    };

    let mut matches = find_matches(&opts, &re);

    if opts.newest {
        matches.sort_by_key(|p| p.starttime);
        matches.reverse();
        matches.truncate(1);
    } else if opts.oldest {
        matches.sort_by_key(|p| p.starttime);
        matches.truncate(1);
    }

    if matches.is_empty() {
        return ExitCode::from(1);
    }

    if opts.count {
        println!("{}", matches.len());
        return ExitCode::SUCCESS;
    }

    if opts.list_full {
        for p in &matches {
            let cmd = cmdline(p.pid).unwrap_or_else(|| p.comm.clone());
            println!("{} {}", p.pid, cmd);
        }
    } else if opts.list_name {
        for p in &matches {
            println!("{} {}", p.pid, p.comm);
        }
    } else {
        let delimiter = opts.delim.as_deref().unwrap_or("\n");
        let pids: Vec<String> = matches.iter().map(|p| p.pid.to_string()).collect();
        print!("{}", pids.join(delimiter));

        if delimiter == "\n" {
            // The default delimiter already terminates the output.
        } else {
            println!();
        }
    }

    ExitCode::SUCCESS
}

fn parse_args(args: &[String]) -> Result<(Opts, String), ExitCode> {
    let mut opts = Opts::default();
    let mut pattern: Option<String> = None;
    let mut i = 0;
    let mut options_enabled = true;

    while i < args.len() {
        let arg = &args[i];

        if options_enabled && arg == "--" {
            options_enabled = false;
            i += 1;
            continue;
        }

        if options_enabled && arg == "--help" {
            print_help();
            return Err(ExitCode::SUCCESS);
        }

        if options_enabled && arg == "--version" {
            println!("pgrep (uutils-extra) {VERSION}");
            return Err(ExitCode::SUCCESS);
        }

        if options_enabled && arg.starts_with("--") {
            let (name, inline_value) = match arg.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (arg.as_str(), None),
            };

            match name {
                "--full" => opts.full = true,
                "--exact" => opts.exact = true,
                "--inverse" => opts.inverse = true,
                "--ignore-case" => opts.ignore_case = true,
                "--list-name" => opts.list_name = true,
                "--list-full" => opts.list_full = true,
                "--count" => opts.count = true,
                "--newest" => opts.newest = true,
                "--oldest" => opts.oldest = true,
                "--euid" => {
                    let v = get_value(args, &mut i, inline_value, "euid")?;
                    opts.euid = parse_list(&v, "UID")?;
                }
                "--uid" => {
                    let v = get_value(args, &mut i, inline_value, "uid")?;
                    opts.uid = parse_list(&v, "UID")?;
                }
                "--group" => {
                    let v = get_value(args, &mut i, inline_value, "group")?;
                    opts.gid = parse_list(&v, "GID")?;
                }
                "--parent" => {
                    let v = get_value(args, &mut i, inline_value, "parent")?;
                    opts.parent = parse_list(&v, "PID")?;
                }
                "--pgroup" => {
                    let v = get_value(args, &mut i, inline_value, "pgroup")?;
                    opts.pgrp = parse_list(&v, "process group")?;
                }
                "--session" => {
                    let v = get_value(args, &mut i, inline_value, "session")?;
                    opts.session = parse_list(&v, "session ID")?;
                }
                "--terminal" => {
                    let v = get_value(args, &mut i, inline_value, "terminal")?;
                    opts.terminal = parse_string_list(&v);
                }
                "--delimiter" => {
                    opts.delim = Some(get_value(args, &mut i, inline_value, "delimiter")?);
                }
                _ => {
                    eprintln!("pgrep: unrecognized option '{arg}'");
                    return Err(ExitCode::from(2));
                }
            }

            i += 1;
            continue;
        }

        if options_enabled && arg.starts_with('-') && arg != "-" {
            let chars: Vec<char> = arg[1..].chars().collect();
            let mut j = 0;

            while j < chars.len() {
                let ch = chars[j];
                let attached: String = chars[j + 1..].iter().collect();

                match ch {
                    'f' => opts.full = true,
                    'x' => opts.exact = true,
                    'v' => opts.inverse = true,
                    'i' => opts.ignore_case = true,
                    'l' => opts.list_name = true,
                    'a' => opts.list_full = true,
                    'c' => opts.count = true,
                    'n' => opts.newest = true,
                    'o' => opts.oldest = true,

                    'd' | 'u' | 'U' | 'G' | 'P' | 'g' | 's' | 't' => {
                        let value = if !attached.is_empty() {
                            attached
                        } else {
                            i += 1;
                            if i >= args.len() {
                                eprintln!("pgrep: option requires an argument -- '{ch}'");
                                return Err(ExitCode::from(2));
                            }
                            args[i].clone()
                        };

                        match ch {
                            'd' => opts.delim = Some(value),
                            'u' => opts.euid = parse_list(&value, "UID")?,
                            'U' => opts.uid = parse_list(&value, "UID")?,
                            'G' => opts.gid = parse_list(&value, "GID")?,
                            'P' => opts.parent = parse_list(&value, "PID")?,
                            'g' => opts.pgrp = parse_list(&value, "process group")?,
                            's' => opts.session = parse_list(&value, "session ID")?,
                            't' => opts.terminal = parse_string_list(&value),
                            _ => unreachable!(),
                        }

                        break;
                    }

                    _ => {
                        eprintln!("pgrep: unrecognized option '-{ch}'");
                        return Err(ExitCode::from(2));
                    }
                }

                j += 1;
            }

            i += 1;
            continue;
        }

        if pattern.is_some() {
            eprintln!("pgrep: only one pattern can be provided");
            return Err(ExitCode::from(2));
        }

        pattern = Some(arg.clone());
        i += 1;
    }

    let pattern = match pattern {
        Some(p) => p,
        None => {
            eprintln!("pgrep: no matching criteria specified");
            return Err(ExitCode::from(2));
        }
    };

    Ok((opts, pattern))
}

fn get_value(
    args: &[String],
    index: &mut usize,
    inline: Option<String>,
    option: &str,
) -> Result<String, ExitCode> {
    if let Some(value) = inline {
        return Ok(value);
    }

    *index += 1;

    if *index >= args.len() {
        eprintln!("pgrep: option '--{option}' requires an argument");
        return Err(ExitCode::from(2));
    }

    Ok(args[*index].clone())
}

fn parse_list<T>(value: &str, description: &str) -> Result<Vec<T>, ExitCode>
where
    T: std::str::FromStr,
{
    let mut result = Vec::new();

    for item in value.split(',') {
        if item.is_empty() {
            eprintln!("pgrep: empty value in {description} list");
            return Err(ExitCode::from(2));
        }

        match item.parse::<T>() {
            Ok(v) => result.push(v),
            Err(_) => {
                eprintln!("pgrep: invalid {description}: '{item}'");
                return Err(ExitCode::from(2));
            }
        }
    }

    if result.is_empty() {
        eprintln!("pgrep: empty {description} list");
        return Err(ExitCode::from(2));
    }

    Ok(result)
}

fn parse_string_list(value: &str) -> Vec<String> {
    value.split(',').map(str::to_string).collect()
}

fn find_matches(opts: &Opts, re: &Regex) -> Vec<Proc> {
    let mut result = Vec::new();
    let my_pid = std::process::id() as i32;

    let entries = match fs::read_dir("/proc") {
        Ok(entries) => entries,
        Err(e) => {
            eprintln!("pgrep: cannot read /proc: {e}");
            return result;
        }
    };

    for entry in entries.flatten() {
        let name = entry.file_name();
        let pid: i32 = match name.to_string_lossy().parse() {
            Ok(pid) => pid,
            Err(_) => continue,
        };

        if pid == my_pid {
            continue;
        }

        let stat_path = format!("/proc/{pid}/stat");
        let stat = match fs::read_to_string(&stat_path) {
            Ok(s) => s,
            Err(_) => continue,
        };

        let proc = match parse_stat(&stat, pid) {
            Some(p) => p,
            None => continue,
        };

        let status = if !opts.uid.is_empty()
            || !opts.euid.is_empty()
            || !opts.gid.is_empty()
        {
            match read_status(pid) {
                Some(s) => Some(s),
                None => continue,
            }
        } else {
            None
        };

        if !opts.parent.is_empty() && !opts.parent.contains(&proc.ppid) {
            continue;
        }

        if !opts.pgrp.is_empty() && !opts.pgrp.contains(&proc.pgrp) {
            continue;
        }

        if !opts.session.is_empty() && !opts.session.contains(&proc.session) {
            continue;
        }

        if !opts.terminal.is_empty() {
            let tty = format_tty(proc.tty_nr);
            if !opts.terminal.iter().any(|t| t == &tty) {
                continue;
            }
        }

        if let Some(status) = &status {
            if !opts.uid.is_empty()
                && !status.uid.map(|u| opts.uid.contains(&u.0)).unwrap_or(false)
            {
                continue;
            }

            if !opts.euid.is_empty()
                && !status.uid.map(|u| opts.euid.contains(&u.1)).unwrap_or(false)
            {
                continue;
            }

            if !opts.gid.is_empty()
                && !status.gid.map(|g| opts.gid.contains(&g.0)).unwrap_or(false)
            {
                continue;
            }
        }

        let haystack = if opts.full {
            cmdline(pid).unwrap_or_else(|| proc.comm.clone())
        } else {
            proc.comm.clone()
        };

        let matched = re.is_match(&haystack);

        if opts.inverse == matched {
            continue;
        }

        result.push(proc);
    }

    result
}

fn parse_stat(s: &str, pid: i32) -> Option<Proc> {
    let open = s.find('(')?;
    let close = s.rfind(')')?;

    if close <= open {
        return None;
    }

    let comm = s[open + 1..close].to_string();
    let fields: Vec<&str> = s.get(close + 2..)?.split_whitespace().collect();

    // fields[0] = state (field 3 in procfs documentation)
    if fields.len() < 20 {
        return None;
    }

    Some(Proc {
        pid,
        comm,
        ppid: fields[1].parse().ok()?,
        pgrp: fields[2].parse().ok()?,
        session: fields[3].parse().ok()?,
        tty_nr: fields[4].parse().ok()?,
        starttime: fields[19].parse().ok()?,
    })
}

fn read_status(pid: i32) -> Option<Status> {
    let data = fs::read_to_string(format!("/proc/{pid}/status")).ok()?;

    let mut uid = None;
    let mut gid = None;

    for line in data.lines() {
        if let Some(rest) = line.strip_prefix("Uid:") {
            let values: Vec<u32> = rest
                .split_whitespace()
                .filter_map(|v| v.parse().ok())
                .collect();

            if values.len() >= 2 {
                uid = Some((values[0], values[1]));
            }
        } else if let Some(rest) = line.strip_prefix("Gid:") {
            let values: Vec<u32> = rest
                .split_whitespace()
                .filter_map(|v| v.parse().ok())
                .collect();

            if values.len() >= 2 {
                gid = Some((values[0], values[1]));
            }
        }
    }

    Some(Status { uid, gid })
}

fn cmdline(pid: i32) -> Option<String> {
    let data = fs::read(format!("/proc/{pid}/cmdline")).ok()?;

    if data.is_empty() {
        return None;
    }

    let mut parts = Vec::new();

    for part in data.split(|b| *b == 0) {
        if !part.is_empty() {
            parts.push(String::from_utf8_lossy(part).into_owned());
        }
    }

    if parts.is_empty() {
        None
    } else {
        Some(parts.join(" "))
    }
}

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
        format!("tty{minor}")
    } else if major == 5 {
        "tty".into()
    } else {
        format!("{major}:{minor}")
    }
}

fn print_help() {
    println!("Usage: pgrep [options] <pattern>");
    println!("Look up processes based on name and other attributes.");
    println!();
    println!("  -f, --full              match against full command line");
    println!("  -x, --exact             match exactly");
    println!("  -v, --inverse           invert the match");
    println!("  -i, --ignore-case       match case-insensitively");
    println!("  -l, --list-name         list PID and process name");
    println!("  -a, --list-full         list PID and full command line");
    println!("  -c, --count             count matches");
    println!("  -n, --newest            select only the newest process");
    println!("  -o, --oldest            select only the oldest process");
    println!("  -d, --delimiter <d>     set the output delimiter");
    println!("  -u, --euid <list>       match effective UIDs");
    println!("  -U, --uid <list>        match real UIDs");
    println!("  -G, --group <list>      match real GIDs");
    println!("  -P, --parent <list>     match parent PIDs");
    println!("  -g, --pgroup <list>     match process group IDs");
    println!("  -s, --session <list>    match session IDs");
    println!("  -t, --terminal <list>   match terminal names");
    println!("      --help              display this help and exit");
    println!("      --version           output version information and exit");
}
