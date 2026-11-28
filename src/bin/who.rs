use std::env;
use std::fs;
use std::path::{Path, PathBuf};
use std::process;

const VERSION: &str = env!("CARGO_PKG_VERSION");
const UTMP_RECORD_SIZE: usize = 384;

const EMPTY: i16 = 0;
const RUN_LVL: i16 = 1;
const BOOT_TIME: i16 = 2;
const NEW_TIME: i16 = 3;
const OLD_TIME: i16 = 4;
const INIT_PROCESS: i16 = 5;
const LOGIN_PROCESS: i16 = 6;
const USER_PROCESS: i16 = 7;
const DEAD_PROCESS: i16 = 8;

#[derive(Default)]
struct Options {
    all: bool,
    boot: bool,
    heading: bool,
    count: bool,
    users: bool,
    runlevel: bool,
    dead: bool,
    login_processes: bool,
    time_changes: bool,
    utmp_file: Option<PathBuf>,
}

struct Record {
    kind: i16,
    pid: i32,
    line: String,
    id: String,
    user: String,
    host: String,
    timestamp: i64,
    exit_status: i16,
}

fn field_string(data: &[u8]) -> String {
    let end = data.iter()
        .position(|b| *b == 0)
        .unwrap_or(data.len());

    String::from_utf8_lossy(&data[..end])
        .trim()
        .to_string()
}

fn read_i16(data: &[u8], offset: usize) -> i16 {
    i16::from_ne_bytes([data[offset], data[offset + 1]])
}

fn read_i32(data: &[u8], offset: usize) -> i32 {
    i32::from_ne_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
    ])
}

fn read_i64(data: &[u8], offset: usize) -> i64 {
    i64::from_ne_bytes([
        data[offset],
        data[offset + 1],
        data[offset + 2],
        data[offset + 3],
        data[offset + 4],
        data[offset + 5],
        data[offset + 6],
        data[offset + 7],
    ])
}

fn parse_record(data: &[u8]) -> Option<Record> {
    if data.len() < UTMP_RECORD_SIZE {
        return None;
    }

    let kind = read_i16(data, 0);

    if !(EMPTY..=DEAD_PROCESS).contains(&kind) {
        return None;
    }

    // Linux x86_64/aarch64 struct utmp:
    // type: 0, pid: 4, line: 8, id: 40,
    // user: 44, host: 76, exit_status: 332,
    // session: 336, timeval: 340.
    let timestamp = read_i32(data, 340) as i64;

    Some(Record {
        kind,
        pid: read_i32(data, 4),
        line: field_string(&data[8..40]),
        id: field_string(&data[40..44]),
        user: field_string(&data[44..76]),
        host: field_string(&data[76..332]),
        timestamp,
        exit_status: read_i16(data, 332),
    })
}

fn load_records(path: &Path) -> Result<Vec<Record>, String> {
    let data = fs::read(path)
        .map_err(|e| format!("cannot read {}: {}", path.display(), e))?;

    if data.len() % UTMP_RECORD_SIZE != 0 {
        return Err(format!(
            "{} does not appear to be a valid Linux utmp file",
            path.display()
        ));
    }

    let mut records = Vec::new();

    for chunk in data.chunks_exact(UTMP_RECORD_SIZE) {
        if let Some(record) = parse_record(chunk) {
            if record.kind != EMPTY {
                records.push(record);
            }
        }
    }

    Ok(records)
}

fn find_utmp() -> Option<PathBuf> {
    if let Some(path) = env::var_os("UTMP_FILE") {
        let path = PathBuf::from(path);
        if path.is_file() {
            return Some(path);
        }
    }

    [
        "/var/run/utmp",
        "/run/utmp",
        "/var/adm/utmp",
    ]
    .iter()
    .map(PathBuf::from)
    .find(|p| p.is_file())
}

fn civil_from_days(days: i64) -> (i64, i64, i64) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let mut year = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = doy - (153 * mp + 2) / 5 + 1;
    let month = mp + if mp < 10 { 3 } else { -9 };

    if month <= 2 {
        year += 1;
    }

    (year, month, day)
}

fn format_time(timestamp: i64) -> String {
    if timestamp <= 0 {
        return "-".into();
    }

    let days = timestamp.div_euclid(86400);
    let seconds = timestamp.rem_euclid(86400);
    let (year, month, day) = civil_from_days(days);

    format!(
        "{:04}-{:02}-{:02} {:02}:{:02}",
        year,
        month,
        day,
        seconds / 3600,
        (seconds % 3600) / 60
    )
}

fn kind_name(kind: i16) -> &'static str {
    match kind {
        RUN_LVL => "run-level",
        BOOT_TIME => "system boot",
        NEW_TIME => "new time",
        OLD_TIME => "old time",
        INIT_PROCESS => "init process",
        LOGIN_PROCESS => "login process",
        USER_PROCESS => "user process",
        DEAD_PROCESS => "dead process",
        _ => "unknown",
    }
}

fn print_header() {
    println!(
        "{:<16} {:<12} {:<18} {:<8} {}",
        "NAME", "LINE", "TIME", "PID", "COMMENT"
    );
}

fn print_record(record: &Record, detailed: bool) {
    let time = format_time(record.timestamp);

    if record.kind == USER_PROCESS {
        let comment = if record.host.is_empty() {
            String::new()
        } else {
            format!("({})", record.host)
        };

        println!(
            "{:<16} {:<12} {:<18} {:<8} {}",
            record.user,
            record.line,
            time,
            record.pid,
            comment
        );
    } else if detailed {
        let name = if record.user.is_empty() {
            kind_name(record.kind).to_string()
        } else {
            record.user.clone()
        };

        let comment = if !record.host.is_empty() {
            format!("({})", record.host)
        } else if !record.id.is_empty() {
            format!("id={}", record.id)
        } else {
            String::new()
        };

        println!(
            "{:<16} {:<12} {:<18} {:<8} {}",
            name,
            record.line,
            time,
            record.pid,
            comment
        );
    }
}

fn print_help() {
    println!(
        "who {}

Usage: who [OPTION]... [FILE]

Print information about users who are currently logged in.

Options:
  -a, --all       Same as -b -d -l -p -r -t -u
  -b, --boot      Time of last system boot
  -H, --heading   Print column headings
  -q, --count     Print login names and number of users
  -u, --users     List logged-in users
  -r, --runlevel  Print current runlevel
  -d, --dead      List dead processes
  -l, --login     List login processes
  -p, --process   List active processes
  -t, --time      List clock changes
      --utmp FILE Use FILE instead of default utmp
  -h, --help      Display this help
  -V, --version   Display version

Environment:
  UTMP_FILE       Override default utmp file",
        VERSION
    );
}

fn parse_args() -> Result<Options, String> {
    let mut options = Options::default();
    let mut args = env::args().skip(1);
    let mut positional_file = false;

    while let Some(arg) = args.next() {
        if positional_file {
            return Err("only one utmp file may be specified".into());
        }

        match arg.as_str() {
            "--" => {
                if let Some(file) = args.next() {
                    options.utmp_file = Some(PathBuf::from(file));
                    positional_file = true;
                }
                if args.next().is_some() {
                    return Err("too many file arguments".into());
                }
            }

            "-a" | "--all" => {
                options.all = true;
                options.boot = true;
                options.users = true;
                options.runlevel = true;
                options.login_processes = true;
                options.dead = true;
                options.time_changes = true;
            }

            "-b" | "--boot" => options.boot = true,
            "-H" | "--heading" => options.heading = true,
            "-q" | "--count" => options.count = true,
            "-u" | "--users" => options.users = true,
            "-r" | "--runlevel" => options.runlevel = true,
            "-d" | "--dead" => options.dead = true,
            "-l" | "--login" | "-p" | "--process" => {
                options.login_processes = true;
            }
            "-t" | "--time" => options.time_changes = true,

            "--utmp" => {
                options.utmp_file = Some(PathBuf::from(
                    args.next().ok_or("--utmp requires a filename")?
                ));
            }

            "-h" | "--help" => {
                print_help();
                process::exit(0);
            }

            "-V" | "--version" => {
                println!("who {}", VERSION);
                process::exit(0);
            }

            "am" | "i" => {}

            _ if arg.starts_with('-') => {
                return Err(format!("unsupported option: {}", arg));
            }

            _ => {
                options.utmp_file = Some(PathBuf::from(arg));
                positional_file = true;
            }
        }
    }

    Ok(options)
}

pub fn main() {
    let options = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("who: {}", e);
            eprintln!("Try 'who --help' for more information.");
            process::exit(2);
        }
    };

    let path = options.utmp_file.clone().or_else(find_utmp);

    let path = match path {
        Some(p) => p,
        None => {
            if options.count {
                println!("# users=0");
                return;
            }

            eprintln!("who: cannot find utmp file");
            process::exit(1);
        }
    };

    let records = match load_records(&path) {
        Ok(r) => r,
        Err(e) => {
            eprintln!("who: {}", e);
            process::exit(1);
        }
    };

    let users: Vec<&Record> = records
        .iter()
        .filter(|r| r.kind == USER_PROCESS)
        .collect();

    if options.count {
        for record in &users {
            print!("{} ", record.user);
        }

        println!();
        println!("# users={}", users.len());
        return;
    }

    if options.heading {
        print_header();
    }

    let default_mode = !options.boot
        && !options.runlevel
        && !options.dead
        && !options.login_processes
        && !options.time_changes;

    let mut printed = false;

    for record in &records {
        let include = match record.kind {
            USER_PROCESS => {
                default_mode || options.users || options.all
            }

            BOOT_TIME => options.boot || options.all,

            RUN_LVL => options.runlevel || options.all,

            DEAD_PROCESS => options.dead || options.all,

            INIT_PROCESS | LOGIN_PROCESS => {
                options.login_processes || options.all
            }

            NEW_TIME | OLD_TIME => {
                options.time_changes || options.all
            }

            _ => options.all,
        };

        if include {
            print_record(record, options.all);
            printed = true;
        }
    }

    if !printed && options.heading {
        // El fichero utmp existe, pero no contiene registros
        // que coincidan con los filtros solicitados.
    }
}
