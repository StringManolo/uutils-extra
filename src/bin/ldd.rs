// ldd - print shared object dependencies by static analysis of the ELF files.
//
// Nothing is executed. Dependencies are resolved transitively with the dynamic loader's search
// order: DT_RPATH (when there is no DT_RUNPATH), LD_LIBRARY_PATH, DT_RUNPATH, the directories of
// /etc/ld.so.conf (with includes) and the default directories. Library directories are not
// hardcoded per architecture: multiarch directories (`*-linux-*`) are discovered on disk, and a
// candidate is only accepted when its ELF class and machine match the executable's.

use std::collections::HashSet;
use std::env;
use std::fs;
use std::path::{Path, PathBuf};

use goblin::elf::Elf;

const VERSION: &str = env!("CARGO_PKG_VERSION");

struct Arch {
    class64: bool,
    machine: u16,
}

fn arch_of(data: &[u8]) -> Option<Arch> {
    let elf = Elf::parse(data).ok()?;
    Some(Arch { class64: elf.is_64, machine: elf.header.e_machine })
}

fn glob_match(pat: &str, s: &str) -> bool {
    // only '*' and '?' are needed for ld.so.conf includes
    let (p, t): (Vec<char>, Vec<char>) = (pat.chars().collect(), s.chars().collect());
    let (mut pi, mut ti, mut star, mut mark) = (0, 0, usize::MAX, 0);
    while ti < t.len() {
        if pi < p.len() && (p[pi] == '?' || p[pi] == t[ti]) {
            pi += 1;
            ti += 1;
        } else if pi < p.len() && p[pi] == '*' {
            star = pi;
            mark = ti;
            pi += 1;
        } else if star != usize::MAX {
            pi = star + 1;
            mark += 1;
            ti = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == '*' {
        pi += 1;
    }
    pi == p.len()
}

fn read_ld_conf(path: &Path, out: &mut Vec<PathBuf>, depth: usize) {
    if depth > 8 {
        return;
    }
    let Ok(text) = fs::read_to_string(path) else { return };
    for line in text.lines() {
        let line = line.split('#').next().unwrap_or("").trim();
        if line.is_empty() {
            continue;
        }
        if let Some(inc) = line.strip_prefix("include") {
            let pattern = inc.trim();
            let pattern = if pattern.starts_with('/') { PathBuf::from(pattern) } else { path.parent().unwrap_or(Path::new("/")).join(pattern) };
            let dir = pattern.parent().unwrap_or(Path::new("/")).to_path_buf();
            let name = pattern.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
            let mut files: Vec<PathBuf> = fs::read_dir(&dir)
                .map(|rd| rd.flatten().map(|e| e.path()).filter(|p| glob_match(&name, &p.file_name().unwrap_or_default().to_string_lossy())).collect())
                .unwrap_or_default();
            files.sort();
            for f in files {
                read_ld_conf(&f, out, depth + 1);
            }
        } else if line.starts_with('/') {
            out.push(PathBuf::from(line));
        }
    }
}

fn system_dirs() -> Vec<PathBuf> {
    let mut v = Vec::new();
    read_ld_conf(Path::new("/etc/ld.so.conf"), &mut v, 0);
    for base in ["/lib", "/usr/lib"] {
        // multiarch directories, e.g. /lib/x86_64-linux-gnu, found rather than listed per arch
        if let Ok(rd) = fs::read_dir(base) {
            let mut subs: Vec<PathBuf> =
                rd.flatten().map(|e| e.path()).filter(|p| p.is_dir() && p.file_name().map(|n| n.to_string_lossy().contains("-linux-")).unwrap_or(false)).collect();
            subs.sort();
            v.extend(subs);
        }
    }
    for d in ["/lib", "/usr/lib", "/lib64", "/usr/lib64", "/lib32", "/usr/lib32"] {
        v.push(PathBuf::from(d));
    }
    let mut seen = HashSet::new();
    v.retain(|p| p.is_dir() && seen.insert(p.clone()));
    v
}

fn expand_origin(s: &str, origin: &Path, arch: &Arch) -> String {
    let lib = if arch.class64 { "lib64" } else { "lib" };
    s.replace("${ORIGIN}", &origin.to_string_lossy())
        .replace("$ORIGIN", &origin.to_string_lossy())
        .replace("${LIB}", lib)
        .replace("$LIB", lib)
}

fn split_dirs(list: &str, origin: &Path, arch: &Arch) -> Vec<PathBuf> {
    list.split(':').filter(|s| !s.is_empty()).map(|s| PathBuf::from(expand_origin(s, origin, arch))).collect()
}

fn usable(path: &Path, arch: &Arch) -> bool {
    match fs::read(path) {
        Ok(d) if d.starts_with(b"\x7fELF") => arch_of(&d).map(|a| a.class64 == arch.class64 && a.machine == arch.machine).unwrap_or(false),
        _ => false,
    }
}

struct Ctx {
    arch: Arch,
    sys: Vec<PathBuf>,
    ld_library_path: Vec<PathBuf>,
}

fn find_lib(name: &str, rpath: &[PathBuf], runpath: &[PathBuf], ctx: &Ctx) -> Option<PathBuf> {
    if name.contains('/') {
        let p = PathBuf::from(name);
        return usable(&p, &ctx.arch).then_some(p);
    }
    let order: Vec<&PathBuf> = if runpath.is_empty() {
        rpath.iter().chain(ctx.ld_library_path.iter()).chain(ctx.sys.iter()).collect()
    } else {
        ctx.ld_library_path.iter().chain(runpath.iter()).chain(ctx.sys.iter()).collect()
    };
    order.into_iter().map(|d| d.join(name)).find(|p| usable(p, &ctx.arch))
}

fn print_help() {
    println!("Usage: ldd [OPTION]... FILE...");
    println!("Print shared object dependencies of ELF files (static analysis; nothing is executed).");
    println!();
    println!("      --help              print this help and exit");
    println!("      --version           print version information and exit");
    println!("  -d, --data-relocs       accepted for compatibility");
    println!("  -r, --function-relocs   accepted for compatibility");
    println!("  -u, --unused            accepted for compatibility");
    println!("  -v, --verbose           accepted for compatibility");
}

fn describe(file: &str, multi: bool, ctx_cache: &mut Option<(Vec<PathBuf>, Vec<PathBuf>)>) -> Result<(), String> {
    if fs::metadata(file).map(|m| m.is_dir()).unwrap_or(false) {
        return Err("not regular file".into());
    }
    let data = fs::read(file).map_err(|e| e.to_string().split(" (os error").next().unwrap_or("").to_string())?;
    let not_dynamic = || -> Result<(), String> {
        if multi {
            println!("{}:", file);
        }
        eprintln!("\tnot a dynamic executable");
        Err(String::new())
    };
    if !data.starts_with(b"\x7fELF") {
        return not_dynamic();
    }
    let Ok(elf) = Elf::parse(&data) else { return not_dynamic() };
    if elf.dynamic.is_none() {
        return not_dynamic();
    }
    let arch = Arch { class64: elf.is_64, machine: elf.header.e_machine };
    let (sys, llp) = ctx_cache.get_or_insert_with(|| {
        let llp = env::var("LD_LIBRARY_PATH").unwrap_or_default();
        (system_dirs(), llp.split(':').filter(|s| !s.is_empty()).map(PathBuf::from).collect())
    });
    let ctx = Ctx { arch, sys: sys.clone(), ld_library_path: llp.clone() };
    if multi {
        println!("{}:", file);
    }
    let origin = Path::new(file).canonicalize().ok().and_then(|p| p.parent().map(|p| p.to_path_buf())).unwrap_or_else(|| PathBuf::from("."));
    let interp = elf.interpreter.map(|s| s.to_string());
    let interp_base = interp.as_deref().map(|i| i.rsplit('/').next().unwrap_or(i).to_string());
    // the vDSO is mapped by the kernel; only meaningful where it exists
    if elf.header.e_type != goblin::elf::header::ET_REL && interp.is_some() {
        println!("\tlinux-vdso.so.1 (0x0000000000000000)");
    }
    let mut seen: HashSet<String> = HashSet::new();
    if let Some(b) = &interp_base {
        seen.insert(b.clone());
    }
    // queue of (soname, rpath, runpath) in breadth-first load order
    let rp = |e: &Elf, o: &Path| -> (Vec<PathBuf>, Vec<PathBuf>) {
        let rpath: Vec<PathBuf> = e.rpaths.iter().flat_map(|s| split_dirs(s, o, &ctx.arch)).collect();
        let runpath: Vec<PathBuf> = e.runpaths.iter().flat_map(|s| split_dirs(s, o, &ctx.arch)).collect();
        (rpath, runpath)
    };
    let (rpath0, runpath0) = rp(&elf, &origin);
    let mut queue: std::collections::VecDeque<(String, Vec<PathBuf>, Vec<PathBuf>)> = std::collections::VecDeque::new();
    for l in &elf.libraries {
        queue.push_back((l.to_string(), rpath0.clone(), runpath0.clone()));
    }
    while let Some((name, rpath, runpath)) = queue.pop_front() {
        if !seen.insert(name.clone()) {
            continue;
        }
        match find_lib(&name, &rpath, &runpath, &ctx) {
            Some(p) => {
                println!("\t{} => {} (0x0000000000000000)", name, p.display());
                if let Ok(d) = fs::read(&p) {
                    if let Ok(sub) = Elf::parse(&d) {
                        let o = p.canonicalize().ok().and_then(|x| x.parent().map(|x| x.to_path_buf())).unwrap_or_default();
                        let (r, ru) = rp(&sub, &o);
                        for l in &sub.libraries {
                            queue.push_back((l.to_string(), r.clone(), ru.clone()));
                        }
                    }
                }
            }
            None => println!("\t{} => not found", name),
        }
    }
    if let Some(i) = interp {
        println!("\t{} (0x0000000000000000)", i);
    }
    Ok(())
}

fn run() -> u8 {
    let args: Vec<String> = env::args().skip(1).collect();
    let mut files = Vec::new();
    let mut only_files = false;
    for a in &args {
        if only_files || a == "-" || !a.starts_with('-') {
            files.push(a.clone());
            continue;
        }
        match a.as_str() {
            "--" => only_files = true,
            "--help" => {
                print_help();
                return 0;
            }
            "--version" => {
                println!("ldd (uutils-extra) {}", VERSION);
                return 0;
            }
            "-v" | "--verbose" | "-u" | "--unused" | "-d" | "--data-relocs" | "-r" | "--function-relocs" => {}
            s => {
                eprintln!("ldd: unrecognized option `{}'", s);
                eprintln!("Try `ldd --help' for more information.");
                return (1) as u8;
            }
        }
    }
    if files.is_empty() {
        eprintln!("ldd: missing file arguments");
        eprintln!("Try `ldd --help' for more information.");
        return (1) as u8;
    }
    let multi = files.len() > 1;
    let mut code = 0;
    let mut cache = None;
    for f in &files {
        if let Err(e) = describe(f, multi, &mut cache) {
            if !e.is_empty() {
                // like the real ldd, a bare name is reported as ./name
                let shown = if f.contains('/') { f.clone() } else { format!("./{}", f) };
                eprintln!("ldd: {}: {}", shown, e);
            }
            code = 1;
        }
    }
    (code) as u8
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn globs() {
        assert!(glob_match("*.conf", "x86_64-linux-gnu.conf"));
        assert!(!glob_match("*.conf", "x.cfg"));
    }

    #[test]
    fn origin() {
        let a = Arch { class64: true, machine: 62 };
        assert_eq!(expand_origin("$ORIGIN/../lib", Path::new("/opt/x/bin"), &a), "/opt/x/bin/../lib");
        assert_eq!(expand_origin("/$LIB", Path::new("/"), &a), "/lib64");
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
