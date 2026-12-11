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
}

struct FileInfo {
    description: String,
    mime: String,
    charset: Option<String>,
}

impl FileInfo {
    fn new(description: &str, mime: &str) -> Self {
        Self {
            description: description.to_string(),
            mime: mime.to_string(),
            charset: None,
        }
    }

    fn text(description: &str, charset: &str) -> Self {
        Self {
            description: description.to_string(),
            mime: "text/plain".into(),
            charset: Some(charset.into()),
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

fn detect_elf(data: &[u8]) -> FileInfo {
    if data.len() < 20 {
        return FileInfo::new("ELF executable", "application/x-elf");
    }

    let class = match data[4] {
        1 => "32-bit",
        2 => "64-bit",
        _ => "unknown-class",
    };

    let endian = match data[5] {
        1 => "LSB",
        2 => "MSB",
        _ => "unknown-endian",
    };

    let object_type = match data[16] {
        1 => "relocatable",
        2 => "executable",
        3 => "shared object",
        4 => "core file",
        _ => "object",
    };

    let machine = match data[5] {
        1 => match u16::from_le_bytes([data[18], data[19]]) {
            3 => "Intel 80386",
            8 => "MIPS",
            20 => "PowerPC",
            21 => "PowerPC64",
            40 => "ARM",
            62 => "x86-64",
            183 => "AArch64",
            243 => "RISC-V",
            _ => "unknown architecture",
        },
        2 => match u16::from_be_bytes([data[18], data[19]]) {
            3 => "Intel 80386",
            8 => "MIPS",
            20 => "PowerPC",
            21 => "PowerPC64",
            40 => "ARM",
            62 => "x86-64",
            183 => "AArch64",
            243 => "RISC-V",
            _ => "unknown architecture",
        },
        _ => "unknown architecture",
    };

    FileInfo::new(
        &format!("ELF {}, {}, {}, {}", class, endian, object_type, machine),
        "application/x-elf",
    )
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

fn detect_path(path: &Path, dereference: bool) -> FileInfo {
    let metadata = if dereference {
        fs::metadata(path)
    } else {
        fs::symlink_metadata(path)
    };

    let metadata = match metadata {
        Ok(m) => m,
        Err(e) => {
            return FileInfo::new(
                &format!("cannot open: {}", e),
                "application/x-not-found",
            );
        }
    };

    let kind = metadata.file_type();

    if !dereference && kind.is_symlink() {
        let target = match fs::read_link(path) {
            Ok(p) => p.display().to_string(),
            Err(_) => "?".into(),
        };

        return FileInfo::new(
            &format!("symbolic link to {}", target),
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

        if kind.is_block_device() {
            return FileInfo::new("block special", "inode/blockdevice");
        }

        if kind.is_char_device() {
            return FileInfo::new("character special", "inode/chardevice");
        }
    }

    if !kind.is_file() {
        return FileInfo::new("special file", "application/octet-stream");
    }

    match read_limited(path) {
        Ok(data) => detect_content(&data),
        Err(e) => FileInfo::new(
            &format!("cannot read: {}", e),
            "application/x-not-readable",
        ),
    }
}

fn detect_stdin() -> FileInfo {
    match read_stdin() {
        Ok(data) => detect_content(&data),
        Err(e) => FileInfo::new(
            &format!("cannot read standard input: {}", e),
            "application/x-not-readable",
        ),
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
    let mut options = Options {
        separator: ": ".into(),
        ..Default::default()
    };

    let mut args = env::args().skip(1);
    let mut parsing_options = true;

    while let Some(arg) = args.next() {
        if parsing_options && arg == "--" {
            parsing_options = false;
            continue;
        }

        if parsing_options {
            match arg.as_str() {
                "-b" | "--brief" => options.brief = true,

                "-i" | "--mime" => {
                    options.mime = true;
                    options.mime_type_only = false;
                }

                "--mime-type" => {
                    options.mime = true;
                    options.mime_type_only = true;
                }

                "-L" | "--dereference" => {
                    options.dereference = true;
                }

                "-h" | "--no-dereference" => {
                    options.dereference = false;
                }

                "-z" | "--uncompress" => {
                    options.decompress = true;
                }

                "-N" | "--no-pad" => {}

                "-F" | "--separator" => {
                    options.separator = args
                        .next()
                        .ok_or_else(|| format!("{} requires an argument", arg))?;
                }

                "--help" => {
                    print_help();
                    std::process::exit(0);
                }

                "-v" | "--version" => {
                    println!("file {}", VERSION);
                    std::process::exit(0);
                }

                _ if arg.starts_with("--separator=") => {
                    options.separator = arg["--separator=".len()..].to_string();
                }

                _ if arg.starts_with('-') && arg != "-" => {
                    return Err(format!("unsupported option: {}", arg));
                }

                _ => options.files.push(arg),
            }
        } else {
            options.files.push(arg);
        }
    }

    if options.files.is_empty() {
        return Err("no file specified".into());
    }

    Ok(options)
}

fn print_result(name: &str, info: &FileInfo, options: &Options) {
    let output = if options.mime {
        info.mime_output(options.mime_type_only)
    } else {
        info.description.clone()
    };

    if options.brief {
        println!("{}", output);
    } else {
        println!("{}{}{}", name, options.separator, output);
    }
}

pub fn main() {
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

        if info.description.starts_with("cannot open:")
            || info.description.starts_with("cannot read:")
            || info.description.starts_with("cannot read standard input:")
        {
            failed = true;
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

        print_result(filename, &info, &options);
    }

    if failed {
        std::process::exit(1);
    }
}
