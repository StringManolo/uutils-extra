// tar - an archiver (create, extract, list) for ustar / GNU / pax archives.
//
// Pure Rust: gzip uses flate2 with its miniz_oxide backend, so no zlib is needed. bzip2 (-j),
// xz (-J) and zstd (--zstd) are handled, like GNU tar does, by running the `bzip2` / `xz` / `zstd` programs when they exist.
//
// No architecture- or libc-specific code is used: device numbers are encoded by hand, and
// ownership/timestamps go through std or portable libc calls.

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Seek, SeekFrom, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const BLOCK: usize = 512;

// ============================================================================================
// gzip
// ============================================================================================

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Multi-member gzip reader; anything after a member that is not another member is ignored.
struct GzReader<R: BufRead> {
    d: Option<flate2::bufread::GzDecoder<R>>,
}

impl<R: BufRead> Read for GzReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            let Some(d) = self.d.as_mut() else { return Ok(0) };
            let n = d.read(buf)?;
            if n > 0 || buf.is_empty() {
                return Ok(n);
            }
            let mut inner = self.d.take().unwrap().into_inner();
            if inner.fill_buf()?.first() == Some(&0x1f) {
                self.d = Some(flate2::bufread::GzDecoder::new(inner));
            } else {
                io::copy(&mut inner, &mut io::sink())?;
            }
        }
    }
}

// ============================================================================================
// Output sinks and input sources (plain, gzip, external compressor)
// ============================================================================================

enum Sink {
    Plain(Box<dyn Write>),
    Gz(Option<flate2::write::GzEncoder<Box<dyn Write>>>),
    Child(Option<std::process::Child>),
}

impl Sink {
    fn finish(&mut self) -> io::Result<()> {
        match self {
            Sink::Plain(w) => w.flush(),
            Sink::Gz(g) => match g.take() {
                Some(g) => g.finish()?.flush(),
                None => Ok(()),
            },
            Sink::Child(c) => {
                if let Some(mut ch) = c.take() {
                    drop(ch.stdin.take());
                    if !ch.wait()?.success() {
                        return Err(io::Error::other("compressor failed"));
                    }
                }
                Ok(())
            }
        }
    }
}

impl Write for Sink {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        match self {
            Sink::Plain(w) => w.write(buf),
            Sink::Gz(Some(g)) => g.write(buf),
            Sink::Child(Some(c)) => c.stdin.as_mut().unwrap().write(buf),
            _ => Err(io::Error::other("closed")),
        }
    }
    fn flush(&mut self) -> io::Result<()> {
        match self {
            Sink::Plain(w) => w.flush(),
            _ => Ok(()),
        }
    }
}

#[derive(Clone, Copy, PartialEq)]
enum Comp {
    None,
    Gzip,
    Bzip2,
    Xz,
    Zstd,
    Lzma,
    Lzip,
    Lzop,
    Compress,
}

fn comp_program(c: Comp) -> &'static str {
    match c {
        Comp::None => "cat",
        Comp::Gzip => "gzip",
        Comp::Bzip2 => "bzip2",
        Comp::Xz => "xz",
        Comp::Zstd => "zstd",
        Comp::Lzma => "lzma",
        Comp::Lzip => "lzip",
        Comp::Lzop => "lzop",
        Comp::Compress => "compress",
    }
}

fn fatal(msg: &str) -> ! {
    eprintln!("tar: {}", msg);
    std::process::exit(2);
}

/// Command for an external (de)compressor; `custom` is the value of -I and may carry arguments.
fn filter_command(comp: Comp, custom: Option<&str>, decompress: bool) -> (String, Command) {
    let mut words: Vec<&str> = custom.map(|p| p.split_whitespace().collect()).unwrap_or_default();
    if words.is_empty() {
        words = vec![comp_program(comp)];
    }
    let mut cmd = Command::new(words[0]);
    cmd.args(&words[1..]);
    if decompress {
        cmd.arg("-d");
    }
    (words[0].to_string(), cmd)
}

fn open_sink(file: Option<&str>, comp: Comp, custom: Option<&str>) -> Sink {
    let file = file.filter(|f| *f != "-");
    let handle = file.map(|f| File::create(f).unwrap_or_else(|e| fatal(&format!("{}: Cannot open: {}", f, io_msg(&e)))));
    if custom.is_none() && matches!(comp, Comp::None | Comp::Gzip) {
        let raw: Box<dyn Write> = match handle {
            Some(h) => Box::new(BufWriter::with_capacity(1 << 16, h)),
            None => Box::new(BufWriter::with_capacity(1 << 16, io::stdout())),
        };
        return match comp {
            Comp::Gzip => Sink::Gz(Some(flate2::write::GzEncoder::new(raw, flate2::Compression::default()))),
            _ => Sink::Plain(raw),
        };
    }
    let (prog, mut cmd) = filter_command(comp, custom, false);
    cmd.stdin(Stdio::piped()).stdout(handle.map_or_else(Stdio::inherit, Stdio::from));
    match cmd.spawn() {
        Ok(c) => Sink::Child(Some(c)),
        Err(e) => fatal(&format!("{}: Cannot exec: {}", prog, io_msg(&e))),
    }
}

struct Source {
    r: Box<dyn Read>,
    child: Option<std::process::Child>,
}

impl Source {
    /// Reads to the end (so gzip checks its CRC) and collects the decompressor's status.
    fn finish(mut self) -> io::Result<()> {
        io::copy(&mut self.r, &mut io::sink())?;
        if let Some(mut ch) = self.child.take() {
            if !ch.wait()?.success() {
                return Err(io::Error::other("Child returned a failure status"));
            }
        }
        Ok(())
    }
}

fn open_source(file: Option<&str>, forced: Comp, custom: Option<&str>) -> Source {
    let raw: Box<dyn Read + Send> = match file {
        None | Some("-") => Box::new(io::stdin()),
        Some(f) => match File::open(f) {
            Ok(h) => Box::new(h),
            Err(e) => fatal(&format!("{}: Cannot open: {}", f, io_msg(&e))),
        },
    };
    let mut br = BufReader::with_capacity(1 << 16, raw);
    // a pipe may deliver the magic number in pieces
    let mut head = [0u8; 6];
    let mut got = 0;
    while got < head.len() {
        match br.read(&mut head[got..]) {
            Ok(0) => break,
            Ok(n) => got += n,
            Err(e) => fatal(&format!("Cannot read: {}", io_msg(&e))),
        }
    }
    let head = head[..got].to_vec();
    let br = BufReader::with_capacity(1 << 16, io::Cursor::new(head.clone()).chain(br));
    let magic: [(&[u8], Comp); 7] = [
        (&[0x1f, 0x8b], Comp::Gzip),
        (b"BZh", Comp::Bzip2),
        (&[0xfd, b'7', b'z', b'X', b'Z', 0], Comp::Xz),
        (&[0x28, 0xb5, 0x2f, 0xfd], Comp::Zstd),
        (b"LZIP", Comp::Lzip),
        (&[0x89, b'L', b'Z', b'O'], Comp::Lzop),
        (&[0x1f, 0x9d], Comp::Compress),
    ];
    let mut comp = magic.iter().find(|(m, _)| head.starts_with(m)).map_or(Comp::None, |x| x.1);
    // .lzma has no magic number
    if comp == Comp::None && (forced == Comp::Lzma || file.is_some_and(|f| f.ends_with(".lzma"))) {
        comp = Comp::Lzma;
    }
    if custom.is_none() {
        match comp {
            Comp::None => return Source { r: Box::new(br), child: None },
            Comp::Gzip => return Source { r: Box::new(GzReader { d: Some(flate2::bufread::GzDecoder::new(br)) }), child: None },
            _ => {}
        }
    }
    // ncompress is often missing; gzip reads that format too
    let comp = if comp == Comp::Compress { Comp::Gzip } else { comp };
    let (prog, mut cmd) = filter_command(comp, custom, true);
    let mut child = match cmd.stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() {
        Ok(c) => c,
        Err(e) => fatal(&format!("{}: Cannot exec: {}", prog, io_msg(&e))),
    };
    let mut stdin = child.stdin.take().unwrap();
    let mut br = br;
    std::thread::spawn(move || {
        let _ = io::copy(&mut br, &mut stdin);
    });
    Source { r: Box::new(child.stdout.take().unwrap()), child: Some(child) }
}

fn io_msg(e: &io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

// ============================================================================================
// Tar headers
// ============================================================================================

#[derive(Clone, Default, Debug)]
struct Header {
    name: Vec<u8>,
    mode: u32,
    uid: u64,
    gid: u64,
    size: u64,
    mtime: i64,
    typeflag: u8,
    link: Vec<u8>,
    uname: String,
    gname: String,
    devmajor: u32,
    devminor: u32,
    /// (offset, length) of the stored pieces and the logical size of a sparse member
    sparse: Option<(Vec<(u64, u64)>, u64)>,
}

fn cstr(b: &[u8]) -> &[u8] {
    let end = b.iter().position(|&c| c == 0).unwrap_or(b.len());
    &b[..end]
}

fn parse_num(f: &[u8]) -> Option<i64> {
    if f.is_empty() {
        return Some(0);
    }
    if f[0] & 0x80 != 0 {
        // base-256 (GNU): big-endian two's complement
        let neg = f[0] & 0x40 != 0;
        let mut v: i64 = if neg { -1 } else { 0 };
        for (i, &b) in f.iter().enumerate() {
            let b = if i == 0 { b & 0x7f | if neg { 0x80 } else { 0 } } else { b };
            v = (v << 8) | b as i64;
        }
        return Some(v);
    }
    let s: Vec<u8> = f.iter().copied().skip_while(|&c| c == b' ').take_while(|&c| c != 0 && c != b' ').collect();
    if s.is_empty() {
        return Some(0);
    }
    let mut v: i64 = 0;
    for c in s {
        if !(b'0'..=b'7').contains(&c) {
            return None;
        }
        v = v.checked_mul(8)?.checked_add((c - b'0') as i64)?;
    }
    Some(v)
}

fn checksum_ok(b: &[u8; BLOCK]) -> bool {
    let stored = match parse_num(&b[148..156]) {
        Some(v) => v,
        None => return false,
    };
    let mut unsigned: i64 = 0;
    let mut signed: i64 = 0;
    for (i, &c) in b.iter().enumerate() {
        let c = if (148..156).contains(&i) { b' ' } else { c };
        unsigned += c as i64;
        signed += c as i8 as i64;
    }
    stored == unsigned || stored == signed
}

fn parse_header(b: &[u8; BLOCK]) -> io::Result<Header> {
    if !checksum_ok(b) {
        return Err(bad("This does not look like a tar archive"));
    }
    let num = |r: std::ops::Range<usize>| parse_num(&b[r]).ok_or_else(|| bad("Archive contains invalid numeric value"));
    let mut name = cstr(&b[0..100]).to_vec();
    let is_ustar = &b[257..262] == b"ustar";
    if is_ustar && &b[257..265] == b"ustar\x0000" {
        let prefix = cstr(&b[345..500]);
        if !prefix.is_empty() {
            let mut full = prefix.to_vec();
            full.push(b'/');
            full.extend_from_slice(&name);
            name = full;
        }
    }
    Ok(Header {
        name,
        mode: num(100..108)? as u32,
        uid: num(108..116)? as u64,
        gid: num(116..124)? as u64,
        size: num(124..136)? as u64,
        mtime: num(136..148)?,
        typeflag: b[156],
        link: cstr(&b[157..257]).to_vec(),
        uname: if is_ustar { String::from_utf8_lossy(cstr(&b[265..297])).into_owned() } else { String::new() },
        gname: if is_ustar { String::from_utf8_lossy(cstr(&b[297..329])).into_owned() } else { String::new() },
        devmajor: if is_ustar { num(329..337).unwrap_or(0) as u32 } else { 0 },
        devminor: if is_ustar { num(337..345).unwrap_or(0) as u32 } else { 0 },
        sparse: None,
    })
}

fn put_octal(dst: &mut [u8], v: u64) {
    let n = dst.len();
    let s = format!("{:0w$o}", v, w = n - 1);
    if s.len() < n {
        dst[..n - 1].copy_from_slice(s.as_bytes());
        dst[n - 1] = 0;
    } else {
        // does not fit: base-256
        dst.iter_mut().for_each(|x| *x = 0);
        let mut x = v;
        for i in (1..n).rev() {
            dst[i] = (x & 0xff) as u8;
            x >>= 8;
        }
        dst[0] = 0x80;
    }
}

fn put_signed(dst: &mut [u8], v: i64) {
    if v >= 0 {
        put_octal(dst, v as u64);
    } else {
        let n = dst.len();
        let mut x = v;
        for i in (1..n).rev() {
            dst[i] = (x & 0xff) as u8;
            x >>= 8;
        }
        dst[0] = 0xff;
    }
}

fn build_header(h: &Header, name_field: &[u8], link_field: &[u8]) -> [u8; BLOCK] {
    let mut b = [0u8; BLOCK];
    b[..name_field.len().min(100)].copy_from_slice(&name_field[..name_field.len().min(100)]);
    put_octal(&mut b[100..108], (h.mode & 0o7777) as u64);
    put_octal(&mut b[108..116], h.uid);
    put_octal(&mut b[116..124], h.gid);
    put_octal(&mut b[124..136], h.size);
    put_signed(&mut b[136..148], h.mtime);
    b[156] = h.typeflag;
    b[157..157 + link_field.len().min(100)].copy_from_slice(&link_field[..link_field.len().min(100)]);
    b[257..265].copy_from_slice(b"ustar  \0");
    let un = h.uname.as_bytes();
    b[265..265 + un.len().min(31)].copy_from_slice(&un[..un.len().min(31)]);
    let gn = h.gname.as_bytes();
    b[297..297 + gn.len().min(31)].copy_from_slice(&gn[..gn.len().min(31)]);
    if matches!(h.typeflag, b'3' | b'4') {
        put_octal(&mut b[329..337], h.devmajor as u64);
        put_octal(&mut b[337..345], h.devminor as u64);
    }
    b[148..156].copy_from_slice(b"        ");
    let sum: u32 = b.iter().map(|&c| c as u32).sum();
    let s = format!("{:06o}\0 ", sum);
    b[148..156].copy_from_slice(s.as_bytes());
    b
}

/// pax extended-header records.
fn parse_pax(data: &[u8]) -> Vec<(String, Vec<u8>)> {
    let mut out = Vec::new();
    let mut i = 0;
    while i < data.len() {
        let Some(sp) = data[i..].iter().position(|&c| c == b' ') else { break };
        let Ok(len) = std::str::from_utf8(&data[i..i + sp]).unwrap_or("").parse::<usize>() else { break };
        if len == 0 || i + len > data.len() {
            break;
        }
        let rec = &data[i + sp + 1..i + len];
        let rec = rec.strip_suffix(b"\n").unwrap_or(rec);
        if let Some(eq) = rec.iter().position(|&c| c == b'=') {
            out.push((String::from_utf8_lossy(&rec[..eq]).into_owned(), rec[eq + 1..].to_vec()));
        }
        i += len;
    }
    out
}

// ============================================================================================
// Options
// ============================================================================================

#[derive(Default)]
struct Cfg {
    mode: Option<char>,
    file: Option<String>,
    verbose: u8,
    comp: Option<Comp>,
    auto_compress: bool,
    dirs: Vec<PathBuf>,
    preserve: bool,
    same_owner: Option<bool>,
    keep_old: bool,
    no_mtime: bool,
    strip: usize,
    excludes: Vec<String>,
    to_stdout: bool,
    deref: bool,
    absolute: bool,
    no_recursion: bool,
    wildcards: bool,
    numeric_owner: bool,
    null: bool,
    totals: bool,
    one_fs: bool,
    remove_files: bool,
    names: Vec<(Option<PathBuf>, String)>,
    errors: u32,
    program: Option<String>,
    interactive: bool,
    verify: bool,
    ignore_zeros: bool,
    record: usize,
    owner: Option<(String, u64)>,
    group: Option<(String, u64)>,
    new_mode: Option<String>,
    new_mtime: Option<i64>,
    newer: Option<i64>,
    newer_mtime_only: bool,
    transforms: Vec<Transform>,
    show_transformed: bool,
    exclude_vcs: bool,
    exclude_backups: bool,
    exclude_caches: bool,
    skip_old: bool,
    keep_newer: bool,
    keep_dir_symlink: bool,
    one_top_level: Option<String>,
    checkpoint: u64,
    checkpoint_dot: bool,
    occurrence: Option<usize>,
    ignore_failed_read: bool,
    hard_deref: bool,
    atime_preserve: bool,
}

fn print_help() {
    println!(
        "Usage: tar [OPTION...] [FILE]...
Examine and manipulate archives (ustar / GNU / pax format).

Examples:
  tar -cf archive.tar foo bar   # Create archive.tar from files foo and bar.
  tar -tvf archive.tar          # List all files in archive.tar verbosely.
  tar -xf archive.tar           # Extract all files from archive.tar.

Main operation mode:
  -c, --create               create a new archive
  -t, --list                 list the contents of an archive
  -x, --extract, --get       extract files from an archive

Compression (gzip is built in; the others run the matching program):
  -z, --gzip, --gunzip       filter the archive through gzip
  -j, --bzip2                filter the archive through bzip2
  -J, --xz                   filter the archive through xz
      --zstd                 filter the archive through zstd
  -a, --auto-compress        use archive suffix to determine the compression program
  (compressed archives are recognised automatically when reading)

Device selection and switches:
  -f, --file=ARCHIVE         use archive file ('-' is stdin/stdout)
  -C, --directory=DIR        change to directory DIR
  -T, --files-from=FILE      get names to extract or create from FILE
      --null                 -T reads null-terminated names
  -h, --dereference          follow symlinks; archive the files they point to
  -P, --absolute-names       don't strip leading '/' from file names
      --no-recursion         avoid descending automatically in directories
      --one-file-system      stay in local file system when creating an archive
      --remove-files         remove files after adding them to the archive

Overwrite control:
  -k, --keep-old-files       don't replace existing files when extracting
      --overwrite            overwrite existing files (default)
  -m, --touch                don't extract file modified time
  -O, --to-stdout            extract files to standard output
  -p, --preserve-permissions, --same-permissions
                             extract information about file permissions
      --no-same-permissions  apply the user's umask when extracting permissions
      --same-owner           try extracting files with the same ownership as exists in the archive
      --no-same-owner        extract files as yourself
      --numeric-owner        always use numbers for user/group names
      --strip-components=NUMBER  strip NUMBER leading components from file names on extraction

Selecting members:
      --exclude=PATTERN      exclude files, given as a PATTERN
  -X, --exclude-from=FILE    exclude patterns listed in FILE
      --wildcards            member names are glob patterns
      --no-wildcards         member names are literal (default)

Informative output:
  -v, --verbose              verbosely list files processed
      --totals               print total bytes after processing the archive
  -V, --version              print program version
      --help                 give this help list

Also supported:
  -r -u -A -d --delete       append, update, concatenate, compare, delete
  -I PROG, --lzma --lzip --lzop -Z   other compressors
  -w -W -i -b N -N DATE      confirm, verify, ignore zeros, blocking factor, newer than
  --owner --group --mode --mtime --transform --show-transformed-names
  --exclude-vcs --exclude-backups --exclude-caches --skip-old-files --keep-newer-files
  --keep-directory-symlink --one-top-level --occurrence --checkpoint --ignore-failed-read"
    );
}

fn parse_args() -> Cfg {
    let mut c = Cfg { wildcards: false, ..Default::default() };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    let mut cur_dir: Option<PathBuf> = None;
    let mut only_names = false;
    let mut files_from: Vec<String> = Vec::new();
    let mut comp_set = false;

    // old-style bundle without '-': tar xzf archive.tar
    let mut old_args: Vec<String> = Vec::new();
    let mut args = args;
    if let Some(first) = args.first() {
        if !first.starts_with('-') && !first.is_empty() {
            let bundle = args.remove(0);
            for ch in bundle.chars() {
                old_args.push(format!("-{}", ch));
                if "fCTXbINHKgVF".contains(ch) {
                    if args.is_empty() {
                        fatal(&format!("option requires an argument -- '{}'", ch));
                    }
                    old_args.push(args.remove(0));
                }
            }
        }
    }
    let mut all: Vec<String> = old_args;
    all.append(&mut args);
    let args = all;

    let take = |i: &mut usize, name: &str| -> String {
        *i += 1;
        args.get(*i - 1).cloned().unwrap_or_else(|| fatal(&format!("option requires an argument -- '{}'", name)))
    };
    let set_mode = |c: &mut Cfg, m: char| {
        if let Some(old) = c.mode {
            if old != m {
                fatal("You may not specify more than one '-Acdtrux', '--delete' or '--test-label' option");
            }
        }
        c.mode = Some(m);
    };

    while i < args.len() {
        let a = args[i].clone();
        i += 1;
        if only_names || !a.starts_with('-') || a == "-" {
            c.names.push((cur_dir.clone(), a));
            continue;
        }
        if a == "--" {
            only_names = true;
            continue;
        }
        if let Some(long) = a.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n.to_string(), Some(v.to_string())),
                None => (long.to_string(), None),
            };
            let value = |i: &mut usize| -> String { inline.clone().unwrap_or_else(|| take(i, &name)) };
            match name.as_str() {
                "create" => set_mode(&mut c, 'c'),
                "extract" | "get" => set_mode(&mut c, 'x'),
                "list" => set_mode(&mut c, 't'),
                "file" => c.file = Some(value(&mut i)),
                "verbose" => c.verbose += 1,
                "gzip" | "gunzip" | "ungzip" => {
                    c.comp = Some(Comp::Gzip);
                    comp_set = true;
                }
                "bzip2" => c.comp = Some(Comp::Bzip2),
                "xz" => c.comp = Some(Comp::Xz),
                "zstd" => c.comp = Some(Comp::Zstd),
                "auto-compress" => c.auto_compress = true,
                "directory" => {
                    let d = PathBuf::from(value(&mut i));
                    cur_dir = Some(match &cur_dir {
                        Some(p) if d.is_relative() => p.join(d),
                        _ => d,
                    });
                    c.dirs.push(cur_dir.clone().unwrap());
                }
                "files-from" => files_from.push(value(&mut i)),
                "null" => c.null = true,
                "dereference" => c.deref = true,
                "absolute-names" => c.absolute = true,
                "no-recursion" => c.no_recursion = true,
                "recursion" => c.no_recursion = false,
                "one-file-system" => c.one_fs = true,
                "remove-files" => c.remove_files = true,
                "keep-old-files" => c.keep_old = true,
                "overwrite" | "unlink-first" | "overwrite-dir" | "no-overwrite-dir" | "seek" | "preserve-order" | "same-order"
                | "delay-directory-restore" | "no-delay-directory-restore" | "no-xattrs" | "no-acls" | "no-selinux" | "no-seek" => {}
                "no-same-permissions" => c.preserve = false,
                "sparse" => eprintln!("tar: warning: sparse creation is not supported; files are stored in full"),
                "blocking-factor" => c.record = blocking(&value(&mut i)),
                "xattrs" | "acls" | "selinux" => fatal(&format!("--{} is not supported", name)),
                "append" => set_mode(&mut c, 'r'),
                "update" => set_mode(&mut c, 'u'),
                "diff" | "compare" => set_mode(&mut c, 'd'),
                "delete" => set_mode(&mut c, 'D'),
                "catenate" | "concatenate" => set_mode(&mut c, 'A'),
                "use-compress-program" => c.program = Some(value(&mut i)),
                "lzma" => c.comp = Some(Comp::Lzma),
                "lzip" => c.comp = Some(Comp::Lzip),
                "lzop" => c.comp = Some(Comp::Lzop),
                "compress" | "uncompress" => c.comp = Some(Comp::Compress),
                "interactive" | "confirmation" => c.interactive = true,
                "verify" => c.verify = true,
                "ignore-zeros" => c.ignore_zeros = true,
                "owner" => c.owner = Some(owner_spec(&value(&mut i), "/etc/passwd")),
                "group" => c.group = Some(owner_spec(&value(&mut i), "/etc/group")),
                "mode" => {
                    let m = value(&mut i);
                    if apply_mode(&m, 0, false).is_none() {
                        fatal(&format!("{}: Invalid mode", m));
                    }
                    c.new_mode = Some(m);
                }
                "mtime" => c.new_mtime = Some(parse_date(&value(&mut i))),
                "newer" | "after-date" | "newer-mtime" => {
                    c.newer_mtime_only = name == "newer-mtime";
                    c.newer = Some(parse_date(&value(&mut i)));
                }
                "transform" | "xform" => c.transforms.extend(Transform::parse(&value(&mut i))),
                "show-transformed-names" | "show-stored-names" => c.show_transformed = true,
                "exclude-vcs" => c.exclude_vcs = true,
                "exclude-backups" => c.exclude_backups = true,
                "exclude-caches" => c.exclude_caches = true,
                "skip-old-files" => c.skip_old = true,
                "keep-newer-files" => c.keep_newer = true,
                "keep-directory-symlink" => c.keep_dir_symlink = true,
                "one-top-level" => c.one_top_level = Some(inline.clone().unwrap_or_default()),
                "checkpoint" => c.checkpoint = inline.as_deref().and_then(|v| v.parse().ok()).unwrap_or(10),
                "checkpoint-action" => {
                    let v = value(&mut i);
                    if v != "dot" && v != "." {
                        fatal(&format!("--checkpoint-action={} is not supported", v));
                    }
                    c.checkpoint_dot = true;
                }
                "occurrence" => c.occurrence = Some(inline.as_deref().and_then(|v| v.parse().ok()).unwrap_or(1)),
                "ignore-failed-read" => c.ignore_failed_read = true,
                "hard-dereference" => c.hard_deref = true,
                "atime-preserve" => c.atime_preserve = true,
                "sort" => {
                    let v = value(&mut i);
                    if v != "name" && v != "none" {
                        fatal(&format!("--sort={} is not supported", v));
                    }
                }
                "format" => {
                    let v = value(&mut i);
                    if v != "gnu" && v != "oldgnu" {
                        eprintln!("tar: warning: --format={} is not supported; writing GNU format", v);
                    }
                }
                "touch" => c.no_mtime = true,
                "to-stdout" => c.to_stdout = true,
                "preserve-permissions" | "same-permissions" => c.preserve = true,
                "same-owner" => c.same_owner = Some(true),
                "no-same-owner" => c.same_owner = Some(false),
                "numeric-owner" => c.numeric_owner = true,
                "strip-components" => {
                    let v = value(&mut i);
                    c.strip = v.parse().unwrap_or_else(|_| fatal(&format!("{}: Invalid number", v)));
                }
                "exclude" => c.excludes.push(value(&mut i)),
                "exclude-from" => {
                    let f = value(&mut i);
                    match fs::read_to_string(&f) {
                        Ok(s) => c.excludes.extend(s.lines().filter(|l| !l.is_empty()).map(String::from)),
                        Err(e) => fatal(&format!("{}: Cannot open: {}", f, io_msg(&e))),
                    }
                }
                "wildcards" => c.wildcards = true,
                "no-wildcards" => c.wildcards = false,
                "wildcards-match-slash" | "no-wildcards-match-slash" | "anchored" | "no-anchored" | "totals-format" | "force-local" | "no-ignore-command-error" => {}
                "totals" => c.totals = true,
                "warning" => {}
                "help" => {
                    print_help();
                    std::process::exit(0);
                }
                "version" => {
                    println!("tar (uutils-extra) {}", VERSION);
                    std::process::exit(0);
                }
                _ => fatal(&format!("unrecognized option '--{}'\nTry 'tar --help' for more information.", name)),
            }
            continue;
        }
        let chars: Vec<char> = a[1..].chars().collect();
        let mut j = 0;
        while j < chars.len() {
            let ch = chars[j];
            j += 1;
            let arg = |i: &mut usize, j: &mut usize| -> String {
                let rest: String = chars[*j..].iter().collect();
                *j = chars.len();
                if rest.is_empty() {
                    take(i, &ch.to_string())
                } else {
                    rest
                }
            };
            match ch {
                'c' => set_mode(&mut c, 'c'),
                'x' => set_mode(&mut c, 'x'),
                't' => set_mode(&mut c, 't'),
                'f' => c.file = Some(arg(&mut i, &mut j)),
                'v' => c.verbose += 1,
                'z' => {
                    c.comp = Some(Comp::Gzip);
                    comp_set = true;
                }
                'j' => c.comp = Some(Comp::Bzip2),
                'J' => c.comp = Some(Comp::Xz),
                'a' => c.auto_compress = true,
                'C' => {
                    let d = PathBuf::from(arg(&mut i, &mut j));
                    cur_dir = Some(match &cur_dir {
                        Some(p) if d.is_relative() => p.join(d),
                        _ => d,
                    });
                    c.dirs.push(cur_dir.clone().unwrap());
                }
                'T' => files_from.push(arg(&mut i, &mut j)),
                'X' => {
                    let f = arg(&mut i, &mut j);
                    match fs::read_to_string(&f) {
                        Ok(s) => c.excludes.extend(s.lines().filter(|l| !l.is_empty()).map(String::from)),
                        Err(e) => fatal(&format!("{}: Cannot open: {}", f, io_msg(&e))),
                    }
                }
                'h' => c.deref = true,
                'P' => c.absolute = true,
                'k' => c.keep_old = true,
                'm' => c.no_mtime = true,
                'O' => c.to_stdout = true,
                'p' | 's' => c.preserve = true,
                'S' => eprintln!("tar: warning: sparse creation is not supported; files are stored in full"),
                'l' | 'U' | 'B' | 'n' => {}
                'r' => set_mode(&mut c, 'r'),
                'u' => set_mode(&mut c, 'u'),
                'd' => set_mode(&mut c, 'd'),
                'A' => set_mode(&mut c, 'A'),
                'w' => c.interactive = true,
                'W' => c.verify = true,
                'i' => c.ignore_zeros = true,
                'b' => c.record = blocking(&arg(&mut i, &mut j)),
                'I' => c.program = Some(arg(&mut i, &mut j)),
                'Z' => c.comp = Some(Comp::Compress),
                'N' => c.newer = Some(parse_date(&arg(&mut i, &mut j))),
                'V' => {
                    println!("tar (uutils-extra) {}", VERSION);
                    std::process::exit(0);
                }
                _ => fatal(&format!("invalid option -- '{}'\nTry 'tar --help' for more information.", ch)),
            }
        }
    }
    let _ = comp_set;
    for f in files_from {
        let data = if f == "-" {
            let mut v = Vec::new();
            io::stdin().read_to_end(&mut v).ok();
            v
        } else {
            fs::read(&f).unwrap_or_else(|e| fatal(&format!("{}: Cannot open: {}", f, io_msg(&e))))
        };
        let sep = if c.null { 0 } else { b'\n' };
        for part in data.split(|&b| b == sep).filter(|p| !p.is_empty()) {
            c.names.push((cur_dir.clone(), String::from_utf8_lossy(part).into_owned()));
        }
    }
    if c.mode.is_none() {
        fatal("You must specify one of the '-Acdtrux', '--delete' or '--test-label' options\nTry 'tar --help' or 'tar --usage' for more information.");
    }
    if c.auto_compress && c.comp.is_none() {
        if let Some(f) = &c.file {
            let l = f.to_ascii_lowercase();
            c.comp = if l.ends_with(".gz") || l.ends_with(".tgz") {
                Some(Comp::Gzip)
            } else if l.ends_with(".bz2") || l.ends_with(".tbz") || l.ends_with(".tbz2") {
                Some(Comp::Bzip2)
            } else if l.ends_with(".xz") || l.ends_with(".txz") {
                Some(Comp::Xz)
            } else if l.ends_with(".zst") || l.ends_with(".tzst") {
                Some(Comp::Zstd)
            } else if l.ends_with(".lzma") {
                Some(Comp::Lzma)
            } else if l.ends_with(".lz") {
                Some(Comp::Lzip)
            } else if l.ends_with(".lzo") {
                Some(Comp::Lzop)
            } else {
                None
            };
        }
    }
    for d in &c.dirs {
        match fs::metadata(d) {
            Ok(m) if m.is_dir() => {}
            Ok(_) => fatal(&format!("{}: Cannot open: Not a directory", d.display())),
            Err(e) => fatal(&format!("{}: Cannot open: {}", d.display(), io_msg(&e))),
        }
    }
    c
}

// ============================================================================================
// Values of --owner, --mode, --mtime, --transform ...
// ============================================================================================

fn blocking(v: &str) -> usize {
    match v.parse::<usize>() {
        Ok(n) if n > 0 && n < (1 << 20) => n * BLOCK,
        _ => fatal(&format!("{}: Invalid blocking factor", v)),
    }
}

/// NAME, ID or NAME:ID
fn owner_spec(v: &str, db: &str) -> (String, u64) {
    let ids = load_ids(db);
    if let Some((n, id)) = v.split_once(':') {
        return (n.to_string(), id.parse().unwrap_or_else(|_| fatal(&format!("{}: Invalid owner or group ID", v))));
    }
    if let Ok(id) = v.parse::<u64>() {
        return (ids.get(&(id as u32)).cloned().unwrap_or_default(), id);
    }
    match ids.iter().find(|(_, n)| *n == v) {
        Some((id, _)) => (v.to_string(), *id as u64),
        None => fatal(&format!("{}: Invalid owner or group", v)),
    }
}

/// Octal or symbolic (u+x,go-w,a=rX) mode, as in chmod.
fn apply_mode(spec: &str, old: u32, is_dir: bool) -> Option<u32> {
    if let Ok(v) = u32::from_str_radix(spec, 8) {
        return (v <= 0o7777).then_some(v);
    }
    let mut mode = old;
    for clause in spec.split(',') {
        let op_at = clause.find(['+', '-', '='])?;
        let mut who = 0;
        for ch in clause[..op_at].chars() {
            who |= match ch {
                'u' => 0o4700,
                'g' => 0o2070,
                'o' => 0o1007,
                'a' => 0o7777,
                _ => return None,
            };
        }
        if who == 0 {
            who = 0o7777;
        }
        let mut bits = 0;
        for ch in clause[op_at + 1..].chars() {
            bits |= match ch {
                'r' => 0o444,
                'w' => 0o222,
                'x' => 0o111,
                'X' if is_dir || old & 0o111 != 0 => 0o111,
                'X' => 0,
                's' => 0o6000,
                't' => 0o1000,
                _ => return None,
            };
        }
        match &clause[op_at..op_at + 1] {
            "+" => mode |= bits & who,
            "-" => mode &= !(bits & who),
            _ => mode = (mode & !who) | (bits & who),
        }
    }
    Some(mode)
}

/// @SECONDS, YYYY-MM-DD[ HH:MM[:SS]][Z|UTC|+HH:MM], or the path of a reference file.
fn parse_date(v: &str) -> i64 {
    if let Some(n) = v.strip_prefix('@').and_then(|n| n.split('.').next()?.parse().ok()) {
        return n;
    }
    if v.starts_with('/') || v.starts_with('.') {
        match fs::metadata(v) {
            Ok(m) => return m.mtime(),
            Err(e) => fatal(&format!("{}: Cannot stat: {}", v, io_msg(&e))),
        }
    }
    let re = regex::Regex::new(r"^(\d{4})-(\d\d?)-(\d\d?)(?:[ T](\d\d?):(\d\d)(?::(\d\d))?)?\s*(Z|UTC|GMT|[+-]\d\d:?\d\d)?$").unwrap();
    let Some(m) = re.captures(v) else { fatal(&format!("{}: Unsupported date format", v)) };
    let n = |i: usize| m.get(i).map_or(0, |x| x.as_str().parse::<i32>().unwrap_or(0));
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    tm.tm_year = n(1) - 1900;
    tm.tm_mon = n(2) - 1;
    tm.tm_mday = n(3);
    tm.tm_hour = n(4);
    tm.tm_min = n(5);
    tm.tm_sec = n(6);
    tm.tm_isdst = -1;
    match m.get(7).map(|z| z.as_str()) {
        None => unsafe { libc::mktime(&mut tm) as i64 },
        Some(z) => {
            let utc = unsafe { libc::timegm(&mut tm) as i64 };
            if z.starts_with(['+', '-']) {
                let d: String = z[1..].chars().filter(|c| *c != ':').collect();
                let d: i64 = d.parse().unwrap_or(0);
                let off = (d / 100) * 3600 + (d % 100) * 60;
                if z.starts_with('+') { utc - off } else { utc + off }
            } else {
                utc
            }
        }
    }
}

/// One sed-style `s/regex/replacement/flags` expression.
struct Transform {
    re: regex::bytes::Regex,
    with: Vec<u8>,
    global: bool,
    nth: usize,
    names: bool,
    symlinks: bool,
    hardlinks: bool,
}

fn basic_to_extended(p: &str) -> String {
    let mut out = String::new();
    let mut it = p.chars();
    let mut in_set = false;
    while let Some(ch) = it.next() {
        if in_set {
            if ch == '\\' || ch == '[' && !out.ends_with('[') {
                out.push('\\');
            }
            out.push(ch);
            in_set = ch != ']';
            continue;
        }
        match ch {
            '[' => {
                in_set = true;
                out.push(ch);
            }
            '\\' => match it.next() {
                Some(n @ ('(' | ')' | '{' | '}' | '+' | '?' | '|')) => out.push(n),
                Some(n) => {
                    out.push('\\');
                    out.push(n);
                }
                None => out.push_str("\\\\"),
            },
            '(' | ')' | '{' | '}' | '+' | '?' | '|' => {
                out.push('\\');
                out.push(ch);
            }
            _ => out.push(ch),
        }
    }
    out
}

impl Transform {
    fn parse(expr: &str) -> Vec<Transform> {
        let invalid = || -> ! { fatal(&format!("Invalid transform expression: {}", expr)) };
        let mut out = Vec::new();
        let mut it = expr.chars().peekable();
        while it.peek().is_some() {
            if it.next() != Some('s') {
                invalid();
            }
            let Some(delim) = it.next() else { invalid() };
            let mut part = || {
                let mut s = String::new();
                loop {
                    match it.next() {
                        Some(c) if c == delim => return s,
                        Some('\\') => match it.next() {
                            Some(n) if n == delim => s.push(n),
                            Some(n) => {
                                s.push('\\');
                                s.push(n);
                            }
                            None => invalid(),
                        },
                        Some(c) => s.push(c),
                        None => invalid(),
                    }
                }
            };
            let pat = part();
            let rep = part();
            let (mut global, mut icase, mut extended, mut nth) = (false, false, false, 0);
            let (mut names, mut symlinks, mut hardlinks) = (true, true, true);
            for f in it.by_ref() {
                match f {
                    ';' => break,
                    'g' => global = true,
                    'i' => icase = true,
                    'x' => extended = true,
                    '0'..='9' => nth = nth * 10 + f.to_digit(10).unwrap() as usize,
                    'r' => names = true,
                    'R' => names = false,
                    's' => symlinks = true,
                    'S' => symlinks = false,
                    'h' => hardlinks = true,
                    'H' => hardlinks = false,
                    _ => invalid(),
                }
            }
            let pat = if extended { pat } else { basic_to_extended(&pat) };
            let Ok(re) = regex::bytes::RegexBuilder::new(&pat).case_insensitive(icase).build() else { invalid() };
            // translate \1 and & into the regex crate's syntax
            let mut with = String::new();
            let mut r = rep.chars();
            while let Some(c) = r.next() {
                match c {
                    '&' => with.push_str("${0}"),
                    '$' => with.push_str("$$"),
                    '\\' => match r.next() {
                        Some(d @ '0'..='9') => with.push_str(&format!("${{{}}}", d)),
                        Some('n') => with.push('\n'),
                        Some(o) => with.push(o),
                        None => with.push('\\'),
                    },
                    _ => with.push(c),
                }
            }
            out.push(Transform { re, with: with.into_bytes(), global, nth, names, symlinks, hardlinks });
        }
        out
    }

    fn apply(&self, s: &[u8]) -> Vec<u8> {
        if self.nth <= 1 {
            let limit = if self.global { 0 } else { 1 };
            return self.re.replacen(s, limit, &self.with[..]).into_owned();
        }
        let mut out = Vec::new();
        let mut last = 0;
        for (k, m) in self.re.captures_iter(s).enumerate() {
            if k + 1 == self.nth || self.global && k + 1 > self.nth {
                let all = m.get(0).unwrap();
                out.extend_from_slice(&s[last..all.start()]);
                m.expand(&self.with, &mut out);
                last = all.end();
            }
        }
        out.extend_from_slice(&s[last..]);
        out
    }
}

/// kind: 'r' member name, 's' symlink target, 'h' hard link target
fn transformed(c: &Cfg, name: &[u8], kind: char) -> Vec<u8> {
    let mut out = name.to_vec();
    for t in &c.transforms {
        if match kind {
            'r' => t.names,
            's' => t.symlinks,
            _ => t.hardlinks,
        } {
            out = t.apply(&out);
        }
    }
    out
}

/// -w
fn confirm(c: &Cfg, what: &str, name: &[u8]) -> bool {
    if !c.interactive {
        return true;
    }
    eprint!("{} '{}'? ", what, String::from_utf8_lossy(name));
    let mut answer = String::new();
    let archive_on_stdin = !matches!(c.mode, Some('c')) && matches!(c.file.as_deref(), None | Some("-"));
    let read = if archive_on_stdin {
        File::open("/dev/tty").and_then(|t| BufReader::new(t).read_line(&mut answer))
    } else {
        io::stdin().read_line(&mut answer)
    };
    read.is_ok() && answer.trim_start().starts_with(['y', 'Y'])
}

fn checkpoint(c: &Cfg, records: u64, last: &mut u64, what: &str) {
    while c.checkpoint > 0 && records >= *last + c.checkpoint {
        *last += c.checkpoint;
        if c.checkpoint_dot {
            eprint!(".");
        } else {
            eprintln!("tar: {} checkpoint {}", what, last);
        }
    }
}

// ============================================================================================
// Name handling, patterns, users/groups
// ============================================================================================

fn glob(p: &[u8], s: &[u8]) -> bool {
    let (mut pi, mut si, mut star, mut mark) = (0usize, 0usize, usize::MAX, 0usize);
    while si < s.len() {
        if pi < p.len() && p[pi] == b'*' {
            star = pi;
            mark = si;
            pi += 1;
        } else if pi < p.len() && (p[pi] == b'?' || (p[pi] == b'\\' && pi + 1 < p.len() && p[pi + 1] == s[si]) || p[pi] == s[si]) {
            if p[pi] == b'\\' && pi + 1 < p.len() {
                pi += 1;
            }
            pi += 1;
            si += 1;
        } else if pi < p.len() && p[pi] == b'[' {
            if let Some(end) = p[pi + 1..].iter().position(|&c| c == b']').map(|e| pi + 1 + e) {
                let set = &p[pi + 1..end];
                let (neg, set) = match set.first() {
                    Some(b'!') | Some(b'^') => (true, &set[1..]),
                    _ => (false, set),
                };
                let mut ok = false;
                let mut k = 0;
                while k < set.len() {
                    if k + 2 < set.len() && set[k + 1] == b'-' {
                        ok |= set[k] <= s[si] && s[si] <= set[k + 2];
                        k += 3;
                    } else {
                        ok |= set[k] == s[si];
                        k += 1;
                    }
                }
                if ok != neg {
                    pi = end + 1;
                    si += 1;
                    continue;
                }
            }
            if star != usize::MAX {
                pi = star + 1;
                mark += 1;
                si = mark;
            } else {
                return false;
            }
        } else if star != usize::MAX {
            pi = star + 1;
            mark += 1;
            si = mark;
        } else {
            return false;
        }
    }
    while pi < p.len() && p[pi] == b'*' {
        pi += 1;
    }
    pi == p.len()
}

/// --exclude semantics: the pattern may match the whole name or any suffix after a '/'.
fn excluded(c: &Cfg, name: &[u8]) -> bool {
    let name = if name.len() > 1 { name.strip_suffix(b"/").unwrap_or(name) } else { name };
    c.excludes.iter().any(|pat| {
        let p = pat.as_bytes();
        if glob(p, name) {
            return true;
        }
        // match against every suffix that starts after a slash, and every leading directory
        let mut start = 0;
        while let Some(k) = name[start..].iter().position(|&b| b == b'/') {
            start += k + 1;
            if glob(p, &name[start..]) {
                return true;
            }
        }
        let mut end = 0;
        while let Some(k) = name[end..].iter().position(|&b| b == b'/') {
            end += k;
            if glob(p, &name[..end]) {
                return true;
            }
            end += 1;
        }
        false
    })
}

fn wanted(c: &Cfg, name: &[u8], seen: &mut HashSet<usize>) -> bool {
    if excluded(c, name) {
        return false;
    }
    if c.names.is_empty() {
        return true;
    }
    let n = name.strip_suffix(b"/").unwrap_or(name);
    for (idx, (_, pat)) in c.names.iter().enumerate() {
        let p = pat.as_bytes();
        let p = p.strip_suffix(b"/").unwrap_or(p);
        let hit = if c.wildcards {
            glob(p, n) || (n.len() > p.len() && n[p.len()] == b'/' && glob(p, &n[..p.len()]))
        } else {
            n == p || (n.len() > p.len() && n.starts_with(p) && n[p.len()] == b'/')
        };
        if hit {
            seen.insert(idx);
            return true;
        }
    }
    false
}

struct Ids {
    users: Option<HashMap<u32, String>>,
    groups: Option<HashMap<u32, String>>,
}

fn load_ids(path: &str) -> HashMap<u32, String> {
    let mut m = HashMap::new();
    if let Ok(s) = fs::read_to_string(path) {
        for l in s.lines() {
            let f: Vec<&str> = l.split(':').collect();
            if f.len() >= 3 {
                if let Ok(id) = f[2].parse() {
                    m.entry(id).or_insert_with(|| f[0].to_string());
                }
            }
        }
    }
    m
}

impl Ids {
    fn user(&mut self, id: u32) -> String {
        self.users.get_or_insert_with(|| load_ids("/etc/passwd")).get(&id).cloned().unwrap_or_default()
    }
    fn group(&mut self, id: u32) -> String {
        self.groups.get_or_insert_with(|| load_ids("/etc/group")).get(&id).cloned().unwrap_or_default()
    }
}

fn strftime(fmt: &str, secs: i64) -> String {
    let t = secs as libc::time_t;
    let mut tm: libc::tm = unsafe { std::mem::zeroed() };
    unsafe {
        libc::localtime_r(&t, &mut tm);
    }
    let f = CString::new(fmt).unwrap();
    let mut buf = vec![0u8; 64];
    let n = unsafe { libc::strftime(buf.as_mut_ptr() as *mut libc::c_char, buf.len(), f.as_ptr(), &tm) };
    buf.truncate(n);
    String::from_utf8_lossy(&buf).into_owned()
}

fn mode_string(h: &Header, hardlink: bool) -> String {
    let t = match h.typeflag {
        b'5' => 'd',
        b'2' => 'l',
        b'1' => 'h',
        b'3' => 'c',
        b'4' => 'b',
        b'6' => 'p',
        _ => '-',
    };
    let _ = hardlink;
    let m = h.mode;
    let mut s = String::new();
    s.push(t);
    let bit = |mask: u32, ch: char| if m & mask != 0 { ch } else { '-' };
    s.push(bit(0o400, 'r'));
    s.push(bit(0o200, 'w'));
    s.push(match (m & 0o100 != 0, m & 0o4000 != 0) {
        (true, true) => 's',
        (false, true) => 'S',
        (true, false) => 'x',
        _ => '-',
    });
    s.push(bit(0o040, 'r'));
    s.push(bit(0o020, 'w'));
    s.push(match (m & 0o010 != 0, m & 0o2000 != 0) {
        (true, true) => 's',
        (false, true) => 'S',
        (true, false) => 'x',
        _ => '-',
    });
    s.push(bit(0o004, 'r'));
    s.push(bit(0o002, 'w'));
    s.push(match (m & 0o001 != 0, m & 0o1000 != 0) {
        (true, true) => 't',
        (false, true) => 'T',
        (true, false) => 'x',
        _ => '-',
    });
    s
}

fn lossy(b: &[u8]) -> String {
    String::from_utf8_lossy(b).into_owned()
}

// ============================================================================================
// Create
// ============================================================================================

struct Creator<'a> {
    c: &'a mut Cfg,
    out: Sink,
    ids: Ids,
    hard: HashMap<(u64, u64), Vec<u8>>,
    archive_id: Option<(u64, u64)>,
    bytes: u64,
    verbose_to_stderr: bool,
    /// --remove-files: deleted only once the archive has been written completely
    remove: Vec<(PathBuf, bool)>,
    /// -u: newest mtime of each member already in the archive
    newest: HashMap<Vec<u8>, i64>,
    checkpointed: u64,
}

impl<'a> Creator<'a> {
    fn write(&mut self, data: &[u8]) {
        if let Err(e) = self.out.write_all(data) {
            fatal(&format!("Error writing archive: {}", io_msg(&e)));
        }
        self.bytes += data.len() as u64;
        checkpoint(self.c, self.bytes / self.c.record as u64, &mut self.checkpointed, "Write");
    }

    fn long_entry(&mut self, kind: u8, data: &[u8]) {
        let mut d = data.to_vec();
        d.push(0);
        let h = Header { name: b"././@LongLink".to_vec(), size: d.len() as u64, typeflag: kind, ..Default::default() };
        let hb = build_header(&h, &h.name, b"");
        self.write(&hb);
        self.write(&d);
        let pad = (BLOCK - d.len() % BLOCK) % BLOCK;
        self.write(&vec![0u8; pad]);
    }

    fn archive(&mut self, fs_path: &Path, member: &[u8], top: bool, start_dev: u64) {
        let meta: Metadata = match if self.c.deref { fs::metadata(fs_path) } else { fs::symlink_metadata(fs_path) } {
            Ok(m) => m,
            Err(e) => {
                eprintln!("tar: {}: Cannot stat: {}", fs_path.display(), io_msg(&e));
                if !self.c.ignore_failed_read {
                    self.c.errors += 1;
                }
                return;
            }
        };
        if Some((meta.dev(), meta.ino())) == self.archive_id {
            eprintln!("tar: {}: file is the archive; not dumped", fs_path.display());
            return;
        }
        // member name: drop leading '/' (and "./" is kept as given), directories end in '/'
        let mut name = member.to_vec();
        if !self.c.absolute {
            let stripped: Vec<u8> = {
                let mut s = &name[..];
                while s.first() == Some(&b'/') {
                    s = &s[1..];
                }
                s.to_vec()
            };
            if stripped.len() != name.len() && top {
                eprintln!("tar: Removing leading `/' from member names");
            }
            name = stripped;
            if name.is_empty() {
                name = b".".to_vec();
            }
        }
        let base_name = fs_path.file_name().map(|n| n.as_bytes()).unwrap_or_default();
        if excluded(self.c, &name)
            || !top && self.c.exclude_vcs && [&b".git"[..], b".svn", b".hg", b".bzr", b"CVS", b"RCS", b"SCCS", b"_darcs", b".gitignore", b".gitmodules", b".gitattributes", b".cvsignore", b".hgignore", b".bzrignore"].contains(&base_name)
            || !top && self.c.exclude_backups && (base_name.ends_with(b"~") || base_name.starts_with(b".#") || base_name.starts_with(b"#") && base_name.ends_with(b"#"))
        {
            return;
        }
        let ft = meta.file_type();
        let mut h = Header {
            name: name.clone(),
            mode: meta.mode() & 0o7777,
            uid: meta.uid() as u64,
            gid: meta.gid() as u64,
            size: 0,
            mtime: meta.mtime(),
            typeflag: b'0',
            uname: self.ids.user(meta.uid()),
            gname: self.ids.group(meta.gid()),
            ..Default::default()
        };
        let mut link: Vec<u8> = Vec::new();
        let mut data_path: Option<PathBuf> = None;
        if ft.is_dir() {
            h.typeflag = b'5';
            if !h.name.ends_with(b"/") {
                h.name.push(b'/');
            }
        } else if ft.is_symlink() {
            h.typeflag = b'2';
            link = fs::read_link(fs_path).map(|p| p.into_os_string().into_vec()).unwrap_or_default();
        } else if ft.is_file() {
            if meta.nlink() > 1 && !self.c.hard_deref {
                if let Some(first) = self.hard.get(&(meta.dev(), meta.ino())) {
                    h.typeflag = b'1';
                    link = first.clone();
                } else {
                    self.hard.insert((meta.dev(), meta.ino()), name.clone());
                }
            }
            if h.typeflag == b'0' {
                h.size = meta.len();
                data_path = Some(fs_path.to_path_buf());
            }
        } else if ft.is_char_device() || ft.is_block_device() {
            h.typeflag = if ft.is_char_device() { b'3' } else { b'4' };
            let dev = meta.rdev();
            h.devmajor = (((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff)) as u32;
            h.devminor = ((dev & 0xff) | ((dev >> 12) & !0xff)) as u32;
        } else if ft.is_fifo() {
            h.typeflag = b'6';
        } else {
            eprintln!("tar: {}: socket ignored", fs_path.display());
            return;
        }
        // --newer skips unchanged files, -u those already up to date; directories are still walked
        let mut stored = transformed(self.c, &h.name, 'r');
        if stored.is_empty() {
            stored = h.name.clone();
        }
        let old = !ft.is_dir() && self.c.newer.is_some_and(|t| meta.mtime() <= t && (self.c.newer_mtime_only || meta.ctime() <= t));
        let current = self.newest.get(&stored).is_some_and(|&t| meta.mtime() <= t);
        let mut emit = !old && !current;
        if emit && !confirm(self.c, "add", &h.name) {
            return;
        }
        // open before writing the header, so that an unreadable file leaves no bogus member
        let mut data: Option<File> = None;
        if let (true, Some(p)) = (emit, &data_path) {
            match File::open(p) {
                Ok(f) => data = Some(f),
                Err(e) => {
                    eprintln!("tar: {}: Cannot open: {}", p.display(), io_msg(&e));
                    if !self.c.ignore_failed_read {
                        self.c.errors += 1;
                    }
                    self.hard.remove(&(meta.dev(), meta.ino()));
                    emit = false;
                }
            }
            if !emit {
                return;
            }
        }
        let errors_before = self.c.errors;
        if emit {
            h.name = stored;
            if !link.is_empty() {
                link = transformed(self.c, &link, if ft.is_symlink() { 's' } else { 'h' });
            }
            if let Some((n, id)) = &self.c.owner {
                h.uname = n.clone();
                h.uid = *id;
            }
            if let Some((n, id)) = &self.c.group {
                h.gname = n.clone();
                h.gid = *id;
            }
            if self.c.numeric_owner {
                h.uname.clear();
                h.gname.clear();
            }
            if let Some(m) = &self.c.new_mode {
                h.mode = apply_mode(m, h.mode, ft.is_dir()).unwrap_or(h.mode);
            }
            if let Some(t) = self.c.new_mtime {
                h.mtime = t;
            }
            // long names are carried by GNU 'L'/'K' entries
            if h.name.len() > 100 {
                let n = h.name.clone();
                self.long_entry(b'L', &n);
            }
            if link.len() > 100 {
                let l = link.clone();
                self.long_entry(b'K', &l);
            }
            let hb = build_header(&h, &h.name, &link);
            self.write(&hb);
            if self.c.verbose > 0 {
                let line = lossy(&h.name);
                if self.verbose_to_stderr {
                    eprintln!("{}", line);
                } else {
                    println!("{}", line);
                }
            }
            if let (Some(f), Some(p)) = (data, &data_path) {
                self.copy_file(f, p, h.size);
                if self.c.atime_preserve {
                    set_atime(p, meta.atime());
                }
            }
        }
        let cache_tag = ft.is_dir() && self.c.exclude_caches && fs::read(fs_path.join("CACHEDIR.TAG")).is_ok_and(|d| d.starts_with(b"Signature: 8a477f597d28d172789f06886806bc55"));
        if ft.is_dir() && !self.c.no_recursion && !(self.c.one_fs && !top && meta.dev() != start_dev) {
            let mut entries: Vec<OsString> = match fs::read_dir(fs_path) {
                Ok(rd) => rd.flatten().map(|e| e.file_name()).collect(),
                Err(e) => {
                    eprintln!("tar: {}: Cannot open: {}", fs_path.display(), io_msg(&e));
                    self.c.errors += 1;
                    return;
                }
            };
            entries.sort();
            let mut base = name.clone();
            if !base.ends_with(b"/") {
                base.push(b'/');
            }
            if cache_tag {
                entries.retain(|e| e == "CACHEDIR.TAG");
            }
            for e in entries {
                let mut child = base.clone();
                child.extend_from_slice(e.as_bytes());
                self.archive(&fs_path.join(&e), &child, false, if top { meta.dev() } else { start_dev });
            }
        }
        if self.c.remove_files && self.c.errors == errors_before {
            self.remove.push((fs_path.to_path_buf(), ft.is_dir()));
        }
    }

    fn copy_file(&mut self, mut f: File, p: &Path, size: u64) {
        let mut left = size;
        let mut buf = vec![0u8; 1 << 16];
        while left > 0 {
            let want = (buf.len() as u64).min(left) as usize;
            match f.read(&mut buf[..want]) {
                Ok(0) => {
                    eprintln!("tar: {}: File shrank by {} bytes; padding with zeros", p.display(), left);
                    self.c.errors += 1;
                    let z = vec![0u8; left as usize];
                    self.write(&z);
                    left = 0;
                }
                Ok(n) => {
                    let chunk = buf[..n].to_vec();
                    self.write(&chunk);
                    left -= n as u64;
                }
                Err(e) => {
                    eprintln!("tar: {}: Read error: {}", p.display(), io_msg(&e));
                    self.c.errors += 1;
                    let z = vec![0u8; left as usize];
                    self.write(&z);
                    left = 0;
                }
            }
        }
        let pad = (BLOCK - (size as usize) % BLOCK) % BLOCK;
        self.write(&vec![0u8; pad]);
    }
}

/// -c, -r and -u
fn do_create(c: &mut Cfg) {
    let mode = c.mode.unwrap_or('c');
    if c.names.is_empty() {
        if mode != 'c' {
            return;
        }
        fatal("Cowardly refusing to create an empty archive\nTry 'tar --help' or 'tar --usage' for more information.");
    }
    let comp = c.comp.unwrap_or(Comp::None);
    let file = c.file.clone();
    let to_stdout = matches!(file.as_deref(), None | Some("-"));
    let mut newest = HashMap::new();
    let mut start = 0;
    let out = if mode == 'c' {
        open_sink(file.as_deref(), comp, c.program.as_deref())
    } else {
        if to_stdout || c.comp.is_some() || c.program.is_some() {
            fatal("Cannot update compressed archives or standard input");
        }
        let path = file.as_deref().unwrap();
        let mut members = Vec::new();
        start = archive_end(c, path, &mut members);
        if mode == 'u' {
            for (name, mtime) in members {
                let t = newest.entry(name).or_insert(mtime);
                *t = mtime.max(*t);
            }
        }
        let opened = fs::OpenOptions::new().write(true).create(true).truncate(false).open(path).and_then(|mut f| {
            f.set_len(start)?;
            f.seek(SeekFrom::End(0))?;
            Ok(f)
        });
        match opened {
            Ok(f) => Sink::Plain(Box::new(BufWriter::with_capacity(1 << 16, f))),
            Err(e) => fatal(&format!("{}: Cannot open: {}", path, io_msg(&e))),
        }
    };
    let archive_id = file.as_deref().filter(|f| *f != "-").and_then(|f| fs::metadata(f).ok()).map(|m| (m.dev(), m.ino()));
    let names = std::mem::take(&mut c.names);
    let mut cr = Creator { c, out, ids: Ids { users: None, groups: None }, hard: HashMap::new(), archive_id, bytes: start, verbose_to_stderr: to_stdout, remove: Vec::new(), newest, checkpointed: 0 };
    for (dir, name) in &names {
        let fs_path = match dir {
            Some(d) => d.join(name),
            None => PathBuf::from(name),
        };
        cr.archive(&fs_path, name.as_bytes(), true, 0);
    }
    // end of archive: two zero blocks, padded to a whole record
    cr.write(&[0u8; BLOCK * 2]);
    let rec = cr.c.record;
    let pad = (rec - (cr.bytes as usize % rec)) % rec;
    if pad > 0 {
        cr.write(&vec![0u8; pad]);
    }
    if let Err(e) = cr.out.finish() {
        fatal(&format!("Error writing archive: {}", io_msg(&e)));
    }
    if cr.c.totals {
        eprintln!("Total bytes written: {} ({})", cr.bytes, human(cr.bytes));
    }
    if cr.c.verify {
        if to_stdout || cr.c.comp.is_some() || cr.c.program.is_some() {
            fatal("Cannot verify compressed or stdout/stdin archives");
        }
        cr.c.names = names;
        cr.c.mode = Some('d');
        do_read(cr.c);
        cr.c.names.clear();
    }
    for (path, is_dir) in &cr.remove {
        let res = if *is_dir { fs::remove_dir(path) } else { fs::remove_file(path) };
        if let Err(e) = res {
            eprintln!("tar: {}: Cannot remove: {}", path.display(), io_msg(&e));
            cr.c.errors += 1;
        }
    }
}

fn human(n: u64) -> String {
    let units = ["B", "KiB", "MiB", "GiB", "TiB"];
    let mut v = n as f64;
    let mut u = 0;
    while v >= 1024.0 && u < 4 {
        v /= 1024.0;
        u += 1;
    }
    if u == 0 {
        format!("{}B", n)
    } else {
        format!("{:.0}{}", v, units[u])
    }
}

// ============================================================================================
// Extract / list
// ============================================================================================

fn read_block(r: &mut dyn Read, b: &mut [u8; BLOCK]) -> io::Result<bool> {
    let mut got = 0;
    while got < BLOCK {
        let n = r.read(&mut b[got..])?;
        if n == 0 {
            if got == 0 {
                return Ok(false);
            }
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Unexpected EOF in archive"));
        }
        got += n;
    }
    Ok(true)
}

fn skip(r: &mut dyn Read, mut n: u64) -> io::Result<()> {
    let mut buf = [0u8; 1 << 14];
    while n > 0 {
        let want = (buf.len() as u64).min(n) as usize;
        let got = r.read(&mut buf[..want])?;
        if got == 0 {
            return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Unexpected EOF in archive"));
        }
        n -= got as u64;
    }
    Ok(())
}

fn strip_name(c: &Cfg, name: &[u8]) -> Option<Vec<u8>> {
    let mut parts: Vec<&[u8]> = name.split(|&b| b == b'/').filter(|p| !p.is_empty() && *p != b".").collect();
    if parts.len() <= c.strip {
        return None;
    }
    parts.drain(..c.strip);
    // no trailing slash: "link/" would make the system follow a symlink
    Some(parts.join(&b'/'))
}

fn padded(n: u64) -> u64 {
    n.div_ceil(BLOCK as u64).saturating_mul(BLOCK as u64)
}

struct Members {
    zeros: u32,
    global: Vec<(String, Vec<u8>)>,
    ignore_zeros: bool,
    first: bool,
    /// bytes consumed so far, and the offset just past the last complete member
    pos: u64,
    end: u64,
}

struct Member {
    h: Header,
    /// every header byte of this member, for --delete and -A
    raw: Vec<u8>,
    /// bytes of body (with padding) still to be read
    body: u64,
}

impl Members {
    fn new(ignore_zeros: bool) -> Self {
        Members { zeros: 0, global: Vec::new(), ignore_zeros, first: true, pos: 0, end: 0 }
    }

    fn block(&mut self, r: &mut dyn Read, b: &mut [u8; BLOCK], raw: &mut Vec<u8>) -> io::Result<bool> {
        let got = read_block(r, b)?;
        if got {
            self.pos += BLOCK as u64;
            raw.extend_from_slice(b);
        }
        Ok(got)
    }

    fn next(&mut self, r: &mut dyn Read) -> io::Result<Option<Member>> {
        let mut block = [0u8; BLOCK];
        let mut raw = Vec::new();
        let (mut long_name, mut long_link) = (None, None);
        let mut pax: Vec<(String, Vec<u8>)> = Vec::new();
        loop {
            if !self.block(r, &mut block, &mut raw)? {
                return Ok(None);
            }
            if block.iter().all(|&b| b == 0) {
                raw.truncate(raw.len() - BLOCK);
                self.zeros += 1;
                if self.zeros >= 2 && !self.ignore_zeros {
                    return Ok(None);
                }
                continue;
            }
            self.zeros = 0;
            let mut h = match parse_header(&block) {
                Ok(h) => h,
                Err(e) if self.first => return Err(e),
                Err(_) => return Err(bad("Damaged header in archive")),
            };
            self.first = false;
            if matches!(h.typeflag, b'L' | b'K' | b'x' | b'g') {
                if h.size > (1 << 26) {
                    return Err(bad("extended header too large"));
                }
                let mut data = Vec::new();
                for _ in 0..h.size.div_ceil(BLOCK as u64) {
                    let mut b = [0u8; BLOCK];
                    if !self.block(r, &mut b, &mut raw)? {
                        return Err(bad("Unexpected EOF in archive"));
                    }
                    data.extend_from_slice(&b);
                }
                data.truncate(h.size as usize);
                match h.typeflag {
                    b'L' => long_name = Some(cstr(&data).to_vec()),
                    b'K' => long_link = Some(cstr(&data).to_vec()),
                    b'x' => pax = parse_pax(&data),
                    _ => self.global = parse_pax(&data),
                }
                continue;
            }
            if let Some(n) = long_name.take() {
                h.name = n;
            }
            if let Some(l) = long_link.take() {
                h.link = l;
            }
            let (mut major, mut real, mut map, mut sparse_name, mut offset) = (0u64, None, Vec::new(), None, 0u64);
            for (k, v) in self.global.iter().chain(pax.iter()) {
                let s = String::from_utf8_lossy(v).into_owned();
                let n = s.parse::<u64>().ok();
                match k.as_str() {
                    "path" => h.name = v.clone(),
                    "linkpath" => h.link = v.clone(),
                    "size" => h.size = n.unwrap_or(h.size),
                    "mtime" => h.mtime = s.split('.').next().and_then(|x| x.parse().ok()).unwrap_or(h.mtime),
                    "uid" => h.uid = n.unwrap_or(h.uid),
                    "gid" => h.gid = n.unwrap_or(h.gid),
                    "uname" => h.uname = s,
                    "gname" => h.gname = s,
                    "GNU.sparse.major" => major = n.unwrap_or(0),
                    "GNU.sparse.name" => sparse_name = Some(v.clone()),
                    "GNU.sparse.size" | "GNU.sparse.realsize" => real = n,
                    "GNU.sparse.offset" => offset = n.unwrap_or(0),
                    "GNU.sparse.numbytes" => map.push((offset, n.unwrap_or(0))),
                    "GNU.sparse.map" => {
                        let v: Vec<u64> = s.split(',').filter_map(|x| x.parse().ok()).collect();
                        map = v.chunks_exact(2).map(|p| (p[0], p[1])).collect();
                    }
                    _ => {}
                }
            }
            if let Some(n) = sparse_name {
                h.name = n;
            }
            if h.typeflag == b'S' {
                // old GNU sparse: 4 entries in the header, 21 in each extension block
                let mut add = |e: &[u8]| {
                    let (o, l) = (parse_num(&e[..12]).unwrap_or(0) as u64, parse_num(&e[12..]).unwrap_or(0) as u64);
                    if e[0] != 0 {
                        map.push((o, l));
                    }
                };
                block[386..482].chunks_exact(24).for_each(&mut add);
                real = Some(parse_num(&block[483..495]).unwrap_or(0) as u64);
                let mut more = block[482] != 0;
                while more {
                    let mut b = [0u8; BLOCK];
                    if !self.block(r, &mut b, &mut raw)? {
                        return Err(bad("Unexpected EOF in archive"));
                    }
                    b[..504].chunks_exact(24).for_each(&mut add);
                    more = b[504] != 0;
                }
                h.typeflag = b'0';
            }
            let data_follows = !matches!(h.typeflag, b'1' | b'2' | b'3' | b'4' | b'5' | b'6');
            let mut body = if data_follows { padded(h.size) } else { 0 };
            if major == 1 {
                // pax 1.0: the map is text at the start of the member data
                let mut text: Vec<u8> = Vec::new();
                loop {
                    let nums: Vec<u64> = text.split(|&b| b == b'\n').filter_map(|x| std::str::from_utf8(x).ok()?.parse().ok()).collect();
                    let complete = text.iter().filter(|&&b| b == b'\n').count() as u64;
                    if let Some(&count) = nums.first() {
                        if complete > count.saturating_mul(2) {
                            map = nums[1..1 + 2 * count as usize].chunks_exact(2).map(|p| (p[0], p[1])).collect();
                            break;
                        }
                    }
                    let mut b = [0u8; BLOCK];
                    if body < BLOCK as u64 || text.len() > (1 << 24) || !self.block(r, &mut b, &mut raw)? {
                        return Err(bad("Malformed sparse map"));
                    }
                    body -= BLOCK as u64;
                    h.size = h.size.saturating_sub(BLOCK as u64);
                    text.extend_from_slice(&b);
                }
            }
            if let Some(real) = real {
                let mut at = 0u64;
                let mut total = 0u64;
                for &(o, l) in &map {
                    if o < at || o.checked_add(l).is_none_or(|e| e > real) {
                        return Err(bad("Malformed sparse map"));
                    }
                    at = o + l;
                    total += l;
                }
                if total != h.size {
                    return Err(bad("Malformed sparse map"));
                }
                h.sparse = Some((map, real));
            }
            self.end = self.pos.saturating_add(body);
            return Ok(Some(Member { h, raw, body }));
        }
    }

    /// Accounts for a body that the caller has consumed.
    fn consumed(&mut self, body: u64) {
        self.pos = self.pos.saturating_add(body);
    }
}

enum Piece<'a> {
    Data(&'a [u8]),
    Hole(u64),
}

/// Reads the body of a file member (and its padding), expanding sparse maps.
fn read_body(r: &mut dyn Read, h: &Header, f: &mut dyn FnMut(Piece) -> io::Result<()>) -> io::Result<()> {
    let mut buf = vec![0u8; 1 << 16];
    let mut copy = |r: &mut dyn Read, mut left: u64, f: &mut dyn FnMut(Piece) -> io::Result<()>| -> io::Result<()> {
        while left > 0 {
            let want = (buf.len() as u64).min(left) as usize;
            let n = r.read(&mut buf[..want])?;
            if n == 0 {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Unexpected EOF in archive"));
            }
            f(Piece::Data(&buf[..n]))?;
            left -= n as u64;
        }
        Ok(())
    };
    match &h.sparse {
        None => copy(r, h.size, f)?,
        Some((map, real)) => {
            let mut at = 0;
            for &(o, l) in map {
                f(Piece::Hole(o - at))?;
                copy(r, l, f)?;
                at = o + l;
            }
            f(Piece::Hole(real - at))?;
        }
    }
    skip(r, padded(h.size) - h.size)
}

/// Offset where new members go in an existing uncompressed archive; lists its members.
fn archive_end(c: &Cfg, path: &str, members: &mut Vec<(Vec<u8>, i64)>) -> u64 {
    let f = match File::open(path) {
        Ok(f) => f,
        Err(e) if e.kind() == io::ErrorKind::NotFound => return 0,
        Err(e) => fatal(&format!("{}: Cannot open: {}", path, io_msg(&e))),
    };
    let len = f.metadata().map(|m| m.len()).unwrap_or(0);
    let mut r = BufReader::new(f);
    let mut it = Members::new(c.ignore_zeros);
    loop {
        match it.next(&mut r) {
            Ok(Some(m)) => {
                if it.end > len || r.seek_relative(m.body as i64).is_err() {
                    fatal("Unexpected EOF in archive");
                }
                it.consumed(m.body);
                members.push((m.h.name, m.h.mtime));
            }
            Ok(None) => return it.end,
            Err(e) => fatal(&io_msg(&e)),
        }
    }
}

fn copy_exact(r: &mut dyn Read, w: &mut dyn Write, n: u64) -> io::Result<()> {
    if io::copy(&mut r.take(n), w)? != n {
        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Unexpected EOF in archive"));
    }
    Ok(())
}

/// --delete and -A: rewrite an uncompressed archive through a temporary file.
fn do_rewrite(c: &mut Cfg) -> io::Result<()> {
    if c.comp.is_some() || c.program.is_some() {
        fatal("Cannot update compressed archives");
    }
    let delete = c.mode == Some('D');
    let file = c.file.clone().filter(|f| f != "-");
    if !delete && file.is_none() {
        fatal("-A needs an archive given with -f");
    }
    let mut inputs: Vec<PathBuf> = Vec::new();
    if let Some(f) = &file {
        inputs.push(PathBuf::from(f));
    }
    if !delete {
        inputs.extend(c.names.iter().map(|(d, n)| d.as_ref().map_or_else(|| PathBuf::from(n), |d| d.join(n))));
    }
    let tmp = file.as_ref().map(|f| format!("{}.tmp{}", f, std::process::id()));
    let mut out: Box<dyn Write> = match &tmp {
        Some(t) => Box::new(BufWriter::new(fs::OpenOptions::new().write(true).create_new(true).open(t)?)),
        None => Box::new(BufWriter::new(io::stdout())),
    };
    let mut seen = HashSet::new();
    let mut written = 0u64;
    let mut result = Ok(());
    let count = if delete && file.is_none() { 1 } else { inputs.len() };
    for k in 0..count {
        result = (|| -> io::Result<()> {
            let mut r: Box<dyn Read> = match inputs.get(k) {
                Some(p) => Box::new(BufReader::new(File::open(p)?)),
                None => Box::new(io::stdin()),
            };
            let mut it = Members::new(c.ignore_zeros);
            while let Some(m) = it.next(&mut *r)? {
                if delete && !c.names.is_empty() && wanted(c, &m.h.name, &mut seen) {
                    skip(&mut *r, m.body)?;
                } else {
                    out.write_all(&m.raw)?;
                    copy_exact(&mut *r, &mut *out, m.body)?;
                    written += m.raw.len() as u64 + m.body;
                }
                it.consumed(m.body);
            }
            Ok(())
        })();
        if result.is_err() {
            break;
        }
    }
    let result = result.and_then(|_| {
        let rec = c.record as u64;
        let total = written + 2 * BLOCK as u64;
        out.write_all(&vec![0u8; (2 * BLOCK as u64 + (rec - total % rec) % rec) as usize])?;
        out.flush()?;
        if let (Some(t), Some(f)) = (&tmp, &file) {
            fs::set_permissions(t, fs::metadata(f)?.permissions())?;
            fs::rename(t, f)?;
        }
        Ok(())
    });
    if result.is_err() {
        if let Some(t) = &tmp {
            let _ = fs::remove_file(t);
        }
    } else if delete {
        for (idx, (_, n)) in c.names.iter().enumerate() {
            if !seen.contains(&idx) {
                eprintln!("tar: {}: Not found in archive", n);
                c.errors += 1;
            }
        }
    }
    result
}

/// -d
fn compare(c: &Cfg, root: &Path, h: &Header, name: &[u8], r: &mut dyn Read) -> io::Result<bool> {
    let path = root.join(OsStr::from_bytes(name));
    let shown = lossy(name);
    let is_data = !matches!(h.typeflag, b'1' | b'2' | b'3' | b'4' | b'5' | b'6');
    let mut same = true;
    let mut report = |what: &str| {
        println!("{}: {}", shown, what);
        same = false;
    };
    let meta = fs::symlink_metadata(&path);
    let mut content_checked = false;
    match &meta {
        Err(e) => {
            eprintln!("tar: {}: Warning: Cannot stat: {}", shown, io_msg(e));
            report("Cannot compare");
        }
        Ok(m) => {
            let ft = m.file_type();
            let type_ok = match h.typeflag {
                b'5' => ft.is_dir(),
                b'2' => ft.is_symlink(),
                b'3' => ft.is_char_device(),
                b'4' => ft.is_block_device(),
                b'6' => ft.is_fifo(),
                _ => ft.is_file(),
            };
            if !type_ok {
                report("File type differs");
            } else if h.typeflag == b'2' {
                if fs::read_link(&path).map(|l| l.into_os_string().into_vec()).ok().as_deref() != Some(&h.link[..]) {
                    report("Symlink differs");
                }
            } else if h.typeflag == b'1' {
                let other = fs::symlink_metadata(root.join(OsStr::from_bytes(&h.link)));
                if !other.is_ok_and(|o| (o.dev(), o.ino()) == (m.dev(), m.ino())) {
                    report("Not linked");
                }
            } else {
                if m.mode() & 0o7777 != h.mode & 0o7777 {
                    report("Mode differs");
                }
                if m.uid() as u64 != h.uid && c.owner.is_none() {
                    report("Uid differs");
                }
                if m.gid() as u64 != h.gid && c.group.is_none() {
                    report("Gid differs");
                }
                if is_data {
                    if m.mtime() != h.mtime {
                        report("Mod time differs");
                    }
                    if m.len() != h.sparse.as_ref().map_or(h.size, |s| s.1) {
                        report("Size differs");
                    } else {
                        let mut f = File::open(&path)?;
                        let mut equal = true;
                        let mut buf = vec![0u8; 1 << 16];
                        read_body(r, h, &mut |p| {
                            match p {
                                Piece::Data(d) => {
                                    f.read_exact(&mut buf[..d.len()])?;
                                    equal &= buf[..d.len()] == *d;
                                }
                                Piece::Hole(mut n) => {
                                    while n > 0 {
                                        let k = (buf.len() as u64).min(n) as usize;
                                        f.read_exact(&mut buf[..k])?;
                                        equal &= buf[..k].iter().all(|&b| b == 0);
                                        n -= k as u64;
                                    }
                                }
                            }
                            Ok(())
                        })?;
                        content_checked = true;
                        if !equal {
                            report("Contents differ");
                        }
                    }
                }
            }
        }
    }
    if is_data && !content_checked {
        skip(r, padded(h.size))?;
    }
    Ok(same)
}

fn set_times(path: &Path, mtime: i64, follow: bool) {
    let Ok(cp) = CString::new(path.as_os_str().as_bytes()) else { return };
    let ts = [
        libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT as _ },
        libc::timespec { tv_sec: mtime as libc::time_t, tv_nsec: 0 },
    ];
    unsafe {
        libc::utimensat(libc::AT_FDCWD, cp.as_ptr(), ts.as_ptr(), if follow { 0 } else { libc::AT_SYMLINK_NOFOLLOW });
    }
}

fn set_atime(path: &Path, atime: i64) {
    let Ok(cp) = CString::new(path.as_os_str().as_bytes()) else { return };
    let ts = [
        libc::timespec { tv_sec: atime as libc::time_t, tv_nsec: 0 },
        libc::timespec { tv_sec: 0, tv_nsec: libc::UTIME_OMIT as _ },
    ];
    unsafe {
        libc::utimensat(libc::AT_FDCWD, cp.as_ptr(), ts.as_ptr(), 0);
    }
}

fn umask() -> u32 {
    unsafe {
        let m = libc::umask(0o022);
        libc::umask(m);
        m as u32
    }
}

struct Extractor<'a> {
    c: &'a mut Cfg,
    root: PathBuf,
    is_root: bool,
    umask: u32,
    dir_fixups: Vec<(PathBuf, u32, i64, u64, u64)>,
}

impl<'a> Extractor<'a> {
    fn err(&mut self, path: &Path, what: &str, e: &io::Error) {
        eprintln!("tar: {}: {}: {}", path.display(), what, io_msg(e));
        self.c.errors += 1;
    }

    fn inside_root(&self, p: &Path) -> bool {
        let dot = |p: &Path| if p.as_os_str().is_empty() { PathBuf::from(".") } else { p.to_path_buf() };
        matches!((fs::canonicalize(dot(p)), fs::canonicalize(dot(&self.root))), (Ok(a), Ok(b)) if a.starts_with(&b))
    }

    /// True if no symlink between the root and `dir` leads outside the root. Checked before
    /// anything is created, so that not even directories appear outside.
    fn safe_dir(&self, dir: &Path) -> bool {
        if self.c.absolute {
            return true;
        }
        let Ok(rel) = dir.strip_prefix(&self.root) else { return dir.as_os_str().is_empty() };
        let mut cur = self.root.clone();
        for part in rel.components() {
            cur.push(part);
            match fs::symlink_metadata(&cur) {
                Ok(m) if m.file_type().is_symlink() && !self.inside_root(&cur) => return false,
                Ok(_) => {}
                Err(_) => break,
            }
        }
        true
    }

    fn refuse(&mut self, target: &Path) {
        eprintln!("tar: {}: Cannot open: Not extracting through a symbolic link that leaves the destination", target.display());
        self.c.errors += 1;
    }

    /// Creates missing parent directories.
    fn prepare_parent(&mut self, target: &Path) -> bool {
        let Some(parent) = target.parent() else { return true };
        if !self.safe_dir(parent) {
            self.refuse(target);
            return false;
        }
        if !parent.as_os_str().is_empty() && !parent.is_dir() {
            if let Err(e) = fs::create_dir_all(parent) {
                self.err(parent, "Cannot mkdir", &e);
                return false;
            }
        }
        true
    }

    fn extract(&mut self, h: &Header, name: &[u8], r: &mut dyn Read) -> io::Result<()> {
        let rel = PathBuf::from(OsStr::from_bytes(name));
        let target = self.root.join(&rel);
        let is_data = !matches!(h.typeflag, b'1' | b'2' | b'3' | b'4' | b'5' | b'6');
        if self.c.to_stdout {
            if is_data {
                let mut so = io::stdout().lock();
                read_body(r, h, &mut |p| match p {
                    Piece::Data(d) => so.write_all(d),
                    Piece::Hole(n) => io::copy(&mut io::repeat(0).take(n), &mut so).map(|_| ()),
                })?;
            }
            return Ok(());
        }
        let skip_body = |r: &mut dyn Read| -> io::Result<()> { if is_data { skip(r, padded(h.size)) } else { Ok(()) } };
        if !self.prepare_parent(&target) {
            return skip_body(r);
        }
        let exists = fs::symlink_metadata(&target).is_ok();
        if exists && h.typeflag != b'5' {
            if self.c.skip_old {
                return skip_body(r);
            }
            if self.c.keep_newer && fs::symlink_metadata(&target).is_ok_and(|m| m.mtime() >= h.mtime) {
                eprintln!("tar: Current '{}' is newer or same age", target.display());
                return skip_body(r);
            }
        }
        if exists && self.c.keep_old && h.typeflag != b'5' {
            eprintln!("tar: {}: Cannot open: File exists", target.display());
            self.c.errors += 1;
            return skip_body(r);
        }
        let mode = if self.c.preserve || self.is_root { h.mode & 0o7777 } else { h.mode & 0o777 & !self.umask };
        match h.typeflag {
            b'5' => {
                // a symlink where a directory belongs is replaced, never followed
                if fs::symlink_metadata(&target).is_ok_and(|m| m.file_type().is_symlink()) {
                    if !self.c.keep_dir_symlink {
                        let _ = fs::remove_file(&target);
                    } else if !self.safe_dir(&target) {
                        self.refuse(&target);
                        return Ok(());
                    }
                }
                match fs::create_dir(&target) {
                    Ok(()) => {}
                    Err(e) if target.is_dir() => {
                        let _ = e;
                    }
                    Err(e) => {
                        self.err(&target, "Cannot mkdir", &e);
                        return Ok(());
                    }
                }
                // permissions/time are applied after the contents are in place
                let own = h.mode & 0o7777;
                let m = if self.c.preserve || self.is_root { own } else { own & 0o777 & !self.umask };
                // keep the directory writable while extracting into it
                let _ = fs::set_permissions(&target, fs::Permissions::from_mode(m | 0o700));
                self.dir_fixups.push((target, m, h.mtime, h.uid, h.gid));
            }
            b'2' => {
                if exists {
                    let _ = fs::remove_file(&target);
                }
                if let Err(e) = std::os::unix::fs::symlink(OsStr::from_bytes(&h.link), &target) {
                    self.err(&target, "Cannot create symlink", &e);
                } else {
                    self.finish_meta(&target, h, 0, false);
                }
            }
            b'1' => {
                let Some(link_name) = strip_name(self.c, &h.link) else { return Ok(()) };
                let src = self.root.join(OsStr::from_bytes(&link_name));
                let climbs = link_name.split(|&b| b == b'/').any(|p| p == b"..");
                if !self.c.absolute && (climbs || !src.parent().is_some_and(|p| self.safe_dir(p))) {
                    eprintln!("tar: {}: Cannot hard link: target '{}' is outside the destination", target.display(), lossy(&h.link));
                    self.c.errors += 1;
                    return Ok(());
                }
                if exists {
                    let _ = fs::remove_file(&target);
                }
                if let Err(e) = fs::hard_link(&src, &target) {
                    self.err(&target, &format!("Cannot hard link to '{}'", src.display()), &e);
                }
            }
            b'3' | b'4' | b'6' => {
                if exists {
                    let _ = fs::remove_file(&target);
                }
                let kind = match h.typeflag {
                    b'3' => libc::S_IFCHR,
                    b'4' => libc::S_IFBLK,
                    _ => libc::S_IFIFO,
                };
                let (ma, mi) = (h.devmajor as u64, h.devminor as u64);
                let dev: u64 = ((ma & 0xffff_f000) << 32) | ((ma & 0xfff) << 8) | ((mi & 0xffff_ff00) << 12) | (mi & 0xff);
                let cp = CString::new(target.as_os_str().as_bytes()).unwrap_or_default();
                let rc = unsafe { libc::mknod(cp.as_ptr(), kind | (mode as libc::mode_t & 0o7777), dev as libc::dev_t) };
                if rc != 0 {
                    let e = io::Error::last_os_error();
                    self.err(&target, "Cannot mknod", &e);
                } else {
                    self.finish_meta(&target, h, mode, true);
                }
            }
            _ => {
                // regular file (and anything unknown is treated as one, like GNU tar)
                if exists {
                    let _ = fs::remove_file(&target);
                }
                let mut f = match fs::OpenOptions::new().write(true).create_new(true).mode_compat(0o600).open(&target) {
                    Ok(f) => f,
                    Err(e) => {
                        self.err(&target, "Cannot open", &e);
                        return skip_body(r);
                    }
                };
                let mut werr = None;
                read_body(r, h, &mut |p| {
                    if werr.is_none() {
                        let res = match p {
                            Piece::Data(d) => f.write_all(d),
                            Piece::Hole(n) => f.seek(SeekFrom::Current(n as i64)).map(|_| ()),
                        };
                        werr = res.err();
                    }
                    Ok(())
                })?;
                if let (None, Some((_, real))) = (&werr, &h.sparse) {
                    werr = f.set_len(*real).err();
                }
                drop(f);
                if let Some(e) = werr {
                    self.err(&target, "Cannot write", &e);
                    return Ok(());
                }
                self.finish_meta(&target, h, mode, true);
            }
        }
        Ok(())
    }

    fn finish_meta(&mut self, target: &Path, h: &Header, mode: u32, follow: bool) {
        let owner = self.c.same_owner.unwrap_or(self.is_root);
        if owner {
            let cp = CString::new(target.as_os_str().as_bytes()).unwrap_or_default();
            unsafe {
                if follow {
                    libc::chown(cp.as_ptr(), h.uid as libc::uid_t, h.gid as libc::gid_t);
                } else {
                    libc::lchown(cp.as_ptr(), h.uid as libc::uid_t, h.gid as libc::gid_t);
                }
            }
        }
        if follow {
            let m = if owner || self.c.preserve { mode } else { mode & 0o777 };
            let _ = fs::set_permissions(target, fs::Permissions::from_mode(m));
        }
        if !self.c.no_mtime {
            set_times(target, h.mtime, follow);
        }
    }
}

// OpenOptions::mode lives in an extension trait; wrap it so the call site reads naturally
trait ModeCompat {
    fn mode_compat(&mut self, mode: u32) -> &mut Self;
}
impl ModeCompat for fs::OpenOptions {
    fn mode_compat(&mut self, mode: u32) -> &mut Self {
        use std::os::unix::fs::OpenOptionsExt;
        self.mode(mode)
    }
}

/// -x, -t and -d
fn do_read(c: &mut Cfg) {
    let extract = c.mode == Some('x');
    let diff = c.mode == Some('d');
    let mut src = open_source(c.file.as_deref(), c.comp.unwrap_or(Comp::None), c.program.as_deref());
    let mut root = c.dirs.last().cloned().unwrap_or_else(|| PathBuf::from("."));
    // --one-top-level[=DIR]
    let top = c.one_top_level.clone().filter(|_| extract).map(|d| {
        if !d.is_empty() {
            return d;
        }
        let base = c.file.as_deref().and_then(|f| Path::new(f).file_name()).map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
        match base.find(".tar").or_else(|| base.rfind('.')) {
            Some(i) if i > 0 => base[..i].to_string(),
            _ => fatal("--one-top-level: cannot derive a directory name from the archive name"),
        }
    });
    if let Some(t) = &top {
        root = root.join(t);
        if let Err(e) = fs::create_dir_all(&root) {
            fatal(&format!("{}: Cannot mkdir: {}", root.display(), io_msg(&e)));
        }
    }
    let mut ex = Extractor { is_root: unsafe { libc::geteuid() } == 0, umask: umask(), root, c, dir_fixups: Vec::new() };
    let mut it = Members::new(ex.c.ignore_zeros);
    let mut seen: HashSet<usize> = HashSet::new();
    let mut occurrences: HashMap<Vec<u8>, usize> = HashMap::new();
    let mut ugswidth = 19usize;
    let mut stdout = BufWriter::new(io::stdout());
    let mut checkpointed = 0;
    let mut broken = false;
    let mut differs = false;
    loop {
        let m = match it.next(&mut *src.r) {
            Ok(Some(m)) => m,
            Ok(None) => break,
            Err(e) => {
                eprintln!("tar: {}", io_msg(&e));
                ex.c.errors += 1;
                broken = true;
                break;
            }
        };
        let Member { h, body, .. } = m;
        it.consumed(body);
        checkpoint(ex.c, it.pos / ex.c.record as u64, &mut checkpointed, "Read");

        let mut selected = wanted(ex.c, &h.name, &mut seen);
        if selected {
            if let Some(n) = ex.c.occurrence {
                let count = occurrences.entry(h.name.clone()).or_insert(0);
                *count += 1;
                selected = *count == n;
            }
        }
        let shown = if ex.c.show_transformed { transformed(ex.c, &h.name, 'r') } else { h.name.clone() };
        let mut failed: io::Result<()> = Ok(());
        if !selected {
            failed = skip(&mut *src.r, body);
        } else if !extract && !diff {
            if ex.c.verbose > 0 {
                let user = if h.uname.is_empty() || ex.c.numeric_owner { h.uid.to_string() } else { h.uname.clone() };
                let group = if h.gname.is_empty() || ex.c.numeric_owner { h.gid.to_string() } else { h.gname.clone() };
                let ug = format!("{}/{}", user, group);
                let size = if matches!(h.typeflag, b'3' | b'4') { format!("{},{}", h.devmajor, h.devminor) } else { h.sparse.as_ref().map_or(h.size, |s| s.1).to_string() };
                let w = ugswidth.max(ug.len() + 1 + size.len());
                ugswidth = w;
                let pad = w - ug.len() - size.len();
                let mut line = format!("{} {}{}{} {} ", mode_string(&h, false), ug, " ".repeat(pad), size, strftime("%Y-%m-%d %H:%M", h.mtime));
                line.push_str(&lossy(&shown));
                match h.typeflag {
                    b'2' => line.push_str(&format!(" -> {}", lossy(&h.link))),
                    b'1' => line.push_str(&format!(" link to {}", lossy(&h.link))),
                    _ => {}
                }
                let _ = writeln!(stdout, "{}", line);
            } else {
                let _ = stdout.write_all(&shown);
                let _ = stdout.write_all(b"\n");
            }
            failed = skip(&mut *src.r, body);
        } else {
            // extract or compare: transform, then sanitize the name
            let mut h = h;
            let mut name = transformed(ex.c, &h.name, 'r');
            if !h.link.is_empty() {
                h.link = transformed(ex.c, &h.link, if h.typeflag == b'2' { 's' } else { 'h' });
            }
            if !ex.c.absolute {
                let had_slash = name.first() == Some(&b'/');
                while name.first() == Some(&b'/') {
                    name.remove(0);
                }
                if had_slash {
                    eprintln!("tar: Removing leading `/' from member names");
                }
            }
            let stripped = strip_name(ex.c, &name);
            let climbs = stripped.as_ref().is_some_and(|n| n.split(|&b| b == b'/').any(|p| p == b".."));
            match stripped {
                Some(mut name) if !(climbs && !ex.c.absolute) => {
                    if let Some(t) = &top {
                        // members that already start with the directory are not nested twice
                        let prefix = format!("{}/", t);
                        if name.starts_with(prefix.as_bytes()) {
                            name.drain(..prefix.len());
                        }
                    }
                    if !confirm(ex.c, if diff { "compare" } else { "extract" }, &shown) {
                        failed = skip(&mut *src.r, body);
                    } else {
                        if ex.c.verbose > 0 {
                            let _ = stdout.flush();
                            if ex.c.to_stdout {
                                eprintln!("{}", lossy(&shown));
                            } else {
                                println!("{}", lossy(&shown));
                            }
                        }
                        if diff {
                            match compare(ex.c, &ex.root, &h, &name, &mut *src.r) {
                                Ok(same) => differs |= !same,
                                Err(e) => failed = Err(e),
                            }
                        } else {
                            failed = ex.extract(&h, &name, &mut *src.r);
                        }
                    }
                }
                _ => {
                    if climbs {
                        eprintln!("tar: {}: Member name contains '..'", lossy(&name));
                        ex.c.errors += 1;
                    }
                    failed = skip(&mut *src.r, body);
                }
            }
        }
        if let Err(e) = failed {
            eprintln!("tar: {}", io_msg(&e));
            ex.c.errors += 1;
            broken = true;
            break;
        }
    }
    // apply directory permissions and times, deepest first
    let fix = std::mem::take(&mut ex.dir_fixups);
    let owner = ex.c.same_owner.unwrap_or(ex.is_root);
    for (path, mode, mtime, uid, gid) in fix.into_iter().rev() {
        // a later member may have replaced the directory with a symlink
        let still_dir = fs::symlink_metadata(&path).is_ok_and(|m| m.is_dir()) || ex.c.keep_dir_symlink && path.is_dir();
        if !still_dir || !ex.safe_dir(&path) {
            continue;
        }
        if owner {
            if let Ok(cp) = CString::new(path.as_os_str().as_bytes()) {
                unsafe {
                    libc::chown(cp.as_ptr(), uid as libc::uid_t, gid as libc::gid_t);
                }
            }
        }
        let _ = fs::set_permissions(&path, fs::Permissions::from_mode(mode));
        if !ex.c.no_mtime {
            set_times(&path, mtime, true);
        }
    }
    let _ = stdout.flush();
    if !broken {
        if let Err(e) = src.finish() {
            eprintln!("tar: {}", io_msg(&e));
            ex.c.errors += 1;
        }
    }
    for (idx, (_, n)) in ex.c.names.iter().enumerate() {
        if !seen.contains(&idx) {
            eprintln!("tar: {}: Not found in archive", n);
            ex.c.errors += 1;
        }
    }
    if ex.c.totals && !extract {
        eprintln!("Total bytes read: {} ({})", it.pos, human(it.pos));
    }
    if differs && ex.c.errors == 0 {
        std::process::exit(1);
    }
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let mut c = parse_args();
    if c.record == 0 {
        c.record = 20 * BLOCK;
    }
    match c.mode {
        Some('c' | 'r' | 'u') => do_create(&mut c),
        Some('x' | 't' | 'd') => do_read(&mut c),
        _ => {
            if let Err(e) = do_rewrite(&mut c) {
                fatal(&io_msg(&e));
            }
        }
    }
    if c.errors > 0 {
        eprintln!("tar: Exiting with failure status due to previous errors");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn gzip_members() {
        let mut gz = Vec::new();
        for part in [&b"hello "[..], b"world"] {
            let mut w = flate2::write::GzEncoder::new(&mut gz, flate2::Compression::default());
            w.write_all(part).unwrap();
            w.finish().unwrap();
        }
        gz.extend_from_slice(&[0; 100]);
        let mut out = Vec::new();
        GzReader { d: Some(flate2::bufread::GzDecoder::new(&gz[..])) }.read_to_end(&mut out).unwrap();
        assert_eq!(out, b"hello world");
    }

    #[test]
    fn modes_and_transforms() {
        assert_eq!(apply_mode("u+x,go-r", 0o644, false), Some(0o700));
        assert_eq!(apply_mode("a=rX", 0o600, true), Some(0o555));
        let t = Transform::parse("s/\\(a\\)b/\\1&/;s,x,y,g");
        assert_eq!(t[1].apply(&t[0].apply(b"abxx")), b"aabyy");
    }

    #[test]
    fn numbers() {
        let mut f = [0u8; 12];
        put_octal(&mut f, 0o1234);
        assert_eq!(parse_num(&f), Some(0o1234));
        let mut f = [0u8; 12];
        put_octal(&mut f, 1 << 40);
        assert_eq!(parse_num(&f), Some(1 << 40));
        let mut f = [0u8; 12];
        put_signed(&mut f, -5);
        assert_eq!(parse_num(&f), Some(-5));
    }

    #[test]
    fn patterns() {
        assert!(glob(b"*.o", b"a/b.o"));
        assert!(!glob(b"*.o", b"a/b.c"));
        assert!(glob(b"[a-c]x", b"bx"));
        let mut c = Cfg::default();
        c.excludes.push("*.o".into());
        assert!(excluded(&c, b"dir/x.o"));
        assert!(!excluded(&c, b"dir/x.c"));
    }

    #[test]
    fn stripping() {
        let mut c = Cfg::default();
        c.strip = 1;
        assert_eq!(strip_name(&c, b"a/b/c").unwrap(), b"b/c");
        assert!(strip_name(&c, b"a").is_none());
    }
}
