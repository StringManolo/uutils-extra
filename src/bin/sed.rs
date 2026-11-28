
use regex::{Regex, RegexBuilder};
use std::env;
use std::fs;
use std::io::{self, Read};

const VERSION: &str = env!("CARGO_PKG_VERSION");

#[derive(Clone)]
enum Address {
    Line(usize),
    Regex(Regex),
    Last,
}

#[derive(Clone)]
struct Range {
    first: Address,
    last: Address,
}

#[derive(Clone)]
enum Selector {
    All,
    Single(Address),
    Range(Range),
}

#[derive(Clone)]
enum Command {
    Substitute {
        regex: Regex,
        replacement: String,
        global: bool,
        nth: usize,
    },
    Delete,
    Print,
    Quit,
    Append(String),
    Insert(String),
    Change(String),
    Number,
    Translate {
        from: Vec<char>,
        to: Vec<char>,
    },
}

#[derive(Clone)]
struct ScriptCommand {
    selector: Selector,
    command: Command,
    range_active: bool,
}

struct Options {
    quiet: bool,
    extended: bool,
    in_place: bool,
    expressions: Vec<String>,
    script_files: Vec<String>,
    files: Vec<String>,
}

pub fn main() {
    std::process::exit(run());
}

fn run() -> i32 {
    let mut opt = Options {
        quiet: false,
        extended: false,
        in_place: false,
        expressions: Vec::new(),
        script_files: Vec::new(),
        files: Vec::new(),
    };

    if let Err(e) = parse_args(&mut opt) {
        eprintln!("sed: {e}");
        return 2;
    }

    let mut scripts = opt.expressions.clone();

    for filename in &opt.script_files {
        match fs::read_to_string(filename) {
            Ok(data) => scripts.push(data),
            Err(e) => {
                eprintln!("sed: {filename}: {e}");
                return 2;
            }
        }
    }

    if scripts.is_empty() {
        eprintln!("sed: missing script");
        return 2;
    }

    let script = scripts.join("\n");

    let commands = match parse_script(&script, opt.extended) {
        Ok(v) => v,
        Err(e) => {
            eprintln!("sed: {e}");
            return 2;
        }
    };

    let mut input = String::new();

    if opt.files.is_empty() {
        if let Err(e) = io::stdin().read_to_string(&mut input) {
            eprintln!("sed: stdin: {e}");
            return 2;
        }
    } else {
        for filename in &opt.files {
            if filename == "-" {
                if let Err(e) = io::stdin().read_to_string(&mut input) {
                    eprintln!("sed: stdin: {e}");
                    return 2;
                }
            } else {
                match fs::read_to_string(filename) {
                    Ok(data) => input.push_str(&data),
                    Err(e) => {
                        eprintln!("sed: {filename}: {e}");
                        return 2;
                    }
                }
            }
        }
    }

    let lines: Vec<String> = input
        .split_inclusive('\n')
        .map(|s| s.strip_suffix('\n').unwrap_or(s).to_string())
        .collect();

    if opt.in_place {
        if opt.files.is_empty() {
            eprintln!("sed: -i requires input files");
            return 2;
        }

        for filename in &opt.files {
            if filename == "-" {
                eprintln!("sed: cannot edit standard input in place");
                return 2;
            }
        }

        // Input was already read; output is written back to each file
        // only when there is a single input file.
        if opt.files.len() != 1 {
            eprintln!("sed: this implementation supports -i with one file at a time");
            return 2;
        }
    }

    let output = process(&lines, &commands, opt.quiet);

    if opt.in_place {
        if let Err(e) = fs::write(&opt.files[0], output) {
            eprintln!("sed: {}: {}", opt.files[0], e);
            return 2;
        }
    } else {
        print!("{output}");
    }

    0
}

// -----------------------------------------------------------------------------
// ARGUMENTS
// -----------------------------------------------------------------------------

fn parse_args(opt: &mut Options) -> Result<(), String> {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    let mut script_found = false;

    while i < args.len() {
        let arg = &args[i];

        match arg.as_str() {
            "-h" | "--help" => {
                help();
                std::process::exit(0);
            }

            "-V" | "--version" => {
                println!("sed {}", VERSION);
                std::process::exit(0);
            }

            "-n" | "--quiet" | "--silent" => {
                opt.quiet = true;
            }

            "-E" | "-r" | "--regexp-extended" => {
                opt.extended = true;
            }

            "-i" | "--in-place" => {
                opt.in_place = true;
            }

            "-e" => {
                i += 1;
                let expr = args.get(i)
                    .ok_or("-e requires an expression")?;

                opt.expressions.push(expr.clone());
                script_found = true;
            }

            "-f" => {
                i += 1;
                let file = args.get(i)
                    .ok_or("-f requires a script file")?;

                opt.script_files.push(file.clone());
                script_found = true;
            }

            "--" => {
                i += 1;

                while i < args.len() {
                    if !script_found {
                        opt.expressions.push(args[i].clone());
                        script_found = true;
                    } else {
                        opt.files.push(args[i].clone());
                    }

                    i += 1;
                }

                break;
            }

            s if s.starts_with("-e") && s.len() > 2 => {
                opt.expressions.push(s[2..].to_string());
                script_found = true;
            }

            s if s.starts_with("-f") && s.len() > 2 => {
                opt.script_files.push(s[2..].to_string());
                script_found = true;
            }

            s if s.starts_with('-') && s != "-" => {
                return Err(format!("unknown option: {s}"));
            }

            _ if !script_found => {
                opt.expressions.push(arg.clone());
                script_found = true;
            }

            _ => {
                opt.files.push(arg.clone());
            }
        }

        i += 1;
    }

    Ok(())
}

// -----------------------------------------------------------------------------
// SCRIPT PARSER
// -----------------------------------------------------------------------------

fn parse_script(
    script: &str,
    extended: bool,
) -> Result<Vec<ScriptCommand>, String> {
    let mut result = Vec::new();

    for raw in script.split(';') {
        let raw = raw.trim();

        if raw.is_empty() {
            continue;
        }

        let (selector, expression) = parse_selector(raw, extended)?;

        let command = parse_command(expression, extended)?;

        result.push(ScriptCommand {
            selector,
            command,
            range_active: false,
        });
    }

    Ok(result)
}

fn parse_selector<'a>(
    input: &'a str,
    extended: bool,
) -> Result<(Selector, &'a str), String> {
    let input = input.trim_start();

    if input.is_empty() {
        return Err("empty expression".into());
    }

    if !input.starts_with('/') &&
        !input.starts_with('$') &&
        !input.chars().next().unwrap().is_ascii_digit()
    {
        return Ok((Selector::All, input));
    }

    let (first, consumed) = parse_address(input, extended)?;

    let remaining = &input[consumed..];

    if let Some(rest) = remaining.strip_prefix(',') {
        let (last, used) = parse_address(rest, extended)?;

        Ok((
            Selector::Range(Range { first, last }),
            &rest[used..],
        ))
    } else {
        Ok((Selector::Single(first), remaining))
    }
}

fn parse_address(
    input: &str,
    extended: bool,
) -> Result<(Address, usize), String> {
    if input.starts_with('$') {
        return Ok((Address::Last, 1));
    }

    if let Some(rest) = input.strip_prefix('/') {
        let (pattern, used) = read_delimited(rest, '/')?;

        let regex = build_regex(&pattern, extended)?;

        return Ok((Address::Regex(regex), used + 2));
    }

    let end = input.find(|c: char| !c.is_ascii_digit())
        .unwrap_or(input.len());

    if end == 0 {
        return Err("invalid address".into());
    }

    let number = input[..end]
        .parse::<usize>()
        .map_err(|_| "invalid line number")?;

    if number == 0 {
        return Err("line address must be greater than zero".into());
    }

    Ok((Address::Line(number), end))
}

fn read_delimited(
    input: &str,
    delimiter: char,
) -> Result<(String, usize), String> {
    let mut result = String::new();
    let mut escaped = false;

    for (index, c) in input.char_indices() {
        if escaped {
            result.push('\\');
            result.push(c);
            escaped = false;
            continue;
        }

        if c == '\\' {
            escaped = true;
            continue;
        }

        if c == delimiter {
            return Ok((result, index + c.len_utf8()));
        }

        result.push(c);
    }

    Err("unterminated expression".into())
}

fn build_regex(pattern: &str, extended: bool) -> Result<Regex, String> {
    let pattern = if extended {
        pattern.to_string()
    } else {
        basic_to_extended(pattern)
    };

    RegexBuilder::new(&pattern)
        .build()
        .map_err(|e| format!("invalid regex: {e}"))
}

// Converts a useful subset of BRE syntax into the syntax supported
// by Rust's regex crate.
fn basic_to_extended(pattern: &str) -> String {
    let mut result = String::new();
    let mut chars = pattern.chars().peekable();

    while let Some(c) = chars.next() {
        if c == '\\' {
            if let Some(next) = chars.next() {
                if matches!(next, '+' | '?' | '|' | '(' | ')' | '{' | '}') {
                    result.push(next);
                } else {
                    result.push('\\');
                    result.push(next);
                }
            } else {
                result.push('\\');
            }
        } else if matches!(c, '+' | '?' | '|' | '(' | ')' | '{' | '}') {
            result.push('\\');
            result.push(c);
        } else {
            result.push(c);
        }
    }

    result
}

// -----------------------------------------------------------------------------
// COMMAND PARSER
// -----------------------------------------------------------------------------

fn parse_command(
    expression: &str,
    extended: bool,
) -> Result<Command, String> {
    let expression = expression.trim();

    if expression.is_empty() {
        return Err("missing command".into());
    }

    match expression.chars().next().unwrap() {
        'd' => Ok(Command::Delete),

        'p' => Ok(Command::Print),

        'q' => Ok(Command::Quit),

        'a' => {
            let text = expression[1..].trim_start();
            Ok(Command::Append(parse_text(text)?))
        }

        'i' => {
            let text = expression[1..].trim_start();
            Ok(Command::Insert(parse_text(text)?))
        }

        'c' => {
            let text = expression[1..].trim_start();
            Ok(Command::Change(parse_text(text)?))
        }

        '=' => Ok(Command::Number),

        's' => parse_substitution(expression, extended),

        'y' => parse_translate(expression),

        _ => Err(format!("unsupported expression: {expression}")),
    }
}

fn parse_text(s: &str) -> Result<String, String> {
    let s = s.trim_start();

    let s = s.strip_prefix('\\').unwrap_or(s);
    Ok(s.replace("\\n", "\n"))
}

fn parse_substitution(
    expression: &str,
    extended: bool,
) -> Result<Command, String> {
    let mut chars = expression.chars();

    chars.next();

    let delimiter = chars.next()
        .ok_or("missing substitution delimiter")?;

    let rest = &expression[2..];

    let (pattern, used1) = read_delimited(rest, delimiter)?;
    let rest = &rest[used1..];

    let (replacement, used2) = read_delimited(rest, delimiter)?;
    let flags = &rest[used2..];

    let regex = build_regex(&pattern, extended)?;

    let mut global = false;
    let mut nth = 1;

    let mut ignore_case = false;

    for flag in flags.chars() {
        match flag {
            'g' => global = true,
            'i' | 'I' => ignore_case = true,
            'p' => {}
            '1'..='9' => {
                nth = flag.to_digit(10).unwrap() as usize;
            }
            ' ' | '\t' => {}
            _ => return Err(format!("unknown substitution flag '{flag}'")),
        }
    }

    let regex = if ignore_case {
        let pattern = if extended {
            pattern.clone()
        } else {
            basic_to_extended(&pattern)
        };

        RegexBuilder::new(&pattern)
            .case_insensitive(true)
            .build()
            .map_err(|e| format!("invalid regex: {e}"))?
    } else {
        regex
    };

    let replacement = replacement.replace("\\1", "$1")
        .replace("\\2", "$2")
        .replace("\\3", "$3")
        .replace("\\4", "$4")
        .replace("\\5", "$5")
        .replace("\\6", "$6")
        .replace("\\7", "$7")
        .replace("\\8", "$8")
        .replace("\\9", "$9")
        .replace("\\&", "$0")
        .replace("&", "$0");

    Ok(Command::Substitute {
        regex,
        replacement,
        global,
        nth,
    })
}

fn parse_translate(expression: &str) -> Result<Command, String> {
    let mut chars = expression.chars();
    chars.next();

    let delimiter = chars.next()
        .ok_or("missing translation delimiter")?;

    let rest = &expression[2..];

    let (from, used1) = read_delimited(rest, delimiter)?;
    let rest = &rest[used1..];

    let (to, _) = read_delimited(rest, delimiter)?;

    let from: Vec<char> = from.chars().collect();
    let to: Vec<char> = to.chars().collect();

    if from.len() != to.len() {
        return Err("translation strings must have equal length".into());
    }

    Ok(Command::Translate { from, to })
}

// -----------------------------------------------------------------------------
// ADDRESS EVALUATION
// -----------------------------------------------------------------------------

fn address_matches(
    address: &Address,
    line: &str,
    line_number: usize,
    last_line: usize,
) -> bool {
    match address {
        Address::Line(n) => *n == line_number,
        Address::Regex(regex) => regex.is_match(line),
        Address::Last => line_number == last_line,
    }
}

fn selector_matches(
    command: &mut ScriptCommand,
    line: &str,
    line_number: usize,
    last_line: usize,
) -> bool {
    match &command.selector {
        Selector::All => true,

        Selector::Single(address) => {
            address_matches(address, line, line_number, last_line)
        }

        Selector::Range(range) => {
            if !command.range_active {
                if !address_matches(
                    &range.first,
                    line,
                    line_number,
                    last_line,
                ) {
                    return false;
                }

                command.range_active = true;

                if address_matches(
                    &range.last,
                    line,
                    line_number,
                    last_line,
                ) {
                    command.range_active = false;
                }

                return true;
            }

            let matched = true;

            if address_matches(
                &range.last,
                line,
                line_number,
                last_line,
            ) {
                command.range_active = false;
            }

            matched
        }
    }
}

// -----------------------------------------------------------------------------
// EXECUTION
// -----------------------------------------------------------------------------

fn process(
    lines: &[String],
    commands: &[ScriptCommand],
    quiet: bool,
) -> String {
    let mut commands = commands.to_vec();
    let mut output = String::new();

    let last_line = lines.len();

    for (index, original) in lines.iter().enumerate() {
        let line_number = index + 1;

        let mut pattern = original.clone();
        let mut deleted = false;
        let mut printed = false;
        let mut changed = false;
        let mut quit = false;
        let mut append = Vec::new();
        let mut insert = Vec::new();

        for script in &mut commands {
            if !selector_matches(
                script,
                &pattern,
                line_number,
                last_line,
            ) {
                continue;
            }

            match &script.command {
                Command::Substitute {
                    regex,
                    replacement,
                    global,
                    nth,
                } => {
                    if *global {
                        pattern = regex
                            .replace_all(&pattern, replacement.as_str())
                            .into_owned();
                    } else if *nth == 1 {
                        pattern = regex
                            .replace(&pattern, replacement.as_str())
                            .into_owned();
                    } else {
                        pattern = replace_nth(
                            regex,
                            &pattern,
                            replacement,
                            *nth,
                        );
                    }
                }

                Command::Delete => {
                    deleted = true;
                    break;
                }

                Command::Print => {
                    output.push_str(&pattern);
                    output.push('\n');
                    printed = true;
                }

                Command::Quit => {
                    quit = true;
                    break;
                }

                Command::Append(text) => {
                    append.push(text.clone());
                }

                Command::Insert(text) => {
                    insert.push(text.clone());
                }

                Command::Change(text) => {
                    pattern = text.clone();
                    changed = true;
                    break;
                }

                Command::Number => {
                    output.push_str(&line_number.to_string());
                    output.push('\n');
                }

                Command::Translate { from, to } => {
                    let mut translated = String::new();

                    for c in pattern.chars() {
                        if let Some(position) = from.iter().position(|x| *x == c) {
                            translated.push(to[position]);
                        } else {
                            translated.push(c);
                        }
                    }

                    pattern = translated;
                }
            }
        }

        for text in insert {
            for part in text.split('\n') {
                output.push_str(part);
                output.push('\n');
            }
        }

        if !deleted {
            if !quiet && !printed {
                output.push_str(&pattern);
                output.push('\n');
            } else if changed && !quiet {
                output.push_str(&pattern);
                output.push('\n');
            }
        }

        for text in append {
            for part in text.split('\n') {
                output.push_str(part);
                output.push('\n');
            }
        }

        if quit {
            break;
        }
    }

    output
}

fn replace_nth(
    regex: &Regex,
    input: &str,
    replacement: &str,
    nth: usize,
) -> String {
    let mut result = String::new();
    let mut last = 0;
    let mut count = 0;

    for mat in regex.find_iter(input) {
        count += 1;

        if count == nth {
            result.push_str(&input[last..mat.start()]);

            result.push_str(
                &regex.replace(
                    &input[mat.start()..mat.end()],
                    replacement,
                )
            );

            last = mat.end();
        }
    }

    result.push_str(&input[last..]);
    result
}

// -----------------------------------------------------------------------------
// HELP
// -----------------------------------------------------------------------------

fn help() {
    println!(
        "sed {} - stream editor\n\
         Usage: sed [OPTION]... SCRIPT [FILE...]\n\
         \n\
         Options:\n\
           -n, --quiet       Suppress automatic printing\n\
           -e SCRIPT         Add script expression\n\
           -f FILE           Read script from file\n\
           -E, -r            Use extended regular expressions\n\
           -i, --in-place     Edit files in place (one file per invocation)\n\
           -h, --help        Display help\n\
           -V, --version     Display version\n\
         \n\
         Commands:\n\
           s/REGEX/REPL/FLAGS  Substitute\n\
           d                  Delete line\n\
           p                  Print line\n\
           q                  Quit\n\
           a TEXT             Append text\n\
           i TEXT             Insert text\n\
           c TEXT             Replace line\n\
           =                  Print line number\n\
           y/ABC/XYZ/          Translate characters\n\
         \n\
         Addresses:\n\
           5                  Line 5\n\
           1,5                Lines 1 through 5\n\
           /regex/            Matching lines\n\
           /start/,/end/      Range between patterns\n\
           $                  Last line\n\
         \n\
         Examples:\n\
           sed 's/foo/bar/' file\n\
           sed 's/foo/bar/g' file\n\
           sed -n '1,5p' file\n\
           sed -n '/root/p' file\n\
           sed '/root/d' file\n\
           sed '5d' file\n\
           sed '1,5d' file\n\
           sed 's/a/A/g; s/b/B/g' file\n\
           sed -E 's/[0-9]+/NUM/g' file\n\
           sed '1,$p' file\n\
           sed -n '$p' file\n\
           sed 'y/abc/ABC/' file\n\
           sed -i 's/foo/bar/g' file",
        VERSION
    );
}

