use std::env;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const MAX_READ: usize = 1024 * 1024;

#[derive(Default)]
struct Options {
    brief: bool,
    mime: bool,
    mime_type_only: bool,
    dereference: bool,
    decompress: bool,
    separator: String,
    files: Vec<String>,
    no_pad: bool,
    print0: bool,
    error_exit: bool,
    special_files: bool,
    extension: bool,
}

struct FileInfo {
    description: String,
    mime: String,
    charset: Option<String>,
    error: bool, // the description is an error message, printed as-is even with --mime
}

impl FileInfo {
    fn new(description: &str, mime: &str) -> Self {
        Self {
            description: description.to_string(),
            mime: mime.to_string(),
            charset: None,
            error: false,
        }
    }

    fn error(description: String) -> Self {
        Self { description, mime: "application/x-not-readable".into(), charset: None, error: true }
    }

    fn text(description: &str, charset: &str) -> Self {
        Self {
            description: description.to_string(),
            mime: "text/plain".into(),
            charset: Some(charset.into()),
            error: false,
        }
    }

    fn mime_output(&self, mime_type_only: bool) -> String {
        if mime_type_only {
            return self.mime.clone();
        }

        match &self.charset {
            Some(charset) => format!("{}; charset={}", self.mime, charset),
            None => self.mime.clone(),
        }
    }
}

fn read_limited(path: &Path) -> io::Result<Vec<u8>> {
    let file = File::open(path)?;
    let mut buffer = Vec::with_capacity(MAX_READ);
    file.take(MAX_READ as u64).read_to_end(&mut buffer)?;
    Ok(buffer)
}

fn read_stdin() -> io::Result<Vec<u8>> {
    let mut buffer = Vec::new();
    io::stdin()
        .take(MAX_READ as u64)
        .read_to_end(&mut buffer)?;
    Ok(buffer)
}

fn is_text(data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }

    if data.contains(&0) {
        return false;
    }

    std::str::from_utf8(data).is_ok()
}

fn is_ascii(data: &[u8]) -> bool {
    data.iter().all(|b| *b < 128)
}

fn is_mostly_printable(data: &[u8]) -> bool {
    if data.is_empty() {
        return true;
    }

    let printable = data
        .iter()
        .filter(|b| {
            let b = **b;
            b == b'\n'
                || b == b'\r'
                || b == b'\t'
                || b == 0x0c
                || (b >= 0x20 && b != 0x7f)
        })
        .count();

    printable * 100 / data.len() >= 85
}

fn detect_text(data: &[u8]) -> FileInfo {
    let text = String::from_utf8_lossy(data);

    if text.starts_with("#!") {
        let first_line = text.lines().next().unwrap_or("#!");
        let interpreter = first_line.trim();

        return FileInfo::text(
            &format!("script, {}", interpreter),
            "utf-8",
        );
    }

    if data.starts_with(&[0xEF, 0xBB, 0xBF]) {
        return FileInfo::text("Unicode text, UTF-8 (with BOM)", "utf-8");
    }

    if data.starts_with(&[0xFF, 0xFE]) {
        return FileInfo::new(
            "Unicode text, UTF-16, little-endian",
            "text/plain",
        );
    }

    if data.starts_with(&[0xFE, 0xFF]) {
        return FileInfo::new(
            "Unicode text, UTF-16, big-endian",
            "text/plain",
        );
    }

    if is_ascii(data) {
        return FileInfo::text("ASCII text", "us-ascii");
    }

    if is_text(data) && is_mostly_printable(data) {
        return FileInfo::text("Unicode text, UTF-8", "utf-8");
    }

    FileInfo::new("data", "application/octet-stream")
}

fn elf_machine(m: u16, flags: u32, class64: bool) -> String {
    match m {
        2 => "SPARC".into(),
        3 => "Intel 80386".into(),
        4 => "Motorola m68k, 68020".into(),
        8 => "MIPS".into(),
        15 => "PA-RISC".into(),
        18 => "Sun SPARC32+".into(),
        20 => "PowerPC or cisco 4500".into(),
        21 => "64-bit PowerPC or cisco 7500".into(),
        22 => "IBM S/390".into(),
        40 => {
            let abi = flags >> 24;
            if abi != 0 {
                format!("ARM, EABI{}", abi)
            } else {
                "ARM".into()
            }
        }
        42 => "Renesas SH".into(),
        43 => "SPARC V9".into(),
        50 => "IA-64".into(),
        62 => "x86-64".into(),
        183 => "ARM aarch64".into(),
        243 => "UCB RISC-V".into(),
        258 => "LoongArch".into(),
        _ => {
            let _ = class64;
            format!("*unknown arch 0x{:x}*", m)
        }
    }
}

fn note_desc(data: &[u8], big: bool, off: usize, size: usize) -> Option<(u32, Vec<u8>)> {
    let end = off.checked_add(size)?;
    let b = data.get(off..end)?;
    if b.len() < 12 {
        return None;
    }
    let rd = |o: usize| -> u32 {
        let a = [b[o], b[o + 1], b[o + 2], b[o + 3]];
        if big {
            u32::from_be_bytes(a)
        } else {
            u32::from_le_bytes(a)
        }
    };
    let (namesz, descsz, typ) = (rd(0) as usize, rd(4) as usize, rd(8));
    let ds = 12 + ((namesz + 3) & !3);
    Some((typ, b.get(ds..ds + descsz)?.to_vec()))
}

fn detect_elf(data: &[u8]) -> FileInfo {
    use goblin::elf::header::{ET_CORE, ET_DYN, ET_EXEC, ET_REL};
    use goblin::elf::program_header::{PT_DYNAMIC, PT_INTERP};
    let elf = match goblin::elf::Elf::parse(data) {
        Ok(e) => e,
        Err(_) => return FileInfo::new("ELF executable", "application/x-elf"),
    };
    let h = &elf.header;
    let class64 = elf.is_64;
    let big = !elf.little_endian;
    let mut parts: Vec<String> = vec![format!(
        "ELF {}-bit {}",
        if class64 { 64 } else { 32 },
        if big { "MSB" } else { "LSB" }
    )];
    let has_interp = elf.program_headers.iter().any(|p| p.p_type == PT_INTERP);
    let has_dynamic = elf.program_headers.iter().any(|p| p.p_type == PT_DYNAMIC);
    let pie_flag = elf.dynamic.as_ref().map(|d| d.info.flags_1 & 0x0800_0000 != 0).unwrap_or(false);
    let (kind, mime) = match h.e_type {
        ET_REL => ("relocatable", "application/x-object"),
        ET_EXEC => ("executable", "application/x-executable"),
        ET_DYN if pie_flag => ("pie executable", "application/x-pie-executable"),
        ET_DYN => ("shared object", "application/x-sharedlib"),
        ET_CORE => ("core file", "application/x-coredump"),
        _ => ("object", "application/x-elf"),
    };
    let first = parts.pop().unwrap();
    parts.push(format!("{} {}", first, kind));
    parts.push(elf_machine(h.e_machine, h.e_flags, class64));
    let abi = match h.e_ident[7] {
        0 => "SYSV",
        1 => "HP-UX",
        2 => "NetBSD",
        3 => "GNU/Linux",
        6 => "Solaris",
        9 => "FreeBSD",
        12 => "OpenBSD",
        _ => "SYSV",
    };
    let ver = if h.e_machine == 40 && (h.e_flags >> 24) != 0 {
        format!("version {} ({})", h.e_version, abi)
    } else {
        format!("version {} ({})", h.e_version, abi)
    };
    // "ARM, EABI5 version 1 (SYSV)" has no comma before "version"
    if h.e_machine == 40 && (h.e_flags >> 24) != 0 {
        let last = parts.pop().unwrap();
        parts.push(format!("{} {}", last, ver));
    } else {
        parts.push(ver);
    }
    let mut build_id = None;
    let mut abi_tag = None;
    let mut has_symtab = false;
    let mut has_debug = false;
    for sh in &elf.section_headers {
        let name = elf.shdr_strtab.get_at(sh.sh_name).unwrap_or("");
        if sh.sh_type == goblin::elf::section_header::SHT_SYMTAB {
            has_symtab = true;
        }
        if name == ".debug_info" {
            has_debug = true;
        }
        if sh.sh_type == goblin::elf::section_header::SHT_NOTE {
            if let Some((t, desc)) = note_desc(data, big, sh.sh_offset as usize, sh.sh_size as usize) {
                if name == ".note.gnu.build-id" && t == 3 {
                    build_id = Some(desc);
                } else if name == ".note.ABI-tag" && t == 1 && desc.len() >= 16 {
                    abi_tag = Some(desc);
                }
            }
        }
    }
    if build_id.is_none() || abi_tag.is_none() {
        // no (usable) section headers: look in the PT_NOTE segments
        for ph in elf.program_headers.iter().filter(|p| p.p_type == goblin::elf::program_header::PT_NOTE) {
            if let Some((t, desc)) = note_desc(data, big, ph.p_offset as usize, ph.p_filesz as usize) {
                if t == 3 && build_id.is_none() {
                    build_id = Some(desc);
                } else if t == 1 && abi_tag.is_none() && desc.len() >= 16 {
                    abi_tag = Some(desc);
                }
            }
        }
    }
    if matches!(h.e_type, ET_EXEC | ET_DYN) {
        if has_interp {
            let interp = elf.interpreter.unwrap_or("");
            parts.push("dynamically linked".into());
            parts.push(format!("interpreter {}", interp));
        } else if h.e_type == ET_DYN && pie_flag && has_dynamic {
            parts.push("static-pie linked".into());
        } else if has_dynamic {
            parts.push("dynamically linked".into());
        } else {
            parts.push("statically linked".into());
        }
    }
    if let Some(id) = build_id {
        let hex: String = id.iter().map(|b| format!("{:02x}", b)).collect();
        let algo = match id.len() {
            20 => "sha1",
            16 => "md5/uuid",
            _ => "",
        };
        parts.push(if algo.is_empty() { format!("BuildID={}", hex) } else { format!("BuildID[{}]={}", algo, hex) });
    }
    if let Some(d) = abi_tag {
        let rd = |o: usize| -> u32 {
            let a = [d[o], d[o + 1], d[o + 2], d[o + 3]];
            if big {
                u32::from_be_bytes(a)
            } else {
                u32::from_le_bytes(a)
            }
        };
        let os = match rd(0) {
            0 => "GNU/Linux",
            1 => "GNU/Hurd",
            2 => "Solaris",
            3 => "FreeBSD",
            _ => "unknown OS",
        };
        parts.push(format!("for {} {}.{}.{}", os, rd(4), rd(8), rd(12)));
    }
    if h.e_type != ET_CORE {
        let mut tail = String::new();
        if has_debug {
            tail.push_str("with debug_info, ");
        }
        tail.push_str(if has_symtab { "not stripped" } else { "stripped" });
        parts.push(tail);
    }
    let mut info = FileInfo::new(&parts.join(", "), mime);
    info.charset = Some("binary".into());
    info
}

fn detect_image(data: &[u8]) -> Option<FileInfo> {
    if data.starts_with(b"\x89PNG\r\n\x1a\n") {
        return Some(FileInfo::new("PNG image data", "image/png"));
    }

    if data.starts_with(b"\xff\xd8\xff") {
        return Some(FileInfo::new("JPEG image data", "image/jpeg"));
    }

    if data.starts_with(b"GIF87a") || data.starts_with(b"GIF89a") {
        return Some(FileInfo::new("GIF image data", "image/gif"));
    }

    if data.starts_with(b"BM") {
        return Some(FileInfo::new("PC bitmap image", "image/bmp"));
    }

    if data.starts_with(b"RIFF") && data.len() >= 12 {
        if &data[8..12] == b"WEBP" {
            return Some(FileInfo::new("WebP image data", "image/webp"));
        }

        if &data[8..12] == b"WAVE" {
            return Some(FileInfo::new("WAVE audio", "audio/wav"));
        }

        if &data[8..12] == b"AVI " {
            return Some(FileInfo::new("AVI video", "video/x-msvideo"));
        }
    }

    if data.starts_with(b"\x00\x00\x01\x00") {
        return Some(FileInfo::new("Windows icon resource", "image/x-icon"));
    }

    if data.starts_with(b"\x00\x00\x02\x00") {
        return Some(FileInfo::new("TrueType font", "font/ttf"));
    }

    if data.starts_with(b"qoif") {
        return Some(FileInfo::new("QOI image data", "image/qoi"));
    }

    if data.starts_with(b"8BPS") {
        return Some(FileInfo::new("Adobe Photoshop image", "image/vnd.adobe.photoshop"));
    }

    if data.starts_with(b"II*\0") || data.starts_with(b"MM\0*") {
        return Some(FileInfo::new("TIFF image data", "image/tiff"));
    }

    if data.starts_with(b"ftyp") && data.len() >= 8 {
        return Some(FileInfo::new("ISO Media, MP4 Base Media", "video/mp4"));
    }

    None
}

fn detect_archive(data: &[u8]) -> Option<FileInfo> {
    if data.starts_with(b"PK\x03\x04") {
        return Some(FileInfo::new("Zip archive data", "application/zip"));
    }

    if data.starts_with(b"PK\x05\x06") {
        return Some(FileInfo::new("Zip archive, empty", "application/zip"));
    }

    if data.starts_with(b"PK\x07\x08") {
        return Some(FileInfo::new("Zip archive data", "application/zip"));
    }

    if data.starts_with(b"\x1f\x8b") {
        return Some(FileInfo::new(
            "gzip compressed data",
            "application/gzip",
        ));
    }

    if data.starts_with(b"BZh") {
        return Some(FileInfo::new(
            "bzip2 compressed data",
            "application/x-bzip2",
        ));
    }

    if data.starts_with(b"\xfd7zXZ\0") {
        return Some(FileInfo::new(
            "XZ compressed data",
            "application/x-xz",
        ));
    }

    if data.starts_with(b"7z\xBC\xAF\x27\x1C") {
        return Some(FileInfo::new(
            "7-zip archive data",
            "application/x-7z-compressed",
        ));
    }

    if data.starts_with(b"Rar!\x1A\x07") {
        return Some(FileInfo::new(
            "RAR archive data",
            "application/vnd.rar",
        ));
    }

    if data.starts_with(b"ustar") || (data.len() > 262 && &data[257..262] == b"ustar") {
        return Some(FileInfo::new(
            "POSIX tar archive",
            "application/x-tar",
        ));
    }

    if data.starts_with(b"\x28\xb5\x2f\xfd") {
        return Some(FileInfo::new(
            "Zstandard compressed data",
            "application/zstd",
        ));
    }

    if data.starts_with(b"\x04\x22\x4d\x18") {
        return Some(FileInfo::new(
            "LZ4 compressed data",
            "application/x-lz4",
        ));
    }

    if data.starts_with(b"\x89LZO") {
        return Some(FileInfo::new(
            "LZO compressed data",
            "application/x-lzop",
        ));
    }

    if data.starts_with(b"\x1f\x9d") {
        return Some(FileInfo::new(
            "compress'd data",
            "application/x-compress",
        ));
    }

    None
}

fn detect_document(data: &[u8]) -> Option<FileInfo> {
    if data.starts_with(b"%PDF-") {
        return Some(FileInfo::new("PDF document", "application/pdf"));
    }

    if data.starts_with(b"{\\rtf") {
        return Some(FileInfo::new("Rich Text Format data", "application/rtf"));
    }

    if data.starts_with(b"SQLite format 3\0") {
        return Some(FileInfo::new(
            "SQLite 3.x database",
            "application/vnd.sqlite3",
        ));
    }

    if data.starts_with(b"1F 8B") {
        return Some(FileInfo::new("gzip compressed data", "application/gzip"));
    }

    if data.starts_with(b"-----BEGIN PGP") {
        return Some(FileInfo::new(
            "PGP armored data",
            "application/pgp-encrypted",
        ));
    }

    if data.starts_with(b"-----BEGIN CERTIFICATE-----") {
        return Some(FileInfo::new(
            "PEM certificate",
            "application/x-pem-file",
        ));
    }

    if data.starts_with(b"-----BEGIN ") {
        return Some(FileInfo::new(
            "PEM encoded data",
            "application/x-pem-file",
        ));
    }

    if data.starts_with(b"#!") {
        let shebang = String::from_utf8_lossy(data);
        let line = shebang
            .lines()
            .next()
            .unwrap_or("#!");

        return Some(FileInfo::text(
            &format!("script, {}", line.trim()),
            "utf-8",
        ));
    }

    None
}

fn detect_audio_video(data: &[u8]) -> Option<FileInfo> {
    if data.starts_with(b"ID3") {
        return Some(FileInfo::new("MPEG ADTS, layer III, ID3", "audio/mpeg"));
    }

    if data.starts_with(b"OggS") {
        return Some(FileInfo::new("Ogg data", "application/ogg"));
    }

    if data.starts_with(b"fLaC") {
        return Some(FileInfo::new("FLAC audio", "audio/flac"));
    }

    if data.starts_with(b"RIFF") && data.len() >= 12 {
        if &data[8..12] == b"WAVE" {
            return Some(FileInfo::new("WAVE audio", "audio/wav"));
        }
    }

    if data.starts_with(b"MThd") {
        return Some(FileInfo::new("Standard MIDI data", "audio/midi"));
    }

    if data.starts_with(b"\x00\x00\x01\xba") {
        return Some(FileInfo::new("MPEG program stream", "video/mpeg"));
    }

    if data.starts_with(b"\x00\x00\x01\xb3") {
        return Some(FileInfo::new("MPEG video sequence", "video/mpeg"));
    }

    None
}

fn detect_executable(data: &[u8]) -> Option<FileInfo> {
    if data.starts_with(b"\x7fELF") {
        return Some(detect_elf(data));
    }

    if data.starts_with(b"MZ") {
        return Some(FileInfo::new(
            "DOS/Windows executable (PE)",
            "application/vnd.microsoft.portable-executable",
        ));
    }

    if data.starts_with(b"\xFE\xED\xFA\xCE")
        || data.starts_with(b"\xFE\xED\xFA\xCF")
        || data.starts_with(b"\xCE\xFA\xED\xFE")
        || data.starts_with(b"\xCF\xFA\xED\xFE")
    {
        return Some(FileInfo::new(
            "Mach-O executable",
            "application/x-mach-binary",
        ));
    }

    if data.starts_with(b"\xCA\xFE\xBA\xBE") {
        return Some(FileInfo::new(
            "Java class or Mach-O universal binary",
            "application/octet-stream",
        ));
    }

    if data.starts_with(b"\x00asm") {
        return Some(FileInfo::new(
            "WebAssembly binary module",
            "application/wasm",
        ));
    }

    None
}

fn detect_database(data: &[u8]) -> Option<FileInfo> {
    if data.starts_with(b"SQLite format 3\0") {
        return Some(FileInfo::new(
            "SQLite 3.x database",
            "application/vnd.sqlite3",
        ));
    }

    if data.starts_with(b"Berkeley DB") {
        return Some(FileInfo::new(
            "Berkeley DB",
            "application/x-berkeley-db",
        ));
    }

    if data.starts_with(b"PGDMP") {
        return Some(FileInfo::new(
            "PostgreSQL custom database dump",
            "application/octet-stream",
        ));
    }

    None
}

fn detect_content(data: &[u8]) -> FileInfo {
    if data.starts_with(b"!<arch>\n") {
        return FileInfo::new("current ar archive", "application/x-archive");
    }
    if data.is_empty() {
        return FileInfo::new("empty", "inode/x-empty");
    }

    if let Some(info) = detect_executable(data) {
        return info;
    }

    if let Some(info) = detect_archive(data) {
        return info;
    }

    if let Some(info) = detect_image(data) {
        return info;
    }

    if let Some(info) = detect_audio_video(data) {
        return info;
    }

    if let Some(info) = detect_document(data) {
        return info;
    }

    if let Some(info) = detect_database(data) {
        return info;
    }

    detect_text(data)
}

fn os_error(e: &io::Error) -> String {
    let s = e.to_string();
    match s.find(" (os error") {
        Some(i) => s[..i].to_string(),
        None => s,
    }
}

fn detect_path(path: &Path, dereference: bool) -> FileInfo {
    let metadata = if dereference {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    };

    let metadata = match metadata {
        Ok(m) => m,
        Err(e) => {
            return FileInfo::error(format!("cannot open `{}' ({})", path.display(), os_error(&e)));
        }
    };

    let kind = metadata.file_type();

    if !dereference && kind.is_symlink() {
        let target = match fs::read_link(path) {
            Ok(p) => p.display().to_string(),
            Err(_) => "?".into(),
        };

        let broken = fs::metadata(path).is_err();
        return FileInfo::new(
            &format!("{}symbolic link to {}", if broken { "broken " } else { "" }, target),
            "inode/symlink",
        );
    }

    if kind.is_dir() {
        return FileInfo::new("directory", "inode/directory");
    }

    #[cfg(unix)]
    {
        use std::os::unix::fs::FileTypeExt;

        if kind.is_fifo() {
            return FileInfo::new("fifo (named pipe)", "inode/fifo");
        }

        if kind.is_socket() {
            return FileInfo::new("socket", "inode/socket");
        }

        if kind.is_block_device() || kind.is_char_device() {
            use std::os::unix::fs::MetadataExt;
            let dev = metadata.rdev();
            let major = ((dev >> 8) & 0xfff) | ((dev >> 32) & !0xfff);
            let minor = (dev & 0xff) | ((dev >> 12) & !0xff);
            return if kind.is_block_device() {
                FileInfo::new(&format!("block special ({}/{})", major, minor), "inode/blockdevice")
            } else {
                FileInfo::new(&format!("character special ({}/{})", major, minor), "inode/chardevice")
            };
        }
    }

    if !kind.is_file() {
        return FileInfo::new("special file", "application/octet-stream");
    }

    match read_limited(path) {
        Ok(mut data) => {
            // ELF section headers live at the end of the file: read all of it
            if data.starts_with(b"\x7fELF") && metadata.len() as usize > data.len() && metadata.len() < (1 << 29) {
                if let Ok(full) = fs::read(path) {
                    data = full;
                }
            }
            detect_content(&data)
        }
        Err(e) => FileInfo::error(format!("cannot open `{}' ({})", path.display(), os_error(&e))),
    }
}

fn detect_stdin() -> FileInfo {
    match read_stdin() {
        Ok(data) => detect_content(&data),
        Err(e) => FileInfo::error(format!("cannot read standard input ({})", os_error(&e))),
    }
}

fn print_help() {
    println!(
        "file {}

Usage: file [OPTION...] FILE...

Determine file type.

Options:
  -b, --brief             Do not prepend filenames to output
  -i, --mime              Output MIME type and encoding
      --mime-type         Output MIME type only
  -L, --dereference       Follow symbolic links
  -h, --no-dereference    Do not follow symbolic links
  -z, --uncompress        Try to look inside compressed files
  -F, --separator STR    Use STR as separator instead of ': '
  -N, --no-pad            Do not pad filenames
  -0, --print0            Output a null character after the filename
  -f, --files-from FILE   Read the filenames to be examined from FILE
  -E                      Exit with an error status when a file cannot be read
  -s, --special-files     Accepted for compatibility
  -k, --keep-going, -n, -r, -p, -l, -m, -e, -P
                          Accepted for compatibility (short options can be combined: -bi)
      --help              Display this help
      --version           Display version

Special operands:
  -                       Read from standard input

Examples:
  file /etc/passwd
  file -b /etc/passwd
  file -i /etc/passwd
  file --mime-type /etc/passwd
  file -L /bin/sh
  file -z archive.gz",
        VERSION
    );
}

fn parse_args() -> Result<Options, String> {
    let mut options = Options { separator: ":".into(), ..Default::default() };
    let args: Vec<String> = env::args().skip(1).collect();
    let mut i = 0;
    let mut parsing_options = true;
    let mut files_from: Vec<String> = Vec::new();
    let mut custom_sep = false;

    let read_list = |path: &str| -> Result<Vec<String>, String> {
        let text = if path == "-" {
            let mut s = String::new();
            io::stdin().read_to_string(&mut s).map_err(|e| e.to_string())?;
            s
        } else {
            fs::read_to_string(path).map_err(|e| format!("cannot open `{}' ({})", path, os_error(&e)))?
        };
        Ok(text.lines().filter(|l| !l.is_empty()).map(String::from).collect())
    };

    while i < args.len() {
        let arg = args[i].clone();
        i += 1;
        if !parsing_options || arg == "-" || !arg.starts_with('-') {
            options.files.push(arg);
            continue;
        }
        if arg == "--" {
            parsing_options = false;
            continue;
        }
        if let Some(long) = arg.strip_prefix("--") {
            let (name, inline) = match long.split_once('=') {
                Some((n, v)) => (n, Some(v.to_string())),
                None => (long, None),
            };
            let take = |i: &mut usize| -> Result<String, String> {
                match &inline {
                    Some(v) => Ok(v.clone()),
                    None => {
                        *i += 1;
                        args.get(*i - 1).cloned().ok_or_else(|| format!("option '--{}' requires an argument", name))
                    }
                }
            };
            match name {
                "brief" => options.brief = true,
                "mime" => {
                    options.mime = true;
                    options.mime_type_only = false;
                }
                "mime-type" => {
                    options.mime = true;
                    options.mime_type_only = true;
                }
                "mime-encoding" => {}
                "dereference" => options.dereference = true,
                "no-dereference" => options.dereference = false,
                "uncompress" => options.decompress = true,
                "no-pad" => options.no_pad = true,
                "print0" => options.print0 = true,
                "keep-going" | "no-buffer" | "raw" | "preserve-date" | "no-sandbox" | "special-files-only" => {}
                "special-files" => options.special_files = true,
                "extension" => options.extension = true,
                "apple" => {}
                "separator" => {
                    options.separator = take(&mut i)?;
                    custom_sep = true;
                }
                "files-from" => files_from.extend(read_list(&take(&mut i)?)?),
                "exclude" | "magic-file" | "parameter" | "exclude-quiet" => {
                    take(&mut i)?;
                }
                "help" => {
                    print_help();
                    std::process::exit(0);
                }
                "version" => {
                    println!("file {}", VERSION);
                    std::process::exit(0);
                }
                _ => return Err(format!("unrecognized option '--{}'", name)),
            }
            continue;
        }
        let chars: Vec<char> = arg[1..].chars().collect();
        let mut j = 0;
        while j < chars.len() {
            let c = chars[j];
            j += 1;
            match c {
                'b' => options.brief = true,
                'i' => {
                    options.mime = true;
                    options.mime_type_only = false;
                }
                'L' => options.dereference = true,
                'h' => options.dereference = false,
                'z' | 'Z' => options.decompress = true,
                'N' => options.no_pad = true,
                '0' => options.print0 = true,
                'E' => options.error_exit = true,
                's' => options.special_files = true,
                'k' | 'n' | 'r' | 'p' | 'l' | 'c' | 'd' | 'S' | 'C' => {}
                'v' => {
                    println!("file {}", VERSION);
                    std::process::exit(0);
                }
                'F' | 'f' | 'e' | 'm' | 'P' => {
                    let rest: String = chars[j..].iter().collect();
                    j = chars.len();
                    let val = if !rest.is_empty() {
                        rest
                    } else if i < args.len() {
                        i += 1;
                        args[i - 1].clone()
                    } else {
                        return Err(format!("option requires an argument -- '{}'", c));
                    };
                    match c {
                        'F' => {
                            options.separator = val;
                            custom_sep = true;
                        }
                        'f' => files_from.extend(read_list(&val)?),
                        _ => {}
                    }
                }
                _ => return Err(format!("invalid option -- '{}'", c)),
            }
        }
    }
    let _ = custom_sep;
    // names from -f come before the ones on the command line, as in file(1)
    files_from.append(&mut options.files);
    options.files = files_from;
    if options.files.is_empty() {
        return Err("no file specified".into());
    }
    Ok(options)
}

fn print_result(name: &str, width: usize, info: &FileInfo, options: &Options) {
    let output = if info.error {
        info.description.clone()
    } else if options.mime {
        info.mime_output(options.mime_type_only)
    } else {
        info.description.clone()
    };

    if options.brief {
        println!("{}", output);
    } else if options.print0 {
        print!("{}\0 {}\n", name, output);
    } else {
        // names are padded so that the descriptions line up, like file(1)
        let pad = if options.no_pad { 0 } else { width.saturating_sub(name.chars().count()) };
        println!("{}{}{} {}", name, options.separator, " ".repeat(pad), output);
    }
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let options = match parse_args() {
        Ok(o) => o,
        Err(e) => {
            eprintln!("file: {}", e);
            eprintln!("Try 'file --help' for more information.");
            std::process::exit(2);
        }
    };

    let mut stdin_consumed = false;
    let mut failed = false;
    let width = options.files.iter().map(|f| f.chars().count()).max().unwrap_or(0);

    for filename in &options.files {
        let info = if filename == "-" {
            if stdin_consumed {
                FileInfo::new(
                    "standard input already consumed",
                    "application/x-not-readable",
                )
            } else {
                stdin_consumed = true;
                detect_stdin()
            }
        } else {
            detect_path(&PathBuf::from(filename), options.dereference)
        };

        if info.error {
            failed = true;
        }
        let mut info = info;
        if options.error_exit && info.error && filename != "-" && fs::symlink_metadata(filename).is_err() {
            info.description = info.description.replacen("cannot open", "ERROR: cannot stat", 1);
        }

        if options.decompress
            && (info.mime == "application/gzip"
                || info.mime == "application/x-bzip2"
                || info.mime == "application/x-xz"
                || info.mime == "application/zstd")
        {
            // La detección del formato comprimido se mantiene.
            // La descompresión requiere un backend específico.
        }

        print_result(filename, width, &info, &options);
    }

    if failed && options.error_exit {
        std::process::exit(1);
    }
}
