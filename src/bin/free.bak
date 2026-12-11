use std::collections::HashMap;
use std::env;
use std::fs;
use std::process;
use std::thread;
use std::time::Duration;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy, PartialEq)]
enum Unit {
    Human,
    Bytes,
    Kibibytes,
    Mebibytes,
    Gibibytes,
    Tebibytes,
    Kilo,
    Mega,
    Giga,
    Tera,
}

struct Options {
    unit: Unit,
    wide: bool,
    total: bool,
    si: bool,
    seconds: Option<f64>,
    count: Option<usize>,
}

#[derive(Default)]
struct Memory {
    total: u64,
    used: u64,
    free: u64,
    shared: u64,
    buffers: u64,
    cache: u64,
    available: u64,
    swap_total: u64,
    swap_used: u64,
    swap_free: u64,
}

fn read_meminfo() -> Result<HashMap<String, u64>, String> {
    let content = fs::read_to_string("/proc/meminfo")
        .map_err(|e| format!("cannot read /proc/meminfo: {}", e))?;

    let mut values = HashMap::new();

    for line in content.lines() {
        let mut parts = line.split_whitespace();

        let key = match parts.next() {
            Some(k) => k.trim_end_matches(':'),
            None => continue,
        };

        let value = match parts.next().and_then(|v| v.parse::<u64>().ok()) {
            Some(v) => v,
            None => continue,
        };

        // Linux reports these values in KiB.
        values.insert(key.to_string(), value.saturating_mul(1024));
    }

    Ok(values)
}

fn get(values: &HashMap<String, u64>, key: &str) -> u64 {
    *values.get(key).unwrap_or(&0)
}

fn read_swap_total() -> u64 {
    let content = match fs::read_to_string("/proc/swaps") {
        Ok(c) => c,
        Err(_) => return 0,
    };

    let mut total = 0u64;

    for line in content.lines().skip(1) {
        let fields: Vec<&str> = line.split_whitespace().collect();

        if fields.len() >= 3 {
            if let Ok(kib) = fields[2].parse::<u64>() {
                total = total.saturating_add(kib.saturating_mul(1024));
            }
        }
    }

    total
}

fn read_memory() -> Result<Memory, String> {
    let values = read_meminfo()?;

    let total = get(&values, "MemTotal");
    let free = get(&values, "MemFree");

    let buffers = get(&values, "Buffers");
    let cached = get(&values, "Cached");
    let reclaimable = get(&values, "SReclaimable");
    let shmem = get(&values, "Shmem");

    let available = values
        .get("MemAvailable")
        .copied()
        .unwrap_or_else(|| {
            free.saturating_add(buffers)
                .saturating_add(cached)
                .saturating_add(reclaimable)
                .saturating_sub(shmem)
        });

    let cache = cached
        .saturating_add(reclaimable)
        .saturating_sub(shmem);

    let swap_total = get(&values, "SwapTotal");
    let swap_free = get(&values, "SwapFree");

    Ok(Memory {
        total,
        used: total.saturating_sub(available),
        free,
        shared: shmem,
        buffers,
        cache,
        available,
        swap_total,
        swap_used: swap_total.saturating_sub(swap_free),
        swap_free,
    })
}

fn divisor(options: &Options) -> f64 {
    match options.unit {
        Unit::Bytes => 1.0,
        Unit::Kibibytes => 1024.0,
        Unit::Mebibytes => 1024.0 * 1024.0,
        Unit::Gibibytes => 1024.0 * 1024.0 * 1024.0,
        Unit::Tebibytes => 1024.0 * 1024.0 * 1024.0 * 1024.0,
        Unit::Kilo => 1000.0,
        Unit::Mega => 1000.0 * 1000.0,
        Unit::Giga => 1000.0 * 1000.0 * 1000.0,
        Unit::Tera => 1000.0 * 1000.0 * 1000.0 * 1000.0,
        Unit::Human => {
            if options.si { 1000.0 } else { 1024.0 }
        }
    }
}

fn human_value(value: u64, si: bool) -> String {
    let base = if si { 1000.0 } else { 1024.0 };

    let units = if si {
        ["B", "kB", "MB", "GB", "TB", "PB", "EB"]
    } else {
        ["B", "KiB", "MiB", "GiB", "TiB", "PiB", "EiB"]
    };

    let mut number = value as f64;
    let mut index = 0usize;

    while number >= base && index < units.len() - 1 {
        number /= base;
        index += 1;
    }

    if index == 0 {
        format!("{:.0}{}", number, units[index])
    } else if number >= 100.0 {
        format!("{:.0}{}", number, units[index])
    } else if number >= 10.0 {
        format!("{:.1}{}", number, units[index])
    } else {
        format!("{:.2}{}", number, units[index])
    }
}

fn format_value(value: u64, options: &Options) -> String {
    if options.unit == Unit::Human {
        return human_value(value, options.si);
    }

    format!("{:.0}", value as f64 / divisor(options))
}

fn unit_label(options: &Options) -> &'static str {
    match options.unit {
        Unit::Human => "",
        Unit::Bytes => "bytes",
        Unit::Kibibytes => "KiB",
        Unit::Mebibytes => "MiB",
        Unit::Gibibytes => "GiB",
        Unit::Tebibytes => "TiB",
        Unit::Kilo => "kB",
        Unit::Mega => "MB",
        Unit::Giga => "GB",
        Unit::Tera => "TB",
    }
}

fn print_row(name: &str, values: &[u64], options: &Options) {
    print!("{:<12}", name);

    for value in values {
        print!("{:>12}", format_value(*value, options));
    }

    println!();
}

fn print_memory(memory: &Memory, options: &Options) {
    let label = unit_label(options);

    if !label.is_empty() {
        println!("             ({}):", label);
    }

    if options.wide {
        println!(
            "{:<12}{:>12}{:>12}{:>12}{:>12}{:>12}{:>12}",
            "",
            "total",
            "used",
            "free",
            "shared",
            "buffers",
            "cache"
        );

        print_row(
            "Mem:",
            &[
                memory.total,
                memory.used,
                memory.free,
                memory.shared,
                memory.buffers,
                memory.cache,
            ],
            options,
        );
    } else {
        println!(
            "{:<12}{:>12}{:>12}{:>12}{:>12}{:>12}{:>12}",
            "",
            "total",
            "used",
            "free",
            "shared",
            "buff/cache",
            "available"
        );

        print_row(
            "Mem:",
            &[
                memory.total,
                memory.used,
                memory.free,
                memory.shared,
                memory.buffers.saturating_add(memory.cache),
                memory.available,
            ],
            options,
        );
    }

    print_row(
        "Swap:",
        &[
            memory.swap_total,
            memory.swap_used,
            memory.swap_free,
        ],
        options,
    );

    if options.total {
        println!();

        print_row(
            "Total:",
            &[
                memory.total.saturating_add(memory.swap_total),
                memory.used.saturating_add(memory.swap_used),
                memory.free.saturating_add(memory.swap_free),
            ],
            options,
        );
    }
}

fn print_help() {
    println!(
        "free {}

Usage: free [OPTION...]

Display amount of free and used memory in the system.

Options:
  -b, --bytes       Display output in bytes
  -k, --kibi        Display output in kibibytes (default)
  -m, --mebi        Display output in mebibytes
  -g, --gibi        Display output in gibibytes
      --tebi        Display output in tebibytes
      --kilo        Display output in kilobytes
      --mega        Display output in megabytes
      --giga        Display output in gigabytes
      --tera        Display output in terabytes
  -h, --human       Human-readable output
      --si          Use powers of 1000 instead of 1024
  -w, --wide        Wide output
  -t, --total       Show total memory and swap
  -s, --seconds N   Repeat every N seconds
  -c, --count N     Repeat N times
  -V, --version     Display version
      --help        Display this help",
        VERSION
    );
}

fn parse_positive_f64(value: &str, name: &str) -> Result<f64, String> {
    let number = value
        .parse::<f64>()
        .map_err(|_| format!("invalid {}: {}", name, value))?;

    if !number.is_finite() || number <= 0.0 {
        return Err(format!("{} must be greater than zero", name));
    }

    Ok(number)
}

fn parse_args() -> Result<Options, String> {
    let mut options = Options {
        unit: Unit::Kibibytes,
        wide: false,
        total: false,
        si: false,
        seconds: None,
        count: None,
    };

    let mut args = env::args().skip(1);

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-b" | "--bytes" => options.unit = Unit::Bytes,
            "-k" | "--kibi" => options.unit = Unit::Kibibytes,
            "-m" | "--mebi" => options.unit = Unit::Mebibytes,
            "-g" | "--gibi" => options.unit = Unit::Gibibytes,
            "--tebi" => options.unit = Unit::Tebibytes,

            "--kilo" => options.unit = Unit::Kilo,
            "--mega" => options.unit = Unit::Mega,
            "--giga" => options.unit = Unit::Giga,
            "--tera" => options.unit = Unit::Tera,

            "-h" | "--human" => options.unit = Unit::Human,
            "--si" => options.si = true,
            "-w" | "--wide" => options.wide = true,
            "-t" | "--total" => options.total = true,

            "-s" | "--seconds" => {
                let value = args.next()
                    .ok_or("--seconds requires a number")?;

                options.seconds = Some(
                    parse_positive_f64(&value, "interval")?
                );
            }

            "-c" | "--count" => {
                let value = args.next()
                    .ok_or("--count requires a number")?;

                let count = value.parse::<usize>()
                    .map_err(|_| format!("invalid count: {}", value))?;

                if count == 0 {
                    return Err("count must be greater than zero".into());
                }

                options.count = Some(count);
            }

            "-V" | "--version" => {
                println!("free {}", VERSION);
                process::exit(0);
            }

            "--help" => {
                print_help();
                process::exit(0);
            }

            _ if arg.starts_with("--seconds=") => {
                let value = &arg["--seconds=".len()..];

                options.seconds = Some(
                    parse_positive_f64(value, "interval")?
                );
            }

            _ if arg.starts_with("--count=") => {
                let value = &arg["--count=".len()..];

                let count = value.parse::<usize>()
                    .map_err(|_| format!("invalid count: {}", value))?;

                if count == 0 {
                    return Err("count must be greater than zero".into());
                }

                options.count = Some(count);
            }

            _ if arg.starts_with('-') => {
                return Err(format!("unsupported option: {}", arg));
            }

            _ => {
                return Err(format!("unexpected argument: {}", arg));
            }
        }
    }

    Ok(options)
}

pub fn main() {
    let options = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("free: {}", e);
            eprintln!("Try 'free --help' for more information.");
            process::exit(2);
        }
    };

    // -c without -s defaults to one second.
    // -s without -c repeats indefinitely.
    let interval = options.seconds.unwrap_or(
        if options.count.is_some() { 1.0 } else { 0.0 }
    );

    let count = options.count.unwrap_or(
        if options.seconds.is_some() {
            usize::MAX
        } else {
            1
        }
    );

    for iteration in 0..count {
        let memory = match read_memory() {
            Ok(m) => m,
            Err(e) => {
                eprintln!("free: {}", e);
                process::exit(1);
            }
        };

        if iteration > 0 {
            println!();
        }

        print_memory(&memory, &options);

        if iteration + 1 < count && interval > 0.0 {
            thread::sleep(Duration::from_secs_f64(interval));
        }
    }
}
