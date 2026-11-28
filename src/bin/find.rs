use std::collections::HashMap;
use std::env;
use std::ffi::OsStr;
use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

#[cfg(unix)]
use std::os::unix::fs::MetadataExt;

const VERSION: &str = env!("CARGO_PKG_VERSION");

// ============================================================
// Numeric comparison (N, +N, -N)
// ============================================================

#[derive(Clone, Copy, Debug)]
enum NumericCmp {
    Exactly(u64),
    Greater(u64),
    Less(u64),
}

impl NumericCmp {
    fn parse(s: &str) -> Result<Self, String> {
        let (kind, digits) = if let Some(r) = s.strip_prefix('+') {
            (1u8, r)
        } else if let Some(r) = s.strip_prefix('-') {
            (2u8, r)
        } else {
            (0u8, s)
        };
        if digits.is_empty() || !digits.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!("invalid number: {}", s));
        }
        let n: u64 = digits
            .parse()
            .map_err(|_| format!("invalid number: {}", s))?;
        Ok(match kind {
            1 => NumericCmp::Greater(n),
            2 => NumericCmp::Less(n),
            _ => NumericCmp::Exactly(n),
        })
    }

    fn matches(&self, v: u64) -> bool {
        match *self {
            NumericCmp::Exactly(n) => v == n,
            NumericCmp::Greater(n) => v > n,
            NumericCmp::Less(n) => v < n,
        }
    }
}

// ============================================================
// Time tests (-mtime/-mmin/-atime/-amin/-ctime/-cmin)
// ============================================================

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum TimeField {
    Modified,
    Accessed,
    Changed,
}

#[derive(Clone, Copy, Debug)]
struct TimeTest {
    field: TimeField,
    unit_secs: u64,
    cmp: NumericCmp,
}

impl TimeTest {
    fn matches(&self, metadata: &fs::Metadata, now: SystemTime) -> bool {
        match file_time(metadata, self.field) {
            Some(then) => self.cmp.matches(age_in_units(now, then, self.unit_secs)),
            None => false,
        }
    }
}

fn age_in_units(now: SystemTime, then: SystemTime, unit_secs: u64) -> u64 {
    let unit_secs = unit_secs.max(1);
    now.duration_since(then)
        .unwrap_or(Duration::ZERO)
        .as_secs()
        / unit_secs
}

fn file_time(metadata: &fs::Metadata, field: TimeField) -> Option<SystemTime> {
    match field {
        TimeField::Modified => metadata.modified().ok(),
        TimeField::Accessed => metadata.accessed().ok(),
        TimeField::Changed => {
            #[cfg(unix)]
            {
                let secs = metadata.ctime();
                if secs < 0 {
                    return None;
                }
                let nanos = metadata.ctime_nsec().clamp(0, 999_999_999) as u32;
                Some(UNIX_EPOCH + Duration::new(secs as u64, nanos))
            }
            #[cfg(not(unix))]
            {
                metadata.changed().ok()
            }
        }
    }
}

// ============================================================
// Size test (-size)
// ============================================================

#[derive(Clone, Copy, Debug)]
enum SizeUnit {
    Bytes,
    KB,
    MB,
    GB,
    Blocks512,
    Words2,
}

impl SizeUnit {
    fn multiplier(self) -> u64 {
        match self {
            SizeUnit::Bytes => 1,
            SizeUnit::KB => 1024,
            SizeUnit::MB => 1024 * 1024,
            SizeUnit::GB => 1024 * 1024 * 1024,
            SizeUnit::Blocks512 => 512,
            SizeUnit::Words2 => 2,
        }
    }
}

#[derive(Clone, Copy, Debug)]
struct SizeTest {
    cmp: NumericCmp,
    unit: SizeUnit,
}

impl SizeTest {
    fn parse(s: &str) -> Result<Self, String> {
        let (cmp_kind, rest) = if let Some(r) = s.strip_prefix('+') {
            (1u8, r)
        } else if let Some(r) = s.strip_prefix('-') {
            (2u8, r)
        } else {
            (0u8, s)
        };
        let (num_str, unit) = if let Some(r) = rest.strip_suffix('c') {
            (r, SizeUnit::Bytes)
        } else if let Some(r) = rest.strip_suffix('k') {
            (r, SizeUnit::KB)
        } else if let Some(r) = rest.strip_suffix('M') {
            (r, SizeUnit::MB)
        } else if let Some(r) = rest.strip_suffix('G') {
            (r, SizeUnit::GB)
        } else if let Some(r) = rest.strip_suffix('b') {
            (r, SizeUnit::Blocks512)
        } else if let Some(r) = rest.strip_suffix('w') {
            (r, SizeUnit::Words2)
        } else {
            (rest, SizeUnit::Blocks512)
        };
        if num_str.is_empty() || !num_str.chars().all(|c| c.is_ascii_digit()) {
            return Err(format!("invalid -size: {}", s));
        }
        let n: u64 = num_str
            .parse()
            .map_err(|_| format!("invalid -size: {}", s))?;
        let cmp = match cmp_kind {
            1 => NumericCmp::Greater(n),
            2 => NumericCmp::Less(n),
            _ => NumericCmp::Exactly(n),
        };
        Ok(SizeTest { cmp, unit })
    }

    fn matches(&self, metadata: &fs::Metadata) -> bool {
        let size = metadata.len();
        let unit = self.unit.multiplier();
        // GNU find rounds up to the next unit (0 for empty files).
        let units = (size + unit - 1) / unit;
        self.cmp.matches(units)
    }
}

// ============================================================
// Permissions test (-perm)
// ============================================================

#[derive(Clone, Copy, Debug)]
enum PermKind {
    Exact(u32),
    All(u32),
    Any(u32),
}

#[derive(Clone, Copy, Debug)]
struct PermTest(PermKind);

impl PermTest {
    fn parse(s: &str) -> Result<Self, String> {
        let (kind, rest) = if let Some(r) = s.strip_prefix('-') {
            (1u8, r)
        } else if let Some(r) = s.strip_prefix('/') {
            (2u8, r)
        } else if let Some(r) = s.strip_prefix('+') {
            // deprecated: treated like /
            (2u8, r)
        } else {
            (0u8, s)
        };
        let mode = if rest
            .chars()
            .next()
            .map_or(false, |c| "ugoa".contains(c))
        {
            parse_symbolic_perm(rest)?
        } else {
            if rest.is_empty() || !rest.chars().all(|c| matches!(c, '0'..='7')) {
                return Err(format!("invalid -perm: {}", s));
            }
            u32::from_str_radix(rest, 8).map_err(|_| format!("invalid -perm: {}", s))?
        };
        Ok(PermTest(match kind {
            1 => PermKind::All(mode),
            2 => PermKind::Any(mode),
            _ => PermKind::Exact(mode),
        }))
    }

    fn matches(&self, metadata: &fs::Metadata) -> bool {
        #[cfg(unix)]
        {
            let mode = metadata.mode() & 0o7777;
            match self.0 {
                PermKind::Exact(m) => mode == m,
                PermKind::All(m) => (mode & m) == m,
                PermKind::Any(m) => (mode & m) != 0,
            }
        }
        #[cfg(not(unix))]
        {
            let _ = metadata;
            false
        }
    }
}

/// Parse chmod-style symbolic mode into a full octal mask
/// (unspecified who-bits are treated as 0, matching GNU find's `-perm u=r`).
fn parse_symbolic_perm(s: &str) -> Result<u32, String> {
    let mut mode: u32 = 0;
    for clause in s.split(',') {
        if clause.is_empty() {
            continue;
        }
        let who_end = clause.chars().take_while(|c| "ugoa".contains(*c)).count();
        let who = &clause[..who_end];
        let rest = &clause[who_end..];
        if rest.is_empty() {
            return Err(format!("invalid -perm: {}", s));
        }
        let mut rest_chars = rest.chars();
        let op = rest_chars.next().unwrap();
        if !"+-=".contains(op) {
            return Err(format!("invalid -perm: {}", s));
        }
        let perms: String = rest_chars.collect();

        let who_bits: u32 = if who.is_empty() {
            0o7777
        } else {
            let mut b = 0u32;
            for c in who.chars() {
                match c {
                    'u' => b |= 0o4700,
                    'g' => b |= 0o2070,
                    'o' => b |= 0o1007,
                    'a' => b |= 0o7777,
                    _ => {}
                }
            }
            b
        };

        let who_has = |c: char| who.contains(c) || who.is_empty() || who.contains('a');
        let mut perm_bits: u32 = 0;
        for c in perms.chars() {
            match c {
                'r' => {
                    if who_has('u') { perm_bits |= 0o400; }
                    if who_has('g') { perm_bits |= 0o040; }
                    if who_has('o') { perm_bits |= 0o004; }
                }
                'w' => {
                    if who_has('u') { perm_bits |= 0o200; }
                    if who_has('g') { perm_bits |= 0o020; }
                    if who_has('o') { perm_bits |= 0o002; }
                }
                'x' | 'X' => {
                    if who_has('u') { perm_bits |= 0o100; }
                    if who_has('g') { perm_bits |= 0o010; }
                    if who_has('o') { perm_bits |= 0o001; }
                }
                's' => {
                    if who_has('u') { perm_bits |= 0o4000; }
                    if who_has('g') { perm_bits |= 0o2000; }
                }
                't' => {
                    if who_has('o') { perm_bits |= 0o1000; }
                }
                _ => return Err(format!("invalid -perm: {}", s)),
            }
        }

        match op {
            '=' => mode = (mode & !who_bits) | (perm_bits & who_bits),
            '+' => mode |= perm_bits & who_bits,
            '-' => mode &= !perm_bits,
            _ => unreachable!(),
        }
    }
    Ok(mode)
}

// ============================================================
// Newer test (-newer / -anewer / -cnewer)
// ============================================================

#[derive(Clone, Copy, Debug)]
enum NewerKind {
    Modified,
    Accessed,
    Changed,
}

#[derive(Clone, Debug)]
struct NewerTest {
    kind: NewerKind,
    reference: SystemTime,
}

impl NewerTest {
    fn matches(&self, metadata: &fs::Metadata) -> bool {
        let current = match self.kind {
            NewerKind::Modified => metadata.modified().ok(),
            NewerKind::Accessed => metadata.accessed().ok(),
            NewerKind::Changed => file_time(metadata, TimeField::Changed),
        };
        match current {
            Some(t) => t > self.reference,
            None => false,
        }
    }
}

// ============================================================
// AST
// ============================================================

#[derive(Debug)]
enum Test {
    Name(String, bool),  // pattern, case-insensitive
    Type(char),
    Empty,
    Time(TimeTest),
    Size(SizeTest),
    Perm(PermTest),
    User(u32),
    Group(u32),
    Path(String, bool),
    Regex(regex::Regex),
    Newer(NewerTest),
}

#[derive(Debug)]
enum Action {
    Print,
    Print0,
    Ls,
    Delete,
    Exec(usize), // index into EvalCtx::exec_actions
}

#[derive(Debug)]
struct ExecAction {
    args: Vec<String>,
    batch: bool,
}

#[derive(Debug)]
enum Expr {
    True,
    And(Vec<Expr>),
    Or(Vec<Expr>),
    Not(Box<Expr>),
    Test(Test),
    Action(Action),
}

// ============================================================
// Options + eval context
// ============================================================

struct Options {
    max_depth: Option<usize>,
    min_depth: usize,
    depth_first: bool,
    now: SystemTime,
}

impl Default for Options {
    fn default() -> Self {
        Self {
            max_depth: None,
            min_depth: 0,
            depth_first: false,
            now: SystemTime::now(),
        }
    }
}

#[derive(Default)]
struct EvalCtx {
    exec_buffers: HashMap<usize, Vec<PathBuf>>,
    exec_actions: Vec<ExecAction>,
}

// ============================================================
// Helpers
// ============================================================

fn print_help() {
    println!(
        "find {{}}\n\
         Search for files in a directory hierarchy.\n\
         \n\
         Usage: find [PATH...] [EXPRESSION]\n\
         \n\
         Tests:\n\
           -name PATTERN       Match file name\n\
           -iname PATTERN      Match file name, ignoring case\n\
           -path PATTERN       Match full path (wildcards)\n\
           -ipath PATTERN      Match full path, ignoring case\n\
           -regex PATTERN      Match full path against regex\n\
           -type TYPE          f, d or l\n\
           -empty              Match empty files/directories\n\
           -size [+-]N[cbkMGw] Size test (rounded up)\n\
           -perm [-/]MODE      Permission test (octal or symbolic)\n\
           -user NAME|UID      Owner test\n\
           -group NAME|GID     Group test\n\
           -mtime/-mmin N      Modification time\n\
           -atime/-amin N      Access time\n\
           -ctime/-cmin N      Inode change time\n\
           -newer/-anewer/-cnewer FILE\n\
         Operators:\n\
           -a, -and            AND (implicit)\n\
           -o, -or             OR\n\
           -not, !             NOT\n\
           \\( \\)               Grouping\n\
         Actions:\n\
           -print              Print paths (default)\n\
           -print0             Print paths separated by NUL\n\
           -ls                 ls-style listing\n\
           -delete             Delete matching files (implies -depth)\n\
           -exec CMD {{}} \\;     Run CMD per file\n\
           -exec CMD {{}} +      Batch CMD with all files\n\
         Global options:\n\
           -maxdepth N         Maximum directory depth\n\
           -mindepth N         Minimum directory depth\n\
           -depth              Post-order traversal\n\
           -help               Display this help\n\
           -version            Display version: {}",
        VERSION
    );
}

fn wildcard_match(pattern: &str, text: &str, insensitive: bool) -> bool {
    let pattern = if insensitive { pattern.to_lowercase() } else { pattern.to_string() };
    let text = if insensitive { text.to_lowercase() } else { text.to_string() };
    let p: Vec<char> = pattern.chars().collect();
    let t: Vec<char> = text.chars().collect();
    let mut dp = vec![vec![false; t.len() + 1]; p.len() + 1];
    dp[0][0] = true;
    for i in 1..=p.len() {
        if p[i - 1] == '*' {
            dp[i][0] = dp[i - 1][0];
        }
        for j in 1..=t.len() {
            dp[i][j] = match p[i - 1] {
                '*' => dp[i - 1][j] || dp[i][j - 1],
                '?' => dp[i - 1][j - 1],
                c => c == t[j - 1] && dp[i - 1][j - 1],
            };
        }
    }
    dp[p.len()][t.len()]
}

fn basename(path: &Path) -> &OsStr {
    path.file_name().unwrap_or_else(|| path.as_os_str())
}

fn resolve_uid(name: &str) -> Option<u32> {
    if let Ok(uid) = name.parse::<u32>() {
        return Some(uid);
    }
    let content = fs::read_to_string("/etc/passwd").ok()?;
    for line in content.lines() {
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() >= 3 && parts[0] == name {
            return parts[2].parse().ok();
        }
    }
    None
}

fn resolve_gid(name: &str) -> Option<u32> {
    if let Ok(gid) = name.parse::<u32>() {
        return Some(gid);
    }
    let content = fs::read_to_string("/etc/group").ok()?;
    for line in content.lines() {
        let parts: Vec<&str> = line.split(':').collect();
        if parts.len() >= 3 && parts[0] == name {
            return parts[2].parse().ok();
        }
    }
    None
}

// ============================================================
// Evaluation
// ============================================================

fn eval(
    expr: &Expr,
    path: &Path,
    depth: usize,
    metadata: &fs::Metadata,
    options: &Options,
    ctx: &mut EvalCtx,
) -> bool {
    match expr {
        Expr::True => true,
        Expr::And(terms) => terms
            .iter()
            .all(|t| eval(t, path, depth, metadata, options, ctx)),
        Expr::Or(terms) => terms
            .iter()
            .any(|t| eval(t, path, depth, metadata, options, ctx)),
        Expr::Not(inner) => !eval(inner, path, depth, metadata, options, ctx),
        Expr::Test(t) => eval_test(t, path, metadata, options),
        Expr::Action(a) => eval_action(a, path, metadata, ctx),
    }
}

fn eval_test(test: &Test, path: &Path, metadata: &fs::Metadata, options: &Options) -> bool {
    match test {
        Test::Name(pattern, insensitive) => {
            let name = basename(path).to_string_lossy();
            wildcard_match(pattern, &name, *insensitive)
        }
        Test::Type(kind) => match kind {
            'f' => metadata.file_type().is_file(),
            'd' => metadata.file_type().is_dir(),
            'l' => metadata.file_type().is_symlink(),
            _ => false,
        },
        Test::Empty => {
            if metadata.is_file() {
                metadata.len() == 0
            } else if metadata.is_dir() {
                fs::read_dir(path)
                    .map(|mut e| e.next().is_none())
                    .unwrap_or(false)
            } else {
                false
            }
        }
        Test::Time(t) => t.matches(metadata, options.now),
        Test::Size(t) => t.matches(metadata),
        Test::Perm(t) => t.matches(metadata),
        Test::User(uid) => {
            #[cfg(unix)]
            {
                metadata.uid() == *uid
            }
            #[cfg(not(unix))]
            {
                let _ = uid;
                false
            }
        }
        Test::Group(gid) => {
            #[cfg(unix)]
            {
                metadata.gid() == *gid
            }
            #[cfg(not(unix))]
            {
                let _ = gid;
                false
            }
        }
        Test::Path(pattern, insensitive) => {
            let p = path.to_string_lossy();
            wildcard_match(pattern, &p, *insensitive)
        }
        Test::Regex(re) => re.is_match(&path.to_string_lossy()),
        Test::Newer(t) => t.matches(metadata),
    }
}

fn eval_action(
    action: &Action,
    path: &Path,
    metadata: &fs::Metadata,
    ctx: &mut EvalCtx,
) -> bool {
    match action {
        Action::Print => {
            println!("{}", path.display());
            true
        }
        Action::Print0 => {
            use std::io::Write;
            let mut out = std::io::stdout().lock();
            let _ = out.write_all(path.as_os_str().as_encoded_bytes());
            let _ = out.write_all(b"\0");
            true
        }
        Action::Ls => {
            print_ls(path, metadata);
            true
        }
        Action::Delete => {
            let result = if metadata.is_dir() {
                fs::remove_dir(path)
            } else {
                fs::remove_file(path)
            };
            if let Err(e) = result {
                eprintln!("find: cannot delete '{}': {}", path.display(), e);
            }
            true
        }
        Action::Exec(id) => {
            let id = *id;
            if ctx.exec_actions[id].batch {
                ctx.exec_buffers
                    .entry(id)
                    .or_default()
                    .push(path.to_path_buf());
            } else {
                let exec = &ctx.exec_actions[id];
                run_exec_single(exec, path);
            }
            true
        }
    }
}

// ============================================================
// Traversal
// ============================================================

fn walk(path: &Path, depth: usize, expr: &Expr, options: &Options, ctx: &mut EvalCtx) {
    let metadata = match fs::symlink_metadata(path) {
        Ok(m) => m,
        Err(e) => {
            eprintln!("find: '{}': {}", path.display(), e);
            return;
        }
    };

    let in_range = depth >= options.min_depth
        && options.max_depth.map_or(true, |m| depth <= m);
    let can_descend =
        metadata.is_dir() && options.max_depth.map_or(true, |m| depth < m);

    if options.depth_first {
        if can_descend {
            descend(path, depth, expr, options, ctx);
        }
        if in_range {
            eval(expr, path, depth, &metadata, options, ctx);
        }
    } else {
        if in_range {
            eval(expr, path, depth, &metadata, options, ctx);
        }
        if can_descend {
            descend(path, depth, expr, options, ctx);
        }
    }
}

fn descend(path: &Path, depth: usize, expr: &Expr, options: &Options, ctx: &mut EvalCtx) {
    match fs::read_dir(path) {
        Ok(entries) => {
            for entry in entries.flatten() {
                walk(&entry.path(), depth + 1, expr, options, ctx);
            }
        }
        Err(e) => eprintln!("find: '{}': {}", path.display(), e),
    }
}

// ============================================================
// -exec
// ============================================================

fn run_exec_single(exec: &ExecAction, path: &Path) {
    let mut cmd = Command::new(&exec.args[0]);
    for arg in &exec.args[1..] {
        if arg == "{}" {
            cmd.arg(path);
        } else if arg.contains("{}") {
            cmd.arg(arg.replace("{}", &path.to_string_lossy()));
        } else {
            cmd.arg(arg);
        }
    }
    match cmd.status() {
        Ok(s) => {
            if !s.success() {
                eprintln!(
                    "find: -exec: '{}' exited with status {:?}",
                    exec.args[0],
                    s.code()
                );
            }
        }
        Err(e) => eprintln!("find: -exec: '{}': {}", exec.args[0], e),
    }
}

fn flush_batches(ctx: &mut EvalCtx) {
    let buffers = std::mem::take(&mut ctx.exec_buffers);
    for (id, paths) in buffers {
        if paths.is_empty() {
            continue;
        }
        let exec = &ctx.exec_actions[id];
        let mut cmd = Command::new(&exec.args[0]);
        for arg in &exec.args[1..] {
            if arg == "{}" {
                for p in &paths {
                    cmd.arg(p);
                }
            } else {
                cmd.arg(arg);
            }
        }
        match cmd.status() {
            Ok(s) => {
                if !s.success() {
                    eprintln!(
                        "find: -exec: '{}' exited with status {:?}",
                        exec.args[0],
                        s.code()
                    );
                }
            }
            Err(e) => eprintln!("find: -exec: '{}': {}", exec.args[0], e),
        }
    }
}

// ============================================================
// -ls output
// ============================================================

fn format_mode(metadata: &fs::Metadata) -> String {
    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;
        let mode = metadata.mode();
        let ft = metadata.file_type();
        let mut s = String::with_capacity(10);
        s.push(if ft.is_dir() {
            'd'
        } else if ft.is_symlink() {
            'l'
        } else if ft.is_block_device() {
            'b'
        } else if ft.is_char_device() {
            'c'
        } else if ft.is_fifo() {
            'p'
        } else if ft.is_socket() {
            's'
        } else {
            '-'
        });
        let perms = [
            (0o400u32, 'r'),
            (0o200, 'w'),
            (0o100, 'x'),
            (0o040, 'r'),
            (0o020, 'w'),
            (0o010, 'x'),
            (0o004, 'r'),
            (0o002, 'w'),
            (0o001, 'x'),
        ];
        for (bit, ch) in perms {
            s.push(if mode & bit != 0 { ch } else { '-' });
        }
        // setuid / setgid / sticky
        let fixup = |s: &mut String, pos: usize, bit: u32, special: char| {
            if mode & bit != 0 {
                let cur = s.as_bytes()[pos] as char;
                let replacement = if cur == 'x' {
                    special.to_string()
                } else {
                    special.to_uppercase().to_string()
                };
                s.replace_range(pos..pos + 1, &replacement);
            }
        };
        fixup(&mut s, 3, 0o4000, 's');
        fixup(&mut s, 6, 0o2000, 's');
        fixup(&mut s, 9, 0o1000, 't');
        s
    }
    #[cfg(not(unix))]
    {
        let _ = metadata;
        "-rw-r--r--".to_string()
    }
}

fn civil_from_days(days: i64) -> (i32, u32, u32) {
    let z = days + 719468;
    let era = if z >= 0 { z } else { z - 146096 } / 146097;
    let doe = (z - era * 146097) as u64;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let y = yoe as i64 + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = (doy - (153 * mp + 2) / 5 + 1) as u32;
    let m = if mp < 10 { mp + 3 } else { mp - 9 } as u32;
    let year = if m <= 2 { y + 1 } else { y } as i32;
    (year, m, d)
}

fn civil_from_unix(secs: i64) -> (i32, u32, u32, u32, u32, u32) {
    let days = secs.div_euclid(86400);
    let rem = secs.rem_euclid(86400);
    let (y, m, d) = civil_from_days(days);
    (
        y,
        m,
        d,
        (rem / 3600) as u32,
        ((rem % 3600) / 60) as u32,
        (rem % 60) as u32,
    )
}

fn format_mtime(t: Option<SystemTime>) -> String {
    let secs = match t {
        Some(t) => t
            .duration_since(UNIX_EPOCH)
            .map(|d| d.as_secs() as i64)
            .unwrap_or(0),
        None => return "???".to_string(),
    };
    let (year, month, day, hour, min, _sec) = civil_from_unix(secs);
    format!("{:04}-{:02}-{:02} {:02}:{:02}", year, month, day, hour, min)
}

fn print_ls(path: &Path, metadata: &fs::Metadata) {
    #[cfg(unix)]
    let (inode, blocks, nlink, uid, gid) = (
        metadata.ino(),
        metadata.blocks(),
        metadata.nlink(),
        metadata.uid(),
        metadata.gid(),
    );
    #[cfg(not(unix))]
    let (inode, blocks, nlink, uid, gid) = (0u64, 0u64, 1u64, 0u32, 0u32);

    let mode = format_mode(metadata);
    let size = metadata.len();
    let mtime = format_mtime(metadata.modified().ok());
    println!(
        "{:>9} {:>6} {} {:>3} {:>5} {:>5} {:>8} {} {}",
        inode,
        blocks,
        mode,
        nlink,
        uid,
        gid,
        size,
        mtime,
        path.display()
    );
}

// ============================================================
// Expression parser
// ============================================================

struct Parser {
    tokens: Vec<String>,
    pos: usize,
    options: Options,
    exec_actions: Vec<ExecAction>,
    has_action: bool,
}

impl Parser {
    fn new(tokens: Vec<String>) -> Self {
        Self {
            tokens,
            pos: 0,
            options: Options::default(),
            exec_actions: Vec::new(),
            has_action: false,
        }
    }

    fn peek(&self) -> Option<&str> {
        self.tokens.get(self.pos).map(|s| s.as_str())
    }

    fn advance(&mut self) -> Option<String> {
        let tok = self.tokens.get(self.pos).cloned();
        if tok.is_some() {
            self.pos += 1;
        }
        tok
    }

    fn at_end(&self) -> bool {
        self.pos >= self.tokens.len()
    }

    fn expect(&mut self, s: &str) -> Result<(), String> {
        match self.advance() {
            Some(t) if t == s => Ok(()),
            Some(t) => Err(format!("expected '{}', got '{}'", s, t)),
            None => Err(format!("expected '{}', got end of input", s)),
        }
    }

    fn expect_value(&mut self, name: &str) -> Result<String, String> {
        match self.advance() {
            Some(t) => Ok(t),
            None => Err(format!("{} requires an argument", name)),
        }
    }

    fn parse_all(&mut self) -> Result<Expr, String> {
        if self.at_end() {
            return Ok(Expr::True);
        }
        let expr = self.parse_or()?;
        if !self.at_end() {
            return Err(format!("unexpected token: {}", self.tokens[self.pos]));
        }
        Ok(expr)
    }

    fn parse_or(&mut self) -> Result<Expr, String> {
        let mut terms = vec![self.parse_and()?];
        while let Some(tok) = self.peek() {
            if tok == "-o" || tok == "-or" {
                self.advance();
                terms.push(self.parse_and()?);
            } else {
                break;
            }
        }
        if terms.len() == 1 {
            Ok(terms.pop().unwrap())
        } else {
            Ok(Expr::Or(terms))
        }
    }

    fn parse_and(&mut self) -> Result<Expr, String> {
        let mut terms = vec![self.parse_not()?];
        loop {
            let Some(tok) = self.peek() else { break };
            if tok == "-o" || tok == "-or" || tok == ")" {
                break;
            }
            if tok == "-a" || tok == "-and" {
                self.advance();
            }
            terms.push(self.parse_not()?);
        }
        if terms.len() == 1 {
            Ok(terms.pop().unwrap())
        } else {
            Ok(Expr::And(terms))
        }
    }

    fn parse_not(&mut self) -> Result<Expr, String> {
        match self.peek() {
            Some("!") | Some("-not") => {
                self.advance();
                let inner = self.parse_not()?;
                Ok(Expr::Not(Box::new(inner)))
            }
            _ => self.parse_primary(),
        }
    }

    fn parse_primary(&mut self) -> Result<Expr, String> {
        let tok = match self.peek() {
            Some(t) => t.to_string(),
            None => return Err("expected expression, got end of input".to_string()),
        };
        if tok == "(" {
            self.advance();
            let e = self.parse_or()?;
            self.expect(")")?;
            return Ok(e);
        }
        self.advance();
        self.parse_test_or_action(&tok)
    }

    fn parse_test_or_action(&mut self, tok: &str) -> Result<Expr, String> {
        match tok {
            "-name" | "-iname" => {
                let pattern = self.expect_value(tok)?;
                Ok(Expr::Test(Test::Name(pattern, tok == "-iname")))
            }
            "-path" | "-ipath" => {
                let pattern = self.expect_value(tok)?;
                Ok(Expr::Test(Test::Path(pattern, tok == "-ipath")))
            }
            "-regex" => {
                let val = self.expect_value(tok)?;
                let anchored = format!("^(?:{})$", val);
                let re = regex::Regex::new(&anchored)
                    .map_err(|e| format!("invalid -regex: {}", e))?;
                Ok(Expr::Test(Test::Regex(re)))
            }
            "-type" => {
                let val = self.expect_value(tok)?;
                let kind = val.chars().next().unwrap_or('\0');
                if !matches!(kind, 'f' | 'd' | 'l') {
                    return Err(format!("invalid -type: {}", val));
                }
                Ok(Expr::Test(Test::Type(kind)))
            }
            "-empty" => Ok(Expr::Test(Test::Empty)),
            "-mtime" | "-mmin" | "-atime" | "-amin" | "-ctime" | "-cmin" => {
                let val = self.expect_value(tok)?;
                let cmp = NumericCmp::parse(&val)?;
                let (field, unit_secs) = match tok {
                    "-mtime" => (TimeField::Modified, 86_400u64),
                    "-mmin" => (TimeField::Modified, 60),
                    "-atime" => (TimeField::Accessed, 86_400),
                    "-amin" => (TimeField::Accessed, 60),
                    "-ctime" => (TimeField::Changed, 86_400),
                    _ => (TimeField::Changed, 60),
                };
                Ok(Expr::Test(Test::Time(TimeTest {
                    field,
                    unit_secs,
                    cmp,
                })))
            }
            "-size" => {
                let val = self.expect_value(tok)?;
                Ok(Expr::Test(Test::Size(SizeTest::parse(&val)?)))
            }
            "-perm" => {
                let val = self.expect_value(tok)?;
                Ok(Expr::Test(Test::Perm(PermTest::parse(&val)?)))
            }
            "-user" => {
                let val = self.expect_value(tok)?;
                let uid = resolve_uid(&val)
                    .ok_or_else(|| format!("unknown user: {}", val))?;
                Ok(Expr::Test(Test::User(uid)))
            }
            "-group" => {
                let val = self.expect_value(tok)?;
                let gid = resolve_gid(&val)
                    .ok_or_else(|| format!("unknown group: {}", val))?;
                Ok(Expr::Test(Test::Group(gid)))
            }
            "-newer" | "-anewer" | "-cnewer" => {
                let val = self.expect_value(tok)?;
                let meta = fs::metadata(&val)
                    .map_err(|e| format!("{}: {}: {}", tok, val, e))?;
                let reference = meta
                    .modified()
                    .map_err(|e| format!("{}: {}: {}", tok, val, e))?;
                let kind = match tok {
                    "-newer" => NewerKind::Modified,
                    "-anewer" => NewerKind::Accessed,
                    _ => NewerKind::Changed,
                };
                Ok(Expr::Test(Test::Newer(NewerTest { kind, reference })))
            }
            "-maxdepth" | "-mindepth" => {
                let val = self.expect_value(tok)?;
                let n: usize = val
                    .parse()
                    .map_err(|_| format!("invalid {}: {}", tok, val))?;
                if tok == "-maxdepth" {
                    self.options.max_depth = Some(n);
                } else {
                    self.options.min_depth = n;
                }
                Ok(Expr::True)
            }
            "-depth" => {
                self.options.depth_first = true;
                Ok(Expr::True)
            }
            "-print" => {
                self.has_action = true;
                Ok(Expr::Action(Action::Print))
            }
            "-print0" => {
                self.has_action = true;
                Ok(Expr::Action(Action::Print0))
            }
            "-ls" => {
                self.has_action = true;
                Ok(Expr::Action(Action::Ls))
            }
            "-delete" => {
                self.has_action = true;
                self.options.depth_first = true;
                Ok(Expr::Action(Action::Delete))
            }
            "-exec" => {
                self.has_action = true;
                let mut args = Vec::new();
                let batch;
                loop {
                    let Some(t) = self.advance() else {
                        return Err("-exec: missing terminator (; or +)".to_string());
                    };
                    if t == ";" {
                        batch = false;
                        break;
                    }
                    if t == "+" {
                        batch = true;
                        break;
                    }
                    args.push(t);
                }
                if args.is_empty() {
                    return Err("-exec: missing command".to_string());
                }
                if batch && args.last().map_or(true, |s| s != "{}") {
                    return Err(
                        "-exec: with '+', '{}' must be the last argument".to_string()
                    );
                }
                let id = self.exec_actions.len();
                self.exec_actions.push(ExecAction { args, batch });
                Ok(Expr::Action(Action::Exec(id)))
            }
            "-help" | "--help" => {
                print_help();
                std::process::exit(0);
            }
            "-version" | "--version" => {
                println!("find {}", VERSION);
                std::process::exit(0);
            }
            _ => Err(format!("unknown expression: {}", tok)),
        }
    }
}

// ============================================================
// Top-level argument parsing
// ============================================================

fn parse_args() -> Result<(Vec<PathBuf>, Expr, Options, Vec<ExecAction>), String> {
    let args: Vec<String> = env::args().skip(1).collect();

    let mut paths = Vec::new();
    let mut i = 0;
    while i < args.len() {
        let arg = &args[i];
        if arg.starts_with('-') || arg == "!" || arg == "(" {
            break;
        }
        paths.push(PathBuf::from(arg));
        i += 1;
    }
    if paths.is_empty() {
        paths.push(PathBuf::from("."));
    }

    let expr_tokens: Vec<String> = args[i..].to_vec();
    let mut parser = Parser::new(expr_tokens);
    let mut expr = parser.parse_all()?;

    if !parser.has_action {
        expr = match expr {
            Expr::True => Expr::Action(Action::Print),
            other => Expr::And(vec![other, Expr::Action(Action::Print)]),
        };
    }

    Ok((paths, expr, parser.options, parser.exec_actions))
}

// ============================================================
// main
// ============================================================

pub fn main() {
    let (paths, expr, options, exec_actions) = match parse_args() {
        Ok(v) => v,
        Err(e) => {
            eprintln!("find: {}", e);
            std::process::exit(2);
        }
    };

    let mut ctx = EvalCtx {
        exec_buffers: HashMap::new(),
        exec_actions,
    };

    for path in &paths {
        walk(path, 0, &expr, &options, &mut ctx);
    }

    flush_batches(&mut ctx);
}

// ============================================================
// Tests
// ============================================================

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::atomic::{AtomicUsize, Ordering};

    static COUNTER: AtomicUsize = AtomicUsize::new(0);

    struct TestDir(PathBuf);

    impl TestDir {
        fn new() -> Self {
            let id = COUNTER.fetch_add(1, Ordering::Relaxed);
            let path = env::temp_dir().join(format!(
                "uutils-extra-find-{}-{}",
                std::process::id(),
                id
            ));
            fs::create_dir_all(&path).unwrap();
            Self(path)
        }
        fn path(&self) -> &Path {
            &self.0
        }
        fn create_file(&self, name: &str, content: &[u8]) -> PathBuf {
            let p = self.path().join(name);
            fs::write(&p, content).unwrap();
            p
        }
    }

    impl Drop for TestDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    #[test]
    fn matches_wildcards() {
        assert!(wildcard_match("*.rs", "main.rs", false));
        assert!(wildcard_match("file?.txt", "file1.txt", false));
        assert!(!wildcard_match("*.rs", "main.txt", false));
    }

    #[test]
    fn matches_case_insensitively() {
        assert!(wildcard_match("*.RS", "main.rs", true));
    }

    #[test]
    fn parses_numeric_comparisons() {
        let exact = NumericCmp::parse("3").unwrap();
        assert!(exact.matches(3));
        assert!(!exact.matches(2));

        let greater = NumericCmp::parse("+7").unwrap();
        assert!(greater.matches(8));
        assert!(!greater.matches(7));

        let less = NumericCmp::parse("-1").unwrap();
        assert!(less.matches(0));
        assert!(!less.matches(1));

        assert!(NumericCmp::parse("abc").is_err());
        assert!(NumericCmp::parse("+").is_err());
        assert!(NumericCmp::parse("").is_err());
    }

    #[test]
    fn parses_size_suffixes() {
        let t = SizeTest::parse("+100M").unwrap();
        assert!(matches!(t.cmp, NumericCmp::Greater(100)));
        assert_eq!(t.unit.multiplier(), 1024 * 1024);

        let t = SizeTest::parse("1k").unwrap();
        assert!(matches!(t.cmp, NumericCmp::Exactly(1)));
        assert_eq!(t.unit.multiplier(), 1024);

        let t = SizeTest::parse("5").unwrap();
        assert_eq!(t.unit.multiplier(), 512);

        assert!(SizeTest::parse("abc").is_err());
    }

    #[test]
    fn size_rounding() {
        let t = SizeTest::parse("1c").unwrap();
        // 0 bytes -> 0 units, 1 byte -> 1 unit
        let dir = TestDir::new();
        let empty = dir.create_file("empty", b"");
        let one = dir.create_file("one", b"x");
        assert!(!t.matches(&fs::metadata(&empty).unwrap()));
        assert!(t.matches(&fs::metadata(&one).unwrap()));
    }

    #[test]
    fn parses_perm_octal() {
        assert!(matches!(PermTest::parse("644").unwrap().0, PermKind::Exact(0o644)));
        assert!(matches!(PermTest::parse("-644").unwrap().0, PermKind::All(0o644)));
        assert!(matches!(PermTest::parse("/222").unwrap().0, PermKind::Any(0o222)));
        assert!(PermTest::parse("999").is_err());
    }

    #[test]
    fn parses_perm_symbolic() {
        assert!(matches!(PermTest::parse("g=w").unwrap().0, PermKind::Exact(0o020)));
        assert!(matches!(PermTest::parse("-g=w").unwrap().0, PermKind::All(0o020)));
        assert!(matches!(
            PermTest::parse("u=rwx,g=rx,o=").unwrap().0,
            PermKind::Exact(0o750)
        ));
        assert!(matches!(
            PermTest::parse("-u+s").unwrap().0,
            PermKind::All(0o4000)
        ));
    }

    #[test]
    fn civil_from_unix_epoch() {
        assert_eq!(civil_from_unix(0), (1970, 1, 1, 0, 0, 0));
    }

    #[test]
    fn computes_age_units() {
        let now = SystemTime::now();
        assert_eq!(age_in_units(now, now - Duration::from_secs(3_600), 86_400), 0);
        assert_eq!(age_in_units(now, now - Duration::from_secs(3_600), 60), 60);
        let then = now - Duration::from_secs(86_400 * 3 + 10);
        assert_eq!(age_in_units(now, then, 86_400), 3);
        assert_eq!(age_in_units(now, now + Duration::from_secs(60), 60), 0);
    }

    #[test]
    fn finds_recent_mtime() {
        let dir = TestDir::new();
        let file = dir.create_file("fresh.txt", b"data");
        let options = Options {
            now: SystemTime::now(),
            ..Options::default()
        };
        let mut ctx = EvalCtx::default();

        let e = Expr::Test(Test::Time(TimeTest {
            field: TimeField::Modified,
            unit_secs: 86_400,
            cmp: NumericCmp::Exactly(0),
        }));
        assert!(eval(&e, &file, 1, &fs::symlink_metadata(&file).unwrap(), &options, &mut ctx));

        let e = Expr::Test(Test::Time(TimeTest {
            field: TimeField::Modified,
            unit_secs: 86_400,
            cmp: NumericCmp::Less(1),
        }));
        assert!(eval(&e, &file, 1, &fs::symlink_metadata(&file).unwrap(), &options, &mut ctx));

        let e = Expr::Test(Test::Time(TimeTest {
            field: TimeField::Modified,
            unit_secs: 86_400,
            cmp: NumericCmp::Greater(0),
        }));
        assert!(!eval(&e, &file, 1, &fs::symlink_metadata(&file).unwrap(), &options, &mut ctx));
    }

    #[test]
    fn finds_files_by_name() {
        let dir = TestDir::new();
        let file = dir.create_file("hello.txt", b"hello");
        let options = Options::default();
        let mut ctx = EvalCtx::default();
        let e = Expr::Test(Test::Name("*.txt".to_string(), false));
        assert!(eval(&e, &file, 1, &fs::symlink_metadata(&file).unwrap(), &options, &mut ctx));
    }

    #[test]
    fn finds_empty_files() {
        let dir = TestDir::new();
        let file = dir.create_file("empty.txt", b"");
        let options = Options::default();
        let mut ctx = EvalCtx::default();
        let e = Expr::Test(Test::Empty);
        assert!(eval(&e, &file, 1, &fs::symlink_metadata(&file).unwrap(), &options, &mut ctx));
    }

    #[test]
    fn matches_file_type() {
        let dir = TestDir::new();
        let file = dir.create_file("file.txt", b"data");
        let options = Options::default();
        let mut ctx = EvalCtx::default();
        let e = Expr::Test(Test::Type('f'));
        assert!(eval(&e, &file, 1, &fs::symlink_metadata(&file).unwrap(), &options, &mut ctx));
        assert!(!eval(&e, dir.path(), 0, &fs::symlink_metadata(dir.path()).unwrap(), &options, &mut ctx));
    }

    #[test]
    fn delete_removes_matching_files() {
        let dir = TestDir::new();
        let file = dir.create_file("target.txt", b"data");
        let keep = dir.create_file("keep.txt", b"data");

        let expr = Expr::And(vec![
            Expr::Test(Test::Name("target.*".to_string(), false)),
            Expr::Action(Action::Delete),
        ]);
        let options = Options {
            depth_first: true,
            ..Options::default()
        };
        let mut ctx = EvalCtx::default();
        walk(dir.path(), 0, &expr, &options, &mut ctx);

        assert!(!file.exists());
        assert!(keep.exists());
        assert!(dir.path().exists());
    }

    #[test]
    fn or_and_parens() {
        let dir = TestDir::new();
        let a = dir.create_file("a.sh", b"x");
        let b = dir.create_file("b.py", b"x");
        let c = dir.create_file("c.txt", b"x");
        let options = Options::default();
        let mut ctx = EvalCtx::default();

        let expr = Expr::Or(vec![
            Expr::Test(Test::Name("*.sh".to_string(), false)),
            Expr::Test(Test::Name("*.py".to_string(), false)),
        ]);
        assert!(eval(&expr, &a, 1, &fs::symlink_metadata(&a).unwrap(), &options, &mut ctx));
        assert!(eval(&expr, &b, 1, &fs::symlink_metadata(&b).unwrap(), &options, &mut ctx));
        assert!(!eval(&expr, &c, 1, &fs::symlink_metadata(&c).unwrap(), &options, &mut ctx));
    }
}
