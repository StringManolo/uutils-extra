// free - display amount of free and used memory (procps-ng compatible output).

use std::collections::HashMap;
use std::env;
use std::fs;
use std::process;
use std::thread;
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Default, // KiB
    Human,
    Bytes,
    Kilo,
    Mega,
    Giga,
    Tera,
    Peta,
    Kibi,
    Mebi,
    Gibi,
    Tebi,
    Pebi,
}

struct Options {
    unit: Unit,
    si: bool,
    wide: bool,
    total: bool,
    lohi: bool,
    line: bool,
    committed: bool,
    seconds: Option<f64>,
    count: Option<u64>,
}

#[derive(Default)]
struct Memory {
    total: u64,
    used: u64,
    free: u64,
    shared: u64,
    buffers: u64,
    cache: u64, // Cached + SReclaimable
    available: u64,
    low_total: u64,
    low_free: u64,
    high_total: u64,
    high_free: u64,
    swap_total: u64,
    swap_used: u64,
    swap_free: u64,
    commit_limit: u64,
    committed: u64,
}

fn die(msg: &str) -> ! {
    eprintln!("free: {}", msg);
    process::exit(1);
}

fn usage_error(msg: &str) -> ! {
    eprintln!("free: {}", msg);
    eprintln!("Try 'free --help' for more information.");
    process::exit(1);
}

fn read_memory() -> Memory {
    let content = fs::read_to_string("/proc/meminfo").unwrap_or_else(|e| die(&format!("can't read /proc/meminfo: {}", e)));
    let mut v: HashMap<&str, u64> = HashMap::new();
    for line in content.lines() {
        let mut parts = line.split_whitespace();
        if let (Some(k), Some(n)) = (parts.next(), parts.next()) {
            if let Ok(n) = n.parse::<u64>() {
                let mult = if parts.next() == Some("kB") { 1024 } else { 1 };
                v.insert(k.trim_end_matches(':'), n.saturating_mul(mult));
            }
        }
    }
    let g = |k: &str| v.get(k).copied().unwrap_or(0);
    let mut m = Memory {
        total: g("MemTotal"),
        free: g("MemFree"),
        shared: g("Shmem"),
        buffers: g("Buffers"),
        cache: g("Cached") + g("SReclaimable"),
        available: 0,
        swap_total: g("SwapTotal"),
        swap_free: g("SwapFree"),
        commit_limit: g("CommitLimit"),
        committed: g("Committed_AS"),
        ..Default::default()
    };
    m.available = match v.get("MemAvailable") {
        Some(a) => (*a).min(m.total),
        None => m.free + m.buffers + m.cache, // kernels before 3.14
    };
    m.used = m.total.saturating_sub(m.available);
    m.swap_used = m.swap_total.saturating_sub(m.swap_free);
    m.low_total = if v.contains_key("LowTotal") { g("LowTotal") } else { m.total };
    m.low_free = if v.contains_key("LowFree") { g("LowFree") } else { m.free };
    m.high_total = g("HighTotal");
    m.high_free = g("HighFree");
    m
}

fn divisor(o: &Options) -> u64 {
    match o.unit {
        Unit::Default | Unit::Kibi => 1 << 10,
        Unit::Bytes => 1,
        Unit::Kilo => 1000,
        Unit::Mega => 1000 * 1000,
        Unit::Giga => 1000 * 1000 * 1000,
        Unit::Tera => 1000u64.pow(4),
        Unit::Peta => 1000u64.pow(5),
        Unit::Mebi => 1 << 20,
        Unit::Gibi => 1 << 30,
        Unit::Tebi => 1 << 40,
        Unit::Pebi => 1 << 50,
        Unit::Human => 1,
    }
}

fn human(value: u64, si: bool) -> String {
    let base: f64 = if si { 1000.0 } else { 1024.0 };
    let suffix: [&str; 7] = if si {
        ["B", "k", "M", "G", "T", "P", "E"]
    } else {
        ["B", "Ki", "Mi", "Gi", "Ti", "Pi", "Ei"]
    };
    let mut n = value as f64;
    let mut i = 0;
    while n >= base && i < suffix.len() - 1 {
        n /= base;
        i += 1;
    }
    if i > 0 && n < 10.0 {
        format!("{:.1}{}", n, suffix[i])
    } else {
        format!("{:.0}{}", n, suffix[i])
    }
}

fn fmt(value: u64, o: &Options) -> String {
    if o.unit == Unit::Human {
        human(value, o.si)
    } else {
        (value / divisor(o)).to_string()
    }
}

fn row(label: &str, vals: &[u64], o: &Options) {
    let mut s = format!("{:<7}", label);
    for (i, v) in vals.iter().enumerate() {
        let w = if i == 0 { 13 } else { 12 };
        s.push_str(&format!("{:>w$}", fmt(*v, o), w = w));
    }
    println!("{}", s);
}

fn print_memory(m: &Memory, o: &Options) {
    if o.line {
        println!(
            "SwapUse {:>11} CachUse {:>11}  MemUse {:>11} MemFree {:>11} ",
            fmt(m.swap_used, o),
            fmt(m.buffers + m.cache, o),
            fmt(m.used, o),
            fmt(m.free, o)
        );
        return;
    }
    let heads: &[&str] = if o.wide {
        &["total", "used", "free", "shared", "buffers", "cache", "available"]
    } else {
        &["total", "used", "free", "shared", "buff/cache", "available"]
    };
    let mut h = format!("{:<7}", "");
    for (i, t) in heads.iter().enumerate() {
        h.push_str(&format!("{:>w$}", t, w = if i == 0 { 13 } else { 12 }));
    }
    println!("{}", h);
    if o.wide {
        row("Mem:", &[m.total, m.used, m.free, m.shared, m.buffers, m.cache, m.available], o);
    } else {
        row("Mem:", &[m.total, m.used, m.free, m.shared, m.buffers + m.cache, m.available], o);
    }
    if o.lohi {
        row("Low:", &[m.low_total, m.low_total.saturating_sub(m.low_free), m.low_free], o);
        row("High:", &[m.high_total, m.high_total.saturating_sub(m.high_free), m.high_free], o);
    }
    row("Swap:", &[m.swap_total, m.swap_used, m.swap_free], o);
    if o.total {
        row("Total:", &[m.total + m.swap_total, m.used + m.swap_used, m.free + m.swap_free], o);
    }
    if o.committed {
        row("Comm:", &[m.commit_limit, m.committed, m.commit_limit.saturating_sub(m.committed)], o);
    }
}

fn print_help() {
    println!(
        "
Usage:
 free [options]

Options:
 -b, --bytes         show output in bytes
     --kilo          show output in kilobytes
     --mega          show output in megabytes
     --giga          show output in gigabytes
     --tera          show output in terabytes
     --peta          show output in petabytes
 -k, --kibi          show output in kibibytes
 -m, --mebi          show output in mebibytes
 -g, --gibi          show output in gibibytes
     --tebi          show output in tebibytes
     --pebi          show output in pebibytes
 -h, --human         show human-readable output
     --si            use powers of 1000 not 1024
 -l, --lohi          show detailed low and high memory statistics
 -L, --line          show output on a single line
 -t, --total         show total for RAM + swap
 -v, --committed     show committed memory and commit limit
 -s N, --seconds N   repeat printing every N seconds
 -c N, --count N     repeat printing N times, then exit
 -w, --wide          wide output

     --help     display this help and exit
 -V, --version  output version information and exit

For more details see free(1)."
    );
}

fn parse_args() -> Options {
    let mut o = Options {
        unit: Unit::Default,
        si: false,
        wide: false,
        total: false,
        lohi: false,
        line: false,
        committed: false,
        seconds: None,
        count: None,
    };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut unit_set = false;
    let mut set_unit = |o: &mut Options, u: Unit| {
        if unit_set && o.unit != u {
            die("Multiple unit options don't make sense.");
        }
        unit_set = true;
        o.unit = u;
    };
    let secs = |v: &str| -> f64 {
        match v.parse::<f64>() {
            Ok(n) if n.is_finite() && n > 0.0 => n,
            _ => die(&format!("seconds argument `{}' failed", v)),
        }
    };
    let cnt = |v: &str| -> u64 {
        match v.parse::<u64>() {
            Ok(n) => n,
            Err(_) => die(&format!("failed to parse count argument: '{}'", v)),
        }
    };
    let mut i = 0;
    while i < args.len() {
        let a = &args[i];
        i += 1;
        if let Some(long) = a.strip_prefix("--") {
            let (name, val) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            let take = |i: &mut usize| -> String {
                match &val {
                    Some(v) => v.clone(),
                    None => {
                        *i += 1;
                        args.get(*i - 1).cloned().unwrap_or_else(|| usage_error(&format!("option '--{}' requires an argument", name)))
                    }
                }
            };
            match name {
                "bytes" => set_unit(&mut o, Unit::Bytes),
                "kilo" => set_unit(&mut o, Unit::Kilo),
                "mega" => set_unit(&mut o, Unit::Mega),
                "giga" => set_unit(&mut o, Unit::Giga),
                "tera" => set_unit(&mut o, Unit::Tera),
                "peta" => set_unit(&mut o, Unit::Peta),
                "kibi" => set_unit(&mut o, Unit::Kibi),
                "mebi" => set_unit(&mut o, Unit::Mebi),
                "gibi" => set_unit(&mut o, Unit::Gibi),
                "tebi" => set_unit(&mut o, Unit::Tebi),
                "pebi" => set_unit(&mut o, Unit::Pebi),
                "human" => set_unit(&mut o, Unit::Human),
                "si" => o.si = true,
                "lohi" => o.lohi = true,
                "line" => o.line = true,
                "total" => o.total = true,
                "committed" => o.committed = true,
                "wide" => o.wide = true,
                "seconds" => o.seconds = Some(secs(&take(&mut i))),
                "count" => o.count = Some(cnt(&take(&mut i))),
                "help" => {
                    print_help();
                    process::exit(0);
                }
                "version" => {
                    println!("free (uutils-extra) {}", VERSION);
                    process::exit(0);
                }
                _ => usage_error(&format!("unrecognized option '--{}'", name)),
            }
            continue;
        }
        if a.starts_with('-') && a.len() > 1 {
            let chars: Vec<char> = a[1..].chars().collect();
            let mut j = 0;
            while j < chars.len() {
                let c = chars[j];
                j += 1;
                match c {
                    'b' => set_unit(&mut o, Unit::Bytes),
                    'k' => set_unit(&mut o, Unit::Kibi),
                    'm' => set_unit(&mut o, Unit::Mebi),
                    'g' => set_unit(&mut o, Unit::Gibi),
                    'h' => set_unit(&mut o, Unit::Human),
                    'l' => o.lohi = true,
                    'L' => o.line = true,
                    't' => o.total = true,
                    'v' => o.committed = true,
                    'w' => o.wide = true,
                    'V' => {
                        println!("free (uutils-extra) {}", VERSION);
                        process::exit(0);
                    }
                    's' | 'c' => {
                        let rest: String = chars[j..].iter().collect();
                        j = chars.len();
                        let v = if !rest.is_empty() {
                            rest
                        } else {
                            i += 1;
                            args.get(i - 1).cloned().unwrap_or_else(|| usage_error(&format!("option requires an argument -- '{}'", c)))
                        };
                        if c == 's' {
                            o.seconds = Some(secs(&v));
                        } else {
                            o.count = Some(cnt(&v));
                        }
                    }
                    _ => usage_error(&format!("invalid option -- '{}'", c)),
                }
            }
            continue;
        }
        usage_error(&format!("unrecognized argument '{}'", a));
    }
    o
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let o = parse_args();
    let delay = Duration::from_secs_f64(o.seconds.unwrap_or(1.0));
    let repeat = o.seconds.is_some() || o.count.is_some();
    let mut n: u64 = 0;
    loop {
        print_memory(&read_memory(), &o);
        n += 1;
        if !repeat || o.count.map(|c| n >= c).unwrap_or(false) {
            break;
        }
        println!();
        thread::sleep(delay);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn human_formatting() {
        assert_eq!(human(0, false), "0B");
        assert_eq!(human(3_500_000_000, false), "3.3Gi");
        assert_eq!(human(333 * 1024 * 1024, false), "333Mi");
        assert_eq!(human(4_190_000_000, true), "4.2G");
        assert_eq!(human(1000 * 1024 * 1024, false), "1000Mi");
    }
}
