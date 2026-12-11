// getconf - query system configuration variables (POSIX / GNU compatible subset).
//
// Variables are resolved through sysconf(3), pathconf(3) or compile-time limits taken from the
// libc types of the build target, so nothing here depends on a particular architecture or libc.

use std::env;
use std::ffi::CString;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone, Copy)]
enum Kind {
    Sc(i32),
    Pc(i32),
    Num(i128),
    Str(&'static str),
}

use Kind::*;

#[cfg(any(target_os = "linux", target_os = "android"))]
fn table() -> Vec<(&'static str, Kind)> {
    let long_bit = (std::mem::size_of::<libc::c_long>() * 8) as i128;
    let ptr_bits = (std::mem::size_of::<usize>() * 8) as i128;
    let t: Vec<(&'static str, Kind)> = vec![
        // sysconf: system limits
        ("ARG_MAX", Sc(libc::_SC_ARG_MAX)),
        ("CHILD_MAX", Sc(libc::_SC_CHILD_MAX)),
        ("CLK_TCK", Sc(libc::_SC_CLK_TCK)),
        ("NGROUPS_MAX", Sc(libc::_SC_NGROUPS_MAX)),
        ("OPEN_MAX", Sc(libc::_SC_OPEN_MAX)),
        ("STREAM_MAX", Sc(libc::_SC_STREAM_MAX)),
        ("TZNAME_MAX", Sc(libc::_SC_TZNAME_MAX)),
        ("PAGESIZE", Sc(libc::_SC_PAGESIZE)),
        ("PAGE_SIZE", Sc(libc::_SC_PAGESIZE)),
        ("LINE_MAX", Sc(libc::_SC_LINE_MAX)),
        ("HOST_NAME_MAX", Sc(libc::_SC_HOST_NAME_MAX)),
        ("LOGIN_NAME_MAX", Sc(libc::_SC_LOGIN_NAME_MAX)),
        ("TTY_NAME_MAX", Sc(libc::_SC_TTY_NAME_MAX)),
        ("SYMLOOP_MAX", Sc(libc::_SC_SYMLOOP_MAX)),
        ("IOV_MAX", Sc(libc::_SC_IOV_MAX)),
        ("RE_DUP_MAX", Sc(libc::_SC_RE_DUP_MAX)),
        ("BC_BASE_MAX", Sc(libc::_SC_BC_BASE_MAX)),
        ("EXPR_NEST_MAX", Sc(libc::_SC_EXPR_NEST_MAX)),
        ("ATEXIT_MAX", Sc(libc::_SC_ATEXIT_MAX)),
        ("AIO_MAX", Sc(libc::_SC_AIO_MAX)),
        ("MQ_OPEN_MAX", Sc(libc::_SC_MQ_OPEN_MAX)),
        ("RTSIG_MAX", Sc(libc::_SC_RTSIG_MAX)),
        ("SEM_NSEMS_MAX", Sc(libc::_SC_SEM_NSEMS_MAX)),
        ("SIGQUEUE_MAX", Sc(libc::_SC_SIGQUEUE_MAX)),
        ("TIMER_MAX", Sc(libc::_SC_TIMER_MAX)),
        ("DELAYTIMER_MAX", Sc(libc::_SC_DELAYTIMER_MAX)),
        ("GETPW_R_SIZE_MAX", Sc(libc::_SC_GETPW_R_SIZE_MAX)),
        ("GETGR_R_SIZE_MAX", Sc(libc::_SC_GETGR_R_SIZE_MAX)),
        ("PTHREAD_STACK_MIN", Sc(libc::_SC_THREAD_STACK_MIN)),
        ("PTHREAD_THREADS_MAX", Sc(libc::_SC_THREAD_THREADS_MAX)),
        ("PTHREAD_KEYS_MAX", Sc(libc::_SC_THREAD_KEYS_MAX)),
        ("_NPROCESSORS_CONF", Sc(libc::_SC_NPROCESSORS_CONF)),
        ("_NPROCESSORS_ONLN", Sc(libc::_SC_NPROCESSORS_ONLN)),
        ("NPROCESSORS_CONF", Sc(libc::_SC_NPROCESSORS_CONF)),
        ("NPROCESSORS_ONLN", Sc(libc::_SC_NPROCESSORS_ONLN)),
        ("_PHYS_PAGES", Sc(libc::_SC_PHYS_PAGES)),
        ("_AVPHYS_PAGES", Sc(libc::_SC_AVPHYS_PAGES)),
        // POSIX version macros
        ("_POSIX_VERSION", Sc(libc::_SC_VERSION)),
        ("_POSIX2_VERSION", Sc(libc::_SC_2_VERSION)),
        ("_XOPEN_VERSION", Sc(libc::_SC_XOPEN_VERSION)),
        ("_POSIX_SAVED_IDS", Sc(libc::_SC_SAVED_IDS)),
        ("_POSIX_JOB_CONTROL", Sc(libc::_SC_JOB_CONTROL)),
        ("_POSIX_MONOTONIC_CLOCK", Sc(libc::_SC_MONOTONIC_CLOCK)),
        // pathconf
        ("LINK_MAX", Pc(libc::_PC_LINK_MAX)),
        ("MAX_CANON", Pc(libc::_PC_MAX_CANON)),
        ("MAX_INPUT", Pc(libc::_PC_MAX_INPUT)),
        ("NAME_MAX", Pc(libc::_PC_NAME_MAX)),
        ("PATH_MAX", Pc(libc::_PC_PATH_MAX)),
        ("PIPE_BUF", Pc(libc::_PC_PIPE_BUF)),
        ("_POSIX_CHOWN_RESTRICTED", Pc(libc::_PC_CHOWN_RESTRICTED)),
        ("_POSIX_NO_TRUNC", Pc(libc::_PC_NO_TRUNC)),
        ("_POSIX_VDISABLE", Pc(libc::_PC_VDISABLE)),
        ("SYMLINK_MAX", Pc(libc::_PC_SYMLINK_MAX)),
        ("POSIX2_SYMLINKS", Pc(libc::_PC_2_SYMLINKS)),

        #[cfg(not(target_os = "android"))]
        ("FILESIZEBITS", Pc(libc::_PC_FILESIZEBITS)),

        // compile-time limits (from the target's own C types)
        ("CHAR_BIT", Num(8)),
        ("CHAR_MIN", Num(libc::c_char::MIN as i128)),
        ("CHAR_MAX", Num(libc::c_char::MAX as i128)),
        ("SCHAR_MIN", Num(i8::MIN as i128)),
        ("SCHAR_MAX", Num(i8::MAX as i128)),
        ("UCHAR_MAX", Num(u8::MAX as i128)),
        ("SHRT_MIN", Num(i16::MIN as i128)),
        ("SHRT_MAX", Num(i16::MAX as i128)),
        ("USHRT_MAX", Num(u16::MAX as i128)),
        ("INT_MIN", Num(libc::c_int::MIN as i128)),
        ("INT_MAX", Num(libc::c_int::MAX as i128)),
        ("UINT_MAX", Num(libc::c_uint::MAX as i128)),
        ("LONG_MIN", Num(libc::c_long::MIN as i128)),
        ("LONG_MAX", Num(libc::c_long::MAX as i128)),
        ("ULONG_MAX", Num(libc::c_ulong::MAX as i128)),
        ("LLONG_MIN", Num(i64::MIN as i128)),
        ("LLONG_MAX", Num(i64::MAX as i128)),
        ("ULLONG_MAX", Num(u64::MAX as i128)),
        ("SSIZE_MAX", Num(isize::MAX as i128)),
        ("SIZE_MAX", Num(usize::MAX as i128)),
        ("WORD_BIT", Num(32)),
        ("LONG_BIT", Num(long_bit)),
        ("INT_BIT", Num(32)),
        ("PTRDIFF_BIT", Num(ptr_bits)),
        ("_POSIX_ARG_MAX", Num(4096)),
        ("_POSIX_CHILD_MAX", Num(25)),
        ("_POSIX_LINK_MAX", Num(8)),
        ("_POSIX_MAX_CANON", Num(255)),
        ("_POSIX_MAX_INPUT", Num(255)),
        ("_POSIX_NAME_MAX", Num(14)),
        ("_POSIX_NGROUPS_MAX", Num(8)),
        ("_POSIX_OPEN_MAX", Num(20)),
        ("_POSIX_PATH_MAX", Num(256)),
        ("_POSIX_PIPE_BUF", Num(512)),
        ("_POSIX_SSIZE_MAX", Num(32767)),
        ("_POSIX_STREAM_MAX", Num(8)),
        ("_POSIX_TZNAME_MAX", Num(6)),
        ("POSIX_ARG_MAX", Num(4096)),
        ("POSIX_CHILD_MAX", Num(25)),
        ("POSIX_LINK_MAX", Num(8)),
        ("POSIX_NAME_MAX", Num(14)),
        ("POSIX_OPEN_MAX", Num(20)),
        ("POSIX_PATH_MAX", Num(256)),
        ("POSIX_PIPE_BUF", Num(512)),
        // strings
        ("PATH", Str("/bin:/usr/bin")),
        ("CS_PATH", Str("/bin:/usr/bin")),
    ];
    t
}

#[cfg(not(any(target_os = "linux", target_os = "android")))]
fn table() -> Vec<(&'static str, Kind)> {
    vec![("CHAR_BIT", Num(8)), ("PATH", Str("/bin:/usr/bin"))]
}

fn is_path_var(k: &Kind) -> bool {
    matches!(k, Pc(_))
}

fn lookup(name: &str) -> Option<(&'static str, Kind)> {
    let t = table();
    let strip = |n: &str| n.strip_prefix("_SC_").or_else(|| n.strip_prefix("_PC_")).unwrap_or(n).to_string();
    let want = strip(name);
    t.into_iter().find(|(n, _)| *n == want || n.trim_start_matches('_') == want.trim_start_matches('_'))
}

fn value(k: Kind, path: Option<&str>) -> Option<String> {
    match k {
        Sc(c) => {
            let v = unsafe { libc::sysconf(c) };
            if v < 0 {
                None
            } else {
                Some(v.to_string())
            }
        }
        Pc(c) => {
            let p = CString::new(path.unwrap_or("/")).ok()?;
            let v = unsafe { libc::pathconf(p.as_ptr(), c) };
            if v < 0 {
                None
            } else {
                Some(v.to_string())
            }
        }
        Num(n) => Some(n.to_string()),
        Str(s) => Some(s.to_string()),
    }
}

fn usage() -> ! {
    eprintln!("Usage: getconf [-v specification] variable_name [pathname]");
    eprintln!("       getconf -a [pathname]");
    std::process::exit(2);
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let mut args: Vec<String> = env::args().skip(1).collect();
    let mut all = false;
    while let Some(a) = args.first().cloned() {
        match a.as_str() {
            "-h" | "--help" => {
                println!("getconf {}", VERSION);
                println!("Usage: getconf [-v specification] variable_name [pathname]");
                println!("       getconf -a [pathname]");
                println!("Query system configuration values.");
                println!();
                println!("  -a, --all      print all configuration variables (with PATHNAME, path variables too)");
                println!("  -v SPEC        accepted for compatibility (the programming environment is ignored)");
                println!("  -h, --help     display this help and exit");
                println!("  -V, --version  output version information and exit");
                return;
            }
            "-V" | "--version" => {
                println!("getconf {}", VERSION);
                return;
            }
            "-a" | "--all" => {
                all = true;
                args.remove(0);
            }
            "-v" => {
                if args.len() < 2 {
                    usage();
                }
                args.drain(..2);
            }
            s if s.starts_with("-v") && s.len() > 2 => {
                args.remove(0);
            }
            "--" => {
                args.remove(0);
                break;
            }
            s if s.starts_with('-') && s.len() > 1 => {
                eprintln!("getconf: unrecognized option '{}'", s);
                usage();
            }
            _ => break,
        }
    }
    if all {
        if args.len() > 1 {
            usage();
        }
        let path = args.first().map(|s| s.as_str());
        for (name, k) in table() {
            if is_path_var(&k) && path.is_none() {
                continue;
            }
            let v = value(k, path).unwrap_or_else(|| "undefined".into());
            println!("{:<28}{}", name, v);
        }
        return;
    }
    if args.is_empty() || args.len() > 2 {
        usage();
    }
    let name = &args[0];
    let Some((_, kind)) = lookup(name) else {
        eprintln!("getconf: Unrecognized variable `{}'", name);
        std::process::exit(1);
    };
    match (is_path_var(&kind), args.get(1)) {
        (true, None) => {
            eprintln!("getconf: Missing argument");
            usage();
        }
        (false, Some(_)) if !matches!(kind, Pc(_)) => {
            eprintln!("getconf: Extraneous argument");
            usage();
        }
        _ => {}
    }
    match value(kind, args.get(1).map(|s| s.as_str())) {
        Some(v) => println!("{}", v),
        None => println!("undefined"),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn lookups() {
        assert!(lookup("PAGESIZE").is_some());
        assert!(lookup("_SC_PAGESIZE").is_some());
        assert!(lookup("NPROCESSORS_ONLN").is_some());
        assert!(lookup("NOPE").is_none());
        assert_eq!(value(Num(8), None), Some("8".into()));
    }
}
