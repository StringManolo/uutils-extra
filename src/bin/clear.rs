use std::io::{self, Write};

const VERSION: &str = env!("CARGO_PKG_VERSION");

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let mut args = std::env::args().skip(1);
    let mut keep_scrollback = false;

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "-h" | "--help" => {
                println!("clear {}\nUsage: clear [-T TERM] [-V] [-x]", VERSION);
                println!("  -T TERM  accepted for compatibility (the terminal type is not consulted)");
                println!("  -x       do not try to clear the scrollback");
                println!("  -V       print version information and exit");
                return;
            }
            "-V" | "--version" => {
                println!("clear {}", VERSION);
                return;
            }
            "-x" => keep_scrollback = true,
            "-T" => {
                // the terminal name is the next argument
                if args.next().is_none() {
                    eprintln!("clear: option requires an argument -- 'T'");
                    std::process::exit(2);
                }
            }
            s if s.starts_with("-T") && s.len() > 2 => {}
            _ => {
                eprintln!("clear: unsupported option: {}", arg);
                std::process::exit(2);
            }
        }
    }

    // -x keeps the scrollback buffer: home the cursor and erase the visible screen only.
    if keep_scrollback {
        print!("\x1b[H\x1b[2J");
    } else {
        print!("\x1bc");
    }

    if let Err(e) = io::stdout().flush() {
        eprintln!("clear: {}", e);
        std::process::exit(1);
    }
}
