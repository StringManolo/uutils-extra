use std::env;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command as ProcessCommand;

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[cfg(windows)]
fn extensions() -> Vec<OsString> {
    env::var_os("PATHEXT")
        .unwrap_or_else(|| OsString::from(".COM;.EXE;.BAT;.CMD"))
        .to_string_lossy()
        .split(';')
        .filter(|s| !s.is_empty())
        .map(OsString::from)
        .collect()
}

#[cfg(windows)]
fn candidates(path: &Path) -> Vec<PathBuf> {
    if path.extension().is_some() {
        return vec![path.to_path_buf()];
    }

    let mut result = vec![path.to_path_buf()];

    for ext in extensions() {
        let mut candidate = path.to_path_buf();
        candidate.set_extension(ext.to_string_lossy().trim_start_matches('.'));
        result.push(candidate);
    }

    result
}

#[cfg(not(windows))]
fn candidates(path: &Path) -> Vec<PathBuf> {
    vec![path.to_path_buf()]
}

fn executable(path: &Path) -> bool {
    let metadata = match std::fs::metadata(path) {
        Ok(m) => m,
        Err(_) => return false,
    };

    if !metadata.is_file() {
        return false;
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        metadata.permissions().mode() & 0o111 != 0
    }

    #[cfg(windows)]
    {
        true
    }

    #[cfg(not(any(unix, windows)))]
    {
        true
    }
}

fn has_path_separator(name: &OsStr) -> bool {
    let name = name.to_string_lossy();

    #[cfg(windows)]
    {
        name.contains('/') || name.contains('\\')
    }

    #[cfg(not(windows))]
    {
        name.contains('/')
    }
}

fn default_path() -> OsString {
    #[cfg(unix)]
    {
        env::join_paths(["/bin", "/usr/bin", "/usr/sbin", "/sbin"])
            .unwrap_or_default()
    }

    #[cfg(windows)]
    {
        env::var_os("PATH").unwrap_or_default()
    }
}

fn find_program(name: &OsStr, use_default_path: bool) -> Option<PathBuf> {
    let path = PathBuf::from(name);

    // Explicit paths: ./program, /usr/bin/program, etc.
    if has_path_separator(name) {
        return candidates(&path)
            .into_iter()
            .find(|candidate| executable(candidate));
    }

    let path_value = if use_default_path {
        default_path()
    } else {
        env::var_os("PATH")?
    };

    for directory in env::split_paths(&path_value) {
        for candidate in candidates(&directory.join(&path)) {
            if executable(&candidate) {
                return Some(candidate);
            }
        }
    }

    None
}

fn help() {
    println!(
        "command {}\n\
         Execute a command or display information about it.\n\
         \n\
         Usage: command [-p] COMMAND [ARG...]\n\
                command -v COMMAND\n\
                command -V COMMAND\n\
         \n\
         Options:\n\
           -p          Use a default PATH\n\
           -v          Print command path\n\
           -V          Describe command\n\
           -h, --help  Display this help\n\
           --version   Display version information",
        VERSION
    );
}

fn run() -> u8 {
    let mut args = env::args_os().skip(1).peekable();

    let mut mode = 'x';
    let mut use_default_path = false;
    let mut names: Vec<OsString> = Vec::new();

    // options (clusters such as -pv are accepted), then the command name(s)
    while let Some(arg) = args.peek().cloned() {
        let text = arg.to_string_lossy().into_owned();
        if text == "--" {
            args.next();
            break;
        }
        if text == "--help" || text == "-h" {
            help();
            return 0;
        }
        if text == "--version" {
            println!("command {}", VERSION);
            return 0;
        }
        if !text.starts_with('-') || text == "-" {
            break;
        }
        args.next();
        for c in text[1..].chars() {
            match c {
                'p' => use_default_path = true,
                'v' => mode = 'v',
                'V' => mode = 'V',
                _ => {
                    eprintln!("command: unknown option: -{}", c);
                    return (2) as u8;
                }
            }
        }
    }
    names.extend(args.by_ref().take(if mode == 'x' { 1 } else { usize::MAX }));

    if names.is_empty() {
        eprintln!("command: missing command");
        return (2) as u8;
    }

    if mode == 'v' || mode == 'V' {
        // like bash, every name is looked up; the status is 1 if any is missing
        let mut status = 0;
        for program in &names {
            match find_program(program, use_default_path) {
                Some(path) => {
                    if mode == 'v' {
                        println!("{}", path.display());
                    } else {
                        println!("{} is {}", program.to_string_lossy(), path.display());
                    }
                }
                None => {
                    if mode == 'V' {
                        eprintln!("command: {}: not found", program.to_string_lossy());
                    }
                    status = 1;
                }
            }
        }
        return (status) as u8;
    }

    let program = names.remove(0);
    let path = match find_program(&program, use_default_path) {
        Some(p) => p,
        None => {
            eprintln!("command: {}: not found", program.to_string_lossy());
            return (127) as u8;
        }
    };

    match ProcessCommand::new(path).args(args).status() {
        Ok(status) => {
            use std::os::unix::process::ExitStatusExt;
            let code = status.code().unwrap_or_else(|| 128 + status.signal().unwrap_or(0));
            (code.clamp(0, 255) as u8) as u8
        }
        Err(error) => {
            eprintln!("command: {}", error);
            (126) as u8
        }
    }
}

/// Exits with the status explicitly, so the code survives when this file is included as a
/// module of the multicall binary (whose dispatcher ignores a returned ExitCode).
pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    std::process::exit(run() as i32);
}
