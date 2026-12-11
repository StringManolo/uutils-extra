// pidof - find the process ID of a running program (sysvinit / procps compatible subset).

use std::env;
use std::fs;
use std::process;

const VERSION: &str = env!("CARGO_PKG_VERSION");

fn base(s: &str) -> &str {
    s.rsplit('/').next().unwrap_or(s)
}

#[allow(dead_code)]
struct Proc {
    pid: i32,
    comm: String,
    state: char,
    exe: Option<String>,
    cmd: Vec<String>,
}

fn read_proc(pid: i32) -> Option<Proc> {
    let stat = fs::read_to_string(format!("/proc/{}/stat", pid)).ok()?;
    let (open, close) = (stat.find('(')?, stat.rfind(')')?);
    let comm = stat[open + 1..close].to_string();
    let state = stat[close + 1..].trim_start().chars().next().unwrap_or('?');
    let exe = fs::read_link(format!("/proc/{}/exe", pid))
        .ok()
        .map(|p| p.to_string_lossy().trim_end_matches(" (deleted)").to_string());
    let cmd = fs::read(format!("/proc/{}/cmdline", pid))
        .map(|b| b.split(|&c| c == 0).filter(|x| !x.is_empty()).map(|x| String::from_utf8_lossy(x).into_owned()).collect())
        .unwrap_or_default();
    Some(Proc { pid, comm, state, exe, cmd })
}

fn matches(p: &Proc, name: &str, scripts: bool) -> bool {
    let want_base = base(name);
    if name.contains('/') {
        if p.exe.as_deref() == Some(name) {
            return true;
        }
        if p.cmd.first().map(|c| c == name).unwrap_or(false) {
            return true;
        }
        if scripts && p.cmd.get(1).map(|c| c == name).unwrap_or(false) {
            return true;
        }
        return false;
    }
    if p.cmd.is_empty() {
        return false; // kernel threads are not programs
    }
    if let Some(e) = &p.exe {
        if base(e) == want_base {
            return true;
        }
    }
    if base(&p.cmd[0]) == want_base {
        return true;
    }
    // comm is cut at 15 characters
    if p.comm == want_base || (want_base.len() > 15 && p.comm == want_base[..15]) {
        return true;
    }
    scripts && p.cmd.get(1).map(|c| base(c) == want_base).unwrap_or(false)
}

fn help() {
    println!("Usage: pidof [options] [program [...]]");
    println!("Print the process IDs of the named programs.");
    println!();
    println!("  -s           single shot - return only one pid");
    println!("  -c           only return processes with the same root directory");
    println!("  -n           accepted for compatibility (skip network file systems)");
    println!("  -q           quiet mode, only set the exit status");
    println!("  -x           also find shells running the named scripts");
    println!("  -z           list zombie and I/O waiting processes too");
    println!("  -m           accepted for compatibility");
    println!("  -o PID,...   omit processes with these PIDs (%PPID is this program's parent)");
    println!("  -S SEP       use SEP as separator between PIDs (default: space)");
    println!("  -h, --help   display this help and exit");
    println!("  -V, --version output version information and exit");
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let args: Vec<String> = env::args().skip(1).collect();
    let (mut single, mut same_root, mut quiet, mut scripts, mut zombies) = (false, false, false, false, false);
    let mut omit: Vec<i32> = Vec::new();
    let mut sep = " ".to_string();
    let mut names: Vec<String> = Vec::new();
    let ppid = unsafe { libc::getppid() };
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if a == "--help" {
            help();
            return;
        }
        if a == "--version" {
            println!("pidof (uutils-extra) {}", VERSION);
            return;
        }
        if !a.starts_with('-') || a == "-" {
            names.push(a.clone());
            continue;
        }
        let chars: Vec<char> = a[1..].chars().collect();
        let mut j = 0;
        while j < chars.len() {
            let c = chars[j];
            j += 1;
            match c {
                's' => single = true,
                'c' => same_root = true,
                'n' | 'm' => {}
                'q' => quiet = true,
                'x' => scripts = true,
                'z' => zombies = true,
                'h' => {
                    help();
                    return;
                }
                'V' => {
                    println!("pidof (uutils-extra) {}", VERSION);
                    return;
                }
                'o' | 'S' => {
                    let rest: String = chars[j..].iter().collect();
                    j = chars.len();
                    let v = if !rest.is_empty() {
                        rest
                    } else if i < args.len() {
                        i += 1;
                        args[i - 1].clone()
                    } else {
                        eprintln!("pidof: option requires an argument -- '{}'", c);
                        process::exit(2);
                    };
                    if c == 'S' {
                        sep = v;
                    } else {
                        for item in v.split(',').filter(|s| !s.is_empty()) {
                            if item == "%PPID" {
                                omit.push(ppid);
                            } else if let Ok(n) = item.parse() {
                                omit.push(n);
                            }
                        }
                    }
                }
                _ => {
                    eprintln!("pidof: invalid option -- '{}'", c);
                    help();
                    process::exit(2);
                }
            }
        }
    }
    if names.is_empty() {
        process::exit(1);
    }
    let me = process::id() as i32;
    let my_root = fs::read_link("/proc/self/root").ok();
    let mut pids: Vec<i32> = Vec::new();
    if let Ok(rd) = fs::read_dir("/proc") {
        for e in rd.flatten() {
            let Some(pid) = e.file_name().to_str().and_then(|s| s.parse::<i32>().ok()) else { continue };
            if pid == me || omit.contains(&pid) {
                continue;
            }
            let Some(p) = read_proc(pid) else { continue };
            if !zombies && (p.state == 'Z' || p.state == 'D') {
                continue;
            }
            if same_root && fs::read_link(format!("/proc/{}/root", pid)).ok() != my_root {
                continue;
            }
            if names.iter().any(|n| matches(&p, n, scripts)) {
                pids.push(pid);
            }
        }
    }
    pids.sort_unstable_by(|a, b| b.cmp(a));
    if single {
        pids.truncate(1);
    }
    if pids.is_empty() {
        process::exit(1);
    }
    if !quiet {
        println!("{}", pids.iter().map(|p| p.to_string()).collect::<Vec<_>>().join(&sep));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn basenames() {
        assert_eq!(base("/usr/bin/sleep"), "sleep");
        assert_eq!(base("sleep"), "sleep");
    }

    #[test]
    fn matching() {
        let p = Proc { pid: 1, comm: "sleep".into(), state: 'S', exe: Some("/usr/bin/sleep".into()), cmd: vec!["sleep".into(), "5".into()] };
        assert!(matches(&p, "sleep", false));
        assert!(matches(&p, "/usr/bin/sleep", false));
        assert!(!matches(&p, "slee", false));
    }
}
