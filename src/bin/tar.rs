// tar - an archiver (create, extract, list) for ustar / GNU / pax archives.
//
// Pure Rust: gzip (-z, and automatically on read) is implemented here with a streaming inflate
// and a deflate encoder, so no zlib is needed. bzip2 (-j), xz (-J) and zstd (--zstd) are
// handled, like GNU tar does, by running the `bzip2` / `xz` / `zstd` programs when they exist.
//
// No architecture- or libc-specific code is used: device numbers are encoded by hand, and
// ownership/timestamps go through std or portable libc calls.

use std::collections::{HashMap, HashSet};
use std::env;
use std::ffi::{CString, OsStr, OsString};
use std::fs::{self, File, Metadata};
use std::io::{self, BufRead, BufReader, BufWriter, Read, Write};
use std::os::unix::ffi::{OsStrExt, OsStringExt};
use std::os::unix::fs::{FileTypeExt, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

const VERSION: &str = env!("CARGO_PKG_VERSION");
const BLOCK: usize = 512;

// ============================================================================================
// CRC-32 + gzip (inflate / deflate)
// ============================================================================================

fn crc_table() -> &'static [u32; 256] {
    static TABLE: std::sync::OnceLock<[u32; 256]> = std::sync::OnceLock::new();
    TABLE.get_or_init(|| {
        let mut t = [0u32; 256];
        for (i, e) in t.iter_mut().enumerate() {
            let mut c = i as u32;
            for _ in 0..8 {
                c = if c & 1 != 0 { 0xEDB8_8320 ^ (c >> 1) } else { c >> 1 };
            }
            *e = c;
        }
        t
    })
}

fn crc32_update(mut crc: u32, data: &[u8]) -> u32 {
    let t = crc_table();
    crc = !crc;
    for &b in data {
        crc = t[((crc ^ b as u32) & 0xff) as usize] ^ (crc >> 8);
    }
    !crc
}

const LEN_BASE: [u16; 29] =
    [3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115, 131, 163, 195, 227, 258];
const LEN_EXTRA: [u8; 29] = [0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0];
const DIST_BASE: [u16; 30] = [
    1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537, 2049, 3073, 4097, 6145, 8193,
    12289, 16385, 24577,
];
const DIST_EXTRA: [u8; 30] = [0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12, 13, 13];
const CL_ORDER: [usize; 19] = [16, 17, 18, 0, 8, 7, 9, 6, 10, 5, 11, 4, 12, 3, 13, 2, 14, 1, 15];

fn bad(msg: &str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, msg.to_string())
}

/// Canonical Huffman decoding table with a single full-width lookup.
struct Huff {
    table: Vec<u32>, // (symbol << 4) | length; 0 = invalid
    bits: u32,
}

impl Huff {
    fn new(lengths: &[u8]) -> io::Result<Huff> {
        let maxlen = lengths.iter().copied().max().unwrap_or(0) as u32;
        if maxlen == 0 {
            return Ok(Huff { table: vec![0; 2], bits: 1 });
        }
        let mut count = [0u32; 16];
        for &l in lengths {
            count[l as usize] += 1;
        }
        count[0] = 0;
        let mut next = [0u32; 16];
        let mut code = 0u32;
        for l in 1..16 {
            code = (code + count[l - 1]) << 1;
            next[l] = code;
        }
        let size = 1usize << maxlen;
        let mut table = vec![0u32; size];
        for (sym, &l) in lengths.iter().enumerate() {
            if l == 0 {
                continue;
            }
            let l = l as u32;
            let c = next[l as usize];
            next[l as usize] += 1;
            if c >= (1 << l) {
                return Err(bad("invalid Huffman code lengths"));
            }
            let rev = c.reverse_bits() >> (32 - l);
            let mut idx = rev as usize;
            while idx < size {
                table[idx] = ((sym as u32) << 4) | l;
                idx += 1 << l;
            }
        }
        Ok(Huff { table, bits: maxlen })
    }
}

enum InfState {
    BlockHeader,
    Stored(usize),
    Codes(Huff, Huff),
    Done,
}

struct Inflater<R: BufRead> {
    r: R,
    bitbuf: u64,
    bitcnt: u32,
    ring: Vec<u8>,
    rpos: usize,
    out: Vec<u8>,
    out_pos: usize,
    state: InfState,
    last: bool,
    eof: bool,
}

const RING: usize = 1 << 15;

impl<R: BufRead> Inflater<R> {
    fn new(r: R) -> Self {
        Inflater {
            r,
            bitbuf: 0,
            bitcnt: 0,
            ring: vec![0; RING],
            rpos: 0,
            out: Vec::with_capacity(1 << 17),
            out_pos: 0,
            state: InfState::BlockHeader,
            last: false,
            eof: false,
        }
    }

    fn refill(&mut self) -> io::Result<()> {
        while self.bitcnt <= 56 {
            let buf = self.r.fill_buf()?;
            if buf.is_empty() {
                self.eof = true;
                return Ok(());
            }
            // take as many bytes as fit
            let n = ((64 - self.bitcnt) / 8) as usize;
            let n = n.min(buf.len());
            for &b in &buf[..n] {
                self.bitbuf |= (b as u64) << self.bitcnt;
                self.bitcnt += 8;
            }
            self.r.consume(n);
        }
        Ok(())
    }

    fn bits(&mut self, n: u32) -> io::Result<u32> {
        if n == 0 {
            return Ok(0);
        }
        if self.bitcnt < n {
            self.refill()?;
            if self.bitcnt < n {
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected end of gzip stream"));
            }
        }
        let v = (self.bitbuf & ((1u64 << n) - 1)) as u32;
        self.bitbuf >>= n;
        self.bitcnt -= n;
        Ok(v)
    }

    fn sym(&mut self, h: &Huff) -> io::Result<usize> {
        if self.bitcnt < h.bits {
            self.refill()?;
        }
        let e = h.table[(self.bitbuf & ((1u64 << h.bits) - 1)) as usize];
        let l = e & 15;
        if l == 0 || l > self.bitcnt {
            return Err(bad("invalid Huffman code in gzip data"));
        }
        self.bitbuf >>= l;
        self.bitcnt -= l;
        Ok((e >> 4) as usize)
    }

    fn put(&mut self, b: u8) {
        self.ring[self.rpos & (RING - 1)] = b;
        self.rpos += 1;
        self.out.push(b);
    }

    fn read_dynamic(&mut self) -> io::Result<(Huff, Huff)> {
        let hlit = self.bits(5)? as usize + 257;
        let hdist = self.bits(5)? as usize + 1;
        let hclen = self.bits(4)? as usize + 4;
        let mut cl = [0u8; 19];
        for &o in CL_ORDER.iter().take(hclen) {
            cl[o] = self.bits(3)? as u8;
        }
        let clh = Huff::new(&cl)?;
        let mut lens = vec![0u8; hlit + hdist];
        let mut i = 0;
        while i < lens.len() {
            let s = self.sym(&clh)?;
            match s {
                0..=15 => {
                    lens[i] = s as u8;
                    i += 1;
                }
                16 => {
                    if i == 0 {
                        return Err(bad("invalid gzip data"));
                    }
                    let prev = lens[i - 1];
                    let n = 3 + self.bits(2)? as usize;
                    for _ in 0..n {
                        if i >= lens.len() {
                            return Err(bad("invalid gzip data"));
                        }
                        lens[i] = prev;
                        i += 1;
                    }
                }
                _ => {
                    let n = if s == 17 { 3 + self.bits(3)? as usize } else { 11 + self.bits(7)? as usize };
                    if i + n > lens.len() {
                        return Err(bad("invalid gzip data"));
                    }
                    i += n; // zeros
                }
            }
        }
        Ok((Huff::new(&lens[..hlit])?, Huff::new(&lens[hlit..])?))
    }

    fn fixed() -> io::Result<(Huff, Huff)> {
        let mut l = [0u8; 288];
        for (i, e) in l.iter_mut().enumerate() {
            *e = match i {
                0..=143 => 8,
                144..=255 => 9,
                256..=279 => 7,
                _ => 8,
            };
        }
        Ok((Huff::new(&l)?, Huff::new(&[5u8; 30])?))
    }

    /// Decodes until at least `want` bytes of output are pending or the stream ends.
    fn fill(&mut self, want: usize) -> io::Result<()> {
        if self.out_pos == self.out.len() {
            self.out.clear();
            self.out_pos = 0;
        }
        while self.out.len() - self.out_pos < want {
            match std::mem::replace(&mut self.state, InfState::Done) {
                InfState::Done => return Ok(()),
                InfState::BlockHeader => {
                    if self.last {
                        self.state = InfState::Done;
                        return Ok(());
                    }
                    self.last = self.bits(1)? == 1;
                    match self.bits(2)? {
                        0 => {
                            // stored: discard the remaining bits of the byte
                            let drop = self.bitcnt % 8;
                            self.bitbuf >>= drop;
                            self.bitcnt -= drop;
                            let len = self.bits(16)? as usize;
                            let nlen = self.bits(16)? as usize;
                            if len != (!nlen & 0xffff) {
                                return Err(bad("invalid stored block lengths"));
                            }
                            self.state = InfState::Stored(len);
                        }
                        1 => {
                            let (a, b) = Self::fixed()?;
                            self.state = InfState::Codes(a, b);
                        }
                        2 => {
                            let (a, b) = self.read_dynamic()?;
                            self.state = InfState::Codes(a, b);
                        }
                        _ => return Err(bad("invalid gzip block type")),
                    }
                }
                InfState::Stored(mut n) => {
                    while n > 0 && self.out.len() - self.out_pos < want {
                        let b = self.bits(8)? as u8;
                        self.put(b);
                        n -= 1;
                    }
                    self.state = if n == 0 { InfState::BlockHeader } else { InfState::Stored(n) };
                }
                InfState::Codes(lit, dist) => {
                    let mut finished = false;
                    while self.out.len() - self.out_pos < want {
                        let s = self.sym(&lit)?;
                        if s < 256 {
                            self.put(s as u8);
                        } else if s == 256 {
                            finished = true;
                            break;
                        } else {
                            let li = s - 257;
                            if li >= 29 {
                                return Err(bad("invalid length code"));
                            }
                            let len = LEN_BASE[li] as usize + self.bits(LEN_EXTRA[li] as u32)? as usize;
                            let ds = self.sym(&dist)?;
                            if ds >= 30 {
                                return Err(bad("invalid distance code"));
                            }
                            let d = DIST_BASE[ds] as usize + self.bits(DIST_EXTRA[ds] as u32)? as usize;
                            if d > self.rpos {
                                return Err(bad("invalid distance in gzip data"));
                            }
                            for _ in 0..len {
                                let b = self.ring[(self.rpos - d) & (RING - 1)];
                                self.put(b);
                            }
                        }
                    }
                    self.state = if finished { InfState::BlockHeader } else { InfState::Codes(lit, dist) };
                }
            }
        }
        Ok(())
    }

    fn finished(&self) -> bool {
        matches!(self.state, InfState::Done) && self.out_pos == self.out.len()
    }
}

/// gzip reader: header, deflate stream, CRC trailer, multiple members.
struct GzReader<R: BufRead> {
    inf: Option<Inflater<R>>,
    inner: Option<R>,
    crc: u32,
    size: u32,
    done: bool,
    started: bool,
}

impl<R: BufRead> GzReader<R> {
    fn new(r: R) -> Self {
        GzReader { inf: None, inner: Some(r), crc: 0, size: 0, done: false, started: false }
    }

    fn read_header(r: &mut R) -> io::Result<bool> {
        let mut h = [0u8; 10];
        let mut got = 0;
        while got < 10 {
            let n = r.read(&mut h[got..])?;
            if n == 0 {
                if got == 0 {
                    return Ok(false);
                }
                return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "unexpected end of gzip header"));
            }
            got += n;
        }
        if h[0] != 0x1f || h[1] != 0x8b || h[2] != 8 {
            return Err(bad("not in gzip format"));
        }
        let flg = h[3];
        let skip_cstr = |r: &mut R| -> io::Result<()> {
            let mut b = [0u8; 1];
            loop {
                r.read_exact(&mut b)?;
                if b[0] == 0 {
                    return Ok(());
                }
            }
        };
        if flg & 4 != 0 {
            let mut l = [0u8; 2];
            r.read_exact(&mut l)?;
            let n = u16::from_le_bytes(l) as usize;
            let mut skip = vec![0u8; n];
            r.read_exact(&mut skip)?;
        }
        if flg & 8 != 0 {
            skip_cstr(r)?;
        }
        if flg & 16 != 0 {
            skip_cstr(r)?;
        }
        if flg & 2 != 0 {
            let mut c = [0u8; 2];
            r.read_exact(&mut c)?;
        }
        Ok(true)
    }
}

impl<R: BufRead> Read for GzReader<R> {
    fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
        loop {
            if self.done {
                return Ok(0);
            }
            if self.inf.is_none() {
                let mut r = self.inner.take().unwrap();
                match Self::read_header(&mut r) {
                    Ok(true) => {}
                    Ok(false) => {
                        self.done = true;
                        return Ok(0);
                    }
                    Err(e) => {
                        // trailing garbage after the first member (e.g. tape padding) is ignored
                        if self.started {
                            self.done = true;
                            return Ok(0);
                        }
                        return Err(e);
                    }
                }
                self.started = true;
                self.inf = Some(Inflater::new(r));
                self.crc = 0;
                self.size = 0;
            }
            let inf = self.inf.as_mut().unwrap();
            inf.fill(buf.len().max(4096))?;
            let avail = inf.out.len() - inf.out_pos;
            if avail > 0 {
                let n = avail.min(buf.len());
                buf[..n].copy_from_slice(&inf.out[inf.out_pos..inf.out_pos + n]);
                inf.out_pos += n;
                self.crc = crc32_update(self.crc, &buf[..n]);
                self.size = self.size.wrapping_add(n as u32);
                return Ok(n);
            }
            if inf.finished() {
                // trailer: CRC32 and ISIZE, byte aligned after the last block
                let inf = self.inf.take().unwrap();
                let mut bits_left = inf.bitcnt;
                let mut bitbuf = inf.bitbuf;
                let drop = bits_left % 8;
                bitbuf >>= drop;
                bits_left -= drop;
                let mut r = inf.r;
                let mut trailer = [0u8; 8];
                let mut have = 0;
                while bits_left >= 8 && have < 8 {
                    trailer[have] = (bitbuf & 0xff) as u8;
                    bitbuf >>= 8;
                    bits_left -= 8;
                    have += 1;
                }
                // bytes that were prefetched into the bit buffer beyond the trailer cannot be
                // pushed back, so refuse to continue with another member in that case
                let extra_prefetched = bits_left / 8;
                if have < 8 {
                    r.read_exact(&mut trailer[have..])?;
                }
                let crc = u32::from_le_bytes([trailer[0], trailer[1], trailer[2], trailer[3]]);
                let size = u32::from_le_bytes([trailer[4], trailer[5], trailer[6], trailer[7]]);
                if crc != self.crc || size != self.size {
                    return Err(bad("gzip: crc error"));
                }
                if extra_prefetched > 0 {
                    self.done = true;
                    return Ok(0);
                }
                self.inner = Some(r);
                // the loop continues with a possible next member
                continue;
            }
        }
    }
}

// ---- deflate (LZ77 + fixed Huffman codes) ---------------------------------------------------

struct BitWriter {
    acc: u64,
    n: u32,
    out: Vec<u8>,
}

impl BitWriter {
    fn put(&mut self, v: u32, bits: u32) {
        self.acc |= (v as u64) << self.n;
        self.n += bits;
        while self.n >= 8 {
            self.out.push((self.acc & 0xff) as u8);
            self.acc >>= 8;
            self.n -= 8;
        }
    }
    fn flush_byte(&mut self) {
        if self.n > 0 {
            self.out.push((self.acc & 0xff) as u8);
            self.acc = 0;
            self.n = 0;
        }
    }
}

fn rev(code: u32, bits: u32) -> u32 {
    code.reverse_bits() >> (32 - bits)
}

fn fixed_lit(sym: u32) -> (u32, u32) {
    match sym {
        0..=143 => (rev(0x30 + sym, 8), 8),
        144..=255 => (rev(0x190 + (sym - 144), 9), 9),
        256..=279 => (rev(sym - 256, 7), 7),
        _ => (rev(0xC0 + (sym - 280), 8), 8),
    }
}

const HASH_BITS: u32 = 15;
const WINDOW: usize = 32768;
const CHUNK: usize = 1 << 18;

struct GzWriter<W: Write> {
    w: W,
    data: Vec<u8>,
    done_upto: usize, // bytes of `data` already compressed (the window)
    bw: BitWriter,
    head: Vec<i32>,
    prev: Vec<i32>,
    crc: u32,
    size: u32,
    wrote_header: bool,
}

impl<W: Write> GzWriter<W> {
    fn new(w: W) -> Self {
        GzWriter {
            w,
            data: Vec::with_capacity(WINDOW + CHUNK),
            done_upto: 0,
            bw: BitWriter { acc: 0, n: 0, out: Vec::new() },
            head: vec![-1; 1 << HASH_BITS],
            prev: vec![-1; WINDOW],
            crc: 0,
            size: 0,
            wrote_header: false,
        }
    }

    fn hash(d: &[u8], i: usize) -> usize {
        let v = (d[i] as u32) | ((d[i + 1] as u32) << 8) | ((d[i + 2] as u32) << 16);
        (v.wrapping_mul(0x9E37_79B1) >> (32 - HASH_BITS)) as usize
    }

    fn insert(&mut self, i: usize) {
        if i + 3 <= self.data.len() {
            let h = Self::hash(&self.data, i);
            self.prev[i & (WINDOW - 1)] = self.head[h];
            self.head[h] = i as i32;
        }
    }

    fn emit_lit(&mut self, b: u8) {
        let (c, n) = fixed_lit(b as u32);
        self.bw.put(c, n);
    }

    fn emit_match(&mut self, len: usize, dist: usize) {
        let mut li = 28;
        while LEN_BASE[li] as usize > len {
            li -= 1;
        }
        let (c, n) = fixed_lit(257 + li as u32);
        self.bw.put(c, n);
        self.bw.put((len - LEN_BASE[li] as usize) as u32, LEN_EXTRA[li] as u32);
        let mut di = 29;
        while DIST_BASE[di] as usize > dist {
            di -= 1;
        }
        self.bw.put(rev(di as u32, 5), 5);
        self.bw.put((dist - DIST_BASE[di] as usize) as u32, DIST_EXTRA[di] as u32);
    }

    /// Compresses data[done_upto..] as one fixed-Huffman block.
    fn compress(&mut self, last: bool) -> io::Result<()> {
        if !self.wrote_header {
            self.w.write_all(&[0x1f, 0x8b, 8, 0, 0, 0, 0, 0, 0, 3])?;
            self.wrote_header = true;
        }
        // rebuild the hash chains for the window
        self.head.iter_mut().for_each(|h| *h = -1);
        for i in 0..self.done_upto {
            self.insert(i);
        }
        self.bw.put(last as u32, 1);
        self.bw.put(1, 2);
        let end = self.data.len();
        let mut i = self.done_upto;
        while i < end {
            let mut best_len = 0;
            let mut best_dist = 0;
            if i + 3 <= end {
                let h = Self::hash(&self.data, i);
                let mut cand = self.head[h];
                let mut depth = 48;
                while cand >= 0 && depth > 0 {
                    let c = cand as usize;
                    if i - c > WINDOW - 1 {
                        break;
                    }
                    let max = (end - i).min(258);
                    let mut l = 0;
                    while l < max && self.data[c + l] == self.data[i + l] {
                        l += 1;
                    }
                    if l > best_len {
                        best_len = l;
                        best_dist = i - c;
                        if l == max {
                            break;
                        }
                    }
                    let next = self.prev[c & (WINDOW - 1)];
                    if next >= cand {
                        break;
                    }
                    cand = next;
                    depth -= 1;
                }
            }
            if best_len >= 3 {
                self.emit_match(best_len, best_dist);
                for k in 0..best_len {
                    self.insert(i + k);
                }
                i += best_len;
            } else {
                let b = self.data[i];
                self.emit_lit(b);
                self.insert(i);
                i += 1;
            }
        }
        let (c, n) = fixed_lit(256);
        self.bw.put(c, n);
        if last {
            self.bw.flush_byte();
        }
        self.w.write_all(&self.bw.out)?;
        self.bw.out.clear();
        // keep the last 32 KiB as the window for the next block
        let keep = end.min(WINDOW);
        self.data.drain(..end - keep);
        self.done_upto = keep;
        Ok(())
    }

    fn finish(mut self) -> io::Result<W> {
        self.compress(true)?;
        self.w.write_all(&self.crc.to_le_bytes())?;
        self.w.write_all(&self.size.to_le_bytes())?;
        self.w.flush()?;
        Ok(self.w)
    }
}

impl<W: Write> Write for GzWriter<W> {
    fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
        self.crc = crc32_update(self.crc, buf);
        self.size = self.size.wrapping_add(buf.len() as u32);
        self.data.extend_from_slice(buf);
        while self.data.len() - self.done_upto >= CHUNK {
            self.compress(false)?;
        }
        Ok(buf.len())
    }
    fn flush(&mut self) -> io::Result<()> {
        Ok(())
    }
}

// ============================================================================================
// Output sinks and input sources (plain, gzip, external compressor)
// ============================================================================================

enum Sink {
    Plain(Box<dyn Write>),
    Gz(Option<GzWriter<Box<dyn Write>>>),
    Child(Option<std::process::Child>),
}

impl Sink {
    fn finish(&mut self) -> io::Result<()> {
        match self {
            Sink::Plain(w) => w.flush(),
            Sink::Gz(g) => {
                if let Some(g) = g.take() {
                    g.finish()?;
                }
                Ok(())
            }
            Sink::Child(c) => {
                if let Some(mut ch) = c.take() {
                    drop(ch.stdin.take());
                    let st = ch.wait()?;
                    if !st.success() {
                        return Err(io::Error::new(io::ErrorKind::Other, "compressor failed"));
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
            Sink::Gz(None) => Err(io::Error::new(io::ErrorKind::Other, "closed")),
            Sink::Child(Some(c)) => c.stdin.as_mut().unwrap().write(buf),
            Sink::Child(None) => Err(io::Error::new(io::ErrorKind::Other, "closed")),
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
}

fn comp_program(c: Comp) -> Option<(&'static str, &'static [&'static str], &'static [&'static str])> {
    match c {
        Comp::Bzip2 => Some(("bzip2", &["-c"], &["-dc"])),
        Comp::Xz => Some(("xz", &["-c"], &["-dc"])),
        Comp::Zstd => Some(("zstd", &["-q", "-c"], &["-q", "-dc"])),
        _ => None,
    }
}

fn fatal(msg: &str) -> ! {
    eprintln!("tar: {}", msg);
    std::process::exit(2);
}

fn open_sink(file: Option<&str>, comp: Comp) -> Sink {
    let raw: Box<dyn Write> = match file {
        None | Some("-") => Box::new(BufWriter::with_capacity(1 << 16, io::stdout())),
        Some(f) => match File::create(f) {
            Ok(h) => Box::new(BufWriter::with_capacity(1 << 16, h)),
            Err(e) => fatal(&format!("{}: Cannot open: {}", f, io_msg(&e))),
        },
    };
    match comp {
        Comp::None => Sink::Plain(raw),
        Comp::Gzip => Sink::Gz(Some(GzWriter::new(raw))),
        _ => {
            let (prog, args, _) = comp_program(comp).unwrap();
            drop(raw);
            let out: Stdio = match file {
                None | Some("-") => Stdio::inherit(),
                Some(f) => match File::create(f) {
                    Ok(h) => Stdio::from(h),
                    Err(e) => fatal(&format!("{}: Cannot open: {}", f, io_msg(&e))),
                },
            };
            match Command::new(prog).args(args).stdin(Stdio::piped()).stdout(out).spawn() {
                Ok(c) => Sink::Child(Some(c)),
                Err(e) => fatal(&format!("{}: Cannot exec: {}", prog, io_msg(&e))),
            }
        }
    }
}

fn open_source(file: Option<&str>, forced: Comp) -> Box<dyn Read> {
    let raw: Box<dyn Read + Send> = match file {
        None | Some("-") => Box::new(io::stdin()),
        Some(f) => match File::open(f) {
            Ok(h) => Box::new(h),
            Err(e) => fatal(&format!("{}: Cannot open: {}", f, io_msg(&e))),
        },
    };
    let mut br = BufReader::with_capacity(1 << 16, raw);
    let head: Vec<u8> = br.fill_buf().map(|b| b.iter().take(6).copied().collect()).unwrap_or_default();
    let comp = if head.starts_with(&[0x1f, 0x8b]) {
        Comp::Gzip
    } else if head.starts_with(b"BZh") {
        Comp::Bzip2
    } else if head.starts_with(&[0xfd, b'7', b'z', b'X', b'Z', 0]) {
        Comp::Xz
    } else if head.starts_with(&[0x28, 0xb5, 0x2f, 0xfd]) {
        Comp::Zstd
    } else {
        Comp::None
    };
    let _ = forced;
    match comp {
        Comp::None => Box::new(br),
        Comp::Gzip => Box::new(GzReader::new(br)),
        _ => {
            let (prog, _, args) = comp_program(comp).unwrap();
            let mut child = match Command::new(prog).args(args).stdin(Stdio::piped()).stdout(Stdio::piped()).spawn() {
                Ok(c) => c,
                Err(e) => fatal(&format!("{}: Cannot exec: {}", prog, io_msg(&e))),
            };
            let mut stdin = child.stdin.take().unwrap();
            std::thread::spawn(move || {
                let _ = io::copy(&mut br, &mut stdin);
            });
            Box::new(child.stdout.take().unwrap())
        }
    }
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
      --help                 give this help list"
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
        if !first.starts_with('-') && !first.is_empty() && first.chars().all(|ch| "ctxrudAzjJavfCTXkmpOhPVwLlg".contains(ch)) && first.chars().any(|ch| "ctx".contains(ch)) {
            let bundle = args.remove(0);
            let mut converted = vec![format!("-{}", bundle.replace(['f', 'C', 'T', 'X'], ""))];
            for ch in bundle.chars().filter(|ch| "fCTX".contains(*ch)) {
                if args.is_empty() {
                    fatal(&format!("option requires an argument -- '{}'", ch));
                }
                converted.push(format!("-{}", ch));
                converted.push(args.remove(0));
            }
            old_args = converted;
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
                "overwrite" | "unlink-first" | "overwrite-dir" | "no-overwrite-dir" | "no-same-permissions" | "sparse" | "blocking-factor" => {
                    if name == "blocking-factor" && inline.is_none() {
                        take(&mut i, &name);
                    }
                    if name == "no-same-permissions" {
                        c.preserve = false;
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
                "format" | "owner" | "group" | "mode" | "mtime" | "transform" | "xform" | "index-file" | "warning" | "use-compress-program" => {
                    if inline.is_none() && name != "warning" {
                        take(&mut i, &name);
                    }
                }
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
                'S' | 'w' | 'l' | 'U' | 'B' | 'g' => {}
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
            } else {
                None
            };
        }
    }
    c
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
}

impl<'a> Creator<'a> {
    fn write(&mut self, data: &[u8]) {
        if let Err(e) = self.out.write_all(data) {
            fatal(&format!("Error writing archive: {}", io_msg(&e)));
        }
        self.bytes += data.len() as u64;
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
                self.c.errors += 1;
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
        if excluded(self.c, &name) {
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
            if meta.nlink() > 1 {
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
        // long names: ustar prefix split is not used; GNU 'L'/'K' entries carry them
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
        if let Some(p) = data_path {
            self.copy_file(&p, h.size);
        }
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
            for e in entries {
                let mut child = base.clone();
                child.extend_from_slice(e.as_bytes());
                self.archive(&fs_path.join(&e), &child, false, if top { meta.dev() } else { start_dev });
            }
        }
        if self.c.remove_files && !top || (self.c.remove_files && top) {
            let _ = if ft.is_dir() { fs::remove_dir(fs_path) } else { fs::remove_file(fs_path) };
        }
    }

    fn copy_file(&mut self, p: &Path, size: u64) {
        let mut f = match File::open(p) {
            Ok(f) => f,
            Err(e) => {
                eprintln!("tar: {}: Cannot open: {}", p.display(), io_msg(&e));
                self.c.errors += 1;
                // the header promised `size` bytes
                self.write(&vec![0u8; ((size as usize) + BLOCK - 1) / BLOCK * BLOCK]);
                return;
            }
        };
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

fn do_create(c: &mut Cfg) {
    if c.names.is_empty() {
        fatal("Cowardly refusing to create an empty archive\nTry 'tar --help' or 'tar --usage' for more information.");
    }
    let comp = c.comp.unwrap_or(Comp::None);
    let file = c.file.clone();
    let out = open_sink(file.as_deref(), comp);
    let archive_id = file.as_deref().filter(|f| *f != "-").and_then(|f| fs::metadata(f).ok()).map(|m| (m.dev(), m.ino()));
    let to_stdout = matches!(file.as_deref(), None | Some("-"));
    let names = std::mem::take(&mut c.names);
    let verbose_stderr = to_stdout;
    let mut cr = Creator { c, out, ids: Ids { users: None, groups: None }, hard: HashMap::new(), archive_id, bytes: 0, verbose_to_stderr: verbose_stderr };
    for (dir, name) in &names {
        let fs_path = match dir {
            Some(d) => d.join(name),
            None => PathBuf::from(name),
        };
        cr.archive(&fs_path, name.as_bytes(), true, 0);
    }
    // end of archive: two zero blocks, padded to a 10240-byte record like GNU tar
    cr.write(&[0u8; BLOCK * 2]);
    let rec = 10240;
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

fn read_data(r: &mut dyn Read, size: u64) -> io::Result<Vec<u8>> {
    if size > (1 << 26) {
        return Err(bad("extended header too large"));
    }
    let mut v = vec![0u8; size as usize];
    r.read_exact(&mut v)?;
    skip(r, (BLOCK as u64 - size % BLOCK as u64) % BLOCK as u64)?;
    Ok(v)
}

fn strip_name(c: &Cfg, name: &[u8]) -> Option<Vec<u8>> {
    let mut parts: Vec<&[u8]> = name.split(|&b| b == b'/').filter(|p| !p.is_empty() && *p != b".").collect();
    if parts.len() <= c.strip {
        return None;
    }
    parts.drain(..c.strip);
    let mut out = parts.join(&b'/');
    if name.ends_with(b"/") {
        out.push(b'/');
    }
    Some(out)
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
    made_dirs: HashSet<PathBuf>,
}

impl<'a> Extractor<'a> {
    fn err(&mut self, path: &Path, what: &str, e: &io::Error) {
        eprintln!("tar: {}: {}: {}", path.display(), what, io_msg(e));
        self.c.errors += 1;
    }

    /// Creates missing parent directories and refuses to write through symlinks that leave
    /// the extraction root.
    fn prepare_parent(&mut self, target: &Path) -> bool {
        let Some(parent) = target.parent() else { return true };
        if !parent.as_os_str().is_empty() && !self.made_dirs.contains(parent) {
            if let Err(e) = fs::create_dir_all(parent) {
                if !parent.is_dir() {
                    self.err(parent, "Cannot mkdir", &e);
                    return false;
                }
            }
            self.made_dirs.insert(parent.to_path_buf());
        }
        if let (Ok(real_parent), Ok(real_root)) = (fs::canonicalize(if parent.as_os_str().is_empty() { Path::new(".") } else { parent }), fs::canonicalize(&self.root)) {
            if !real_parent.starts_with(&real_root) {
                eprintln!("tar: {}: Cannot open: Not extracting through a symbolic link that leaves the destination", target.display());
                self.c.errors += 1;
                return false;
            }
        }
        true
    }

    fn extract(&mut self, h: &Header, name: &[u8], r: &mut dyn Read) -> io::Result<()> {
        let rel = PathBuf::from(OsStr::from_bytes(name));
        let target = self.root.join(&rel);
        let is_data = matches!(h.typeflag, b'0' | 0 | b'7');
        if self.c.to_stdout {
            if is_data {
                let mut left = h.size;
                let mut buf = vec![0u8; 1 << 16];
                let mut so = io::stdout().lock();
                while left > 0 {
                    let want = (buf.len() as u64).min(left) as usize;
                    let n = r.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Unexpected EOF in archive"));
                    }
                    so.write_all(&buf[..n])?;
                    left -= n as u64;
                }
                skip(r, (BLOCK as u64 - h.size % BLOCK as u64) % BLOCK as u64)?;
            }
            return Ok(());
        }
        let skip_body = |r: &mut dyn Read| -> io::Result<()> {
            if is_data || h.size > 0 && !matches!(h.typeflag, b'1' | b'2' | b'5') {
                skip(r, (h.size + BLOCK as u64 - 1) / BLOCK as u64 * BLOCK as u64)
            } else {
                Ok(())
            }
        };
        if !self.prepare_parent(&target) {
            return skip_body(r);
        }
        let exists = fs::symlink_metadata(&target).is_ok();
        if exists && self.c.keep_old && h.typeflag != b'5' {
            eprintln!("tar: {}: Cannot open: File exists", target.display());
            self.c.errors += 1;
            return skip_body(r);
        }
        let mode = if self.c.preserve || self.is_root { h.mode & 0o7777 } else { h.mode & 0o777 & !self.umask };
        match h.typeflag {
            b'5' => {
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
                self.made_dirs.insert(target.clone());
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
                let mut left = h.size;
                let mut buf = vec![0u8; 1 << 16];
                let mut werr = None;
                while left > 0 {
                    let want = (buf.len() as u64).min(left) as usize;
                    let n = r.read(&mut buf[..want])?;
                    if n == 0 {
                        return Err(io::Error::new(io::ErrorKind::UnexpectedEof, "Unexpected EOF in archive"));
                    }
                    if werr.is_none() {
                        if let Err(e) = f.write_all(&buf[..n]) {
                            werr = Some(e);
                        }
                    }
                    left -= n as u64;
                }
                skip(r, (BLOCK as u64 - h.size % BLOCK as u64) % BLOCK as u64)?;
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

fn do_read(c: &mut Cfg, extract: bool) {
    let mut src = open_source(c.file.as_deref(), c.comp.unwrap_or(Comp::None));
    let root = c.dirs.last().cloned().unwrap_or_else(|| PathBuf::from("."));
    if extract {
        if let Some(d) = c.dirs.last() {
            let _ = d;
        }
    }
    let mut ex = Extractor { is_root: unsafe { libc::geteuid() } == 0, umask: umask(), root, c, dir_fixups: Vec::new(), made_dirs: HashSet::new() };
    let mut ids = Ids { users: None, groups: None };
    let mut seen: HashSet<usize> = HashSet::new();
    let mut global: Vec<(String, Vec<u8>)> = Vec::new();
    let mut long_name: Option<Vec<u8>> = None;
    let mut long_link: Option<Vec<u8>> = None;
    let mut pax: Vec<(String, Vec<u8>)> = Vec::new();
    let mut zero_blocks = 0;
    let mut ugswidth = 19usize;
    let mut stdout = BufWriter::new(io::stdout());
    let mut block = [0u8; BLOCK];
    let mut total_bytes = 0u64;
    let mut first = true;
    loop {
        match read_block(&mut *src, &mut block) {
            Ok(true) => {}
            Ok(false) => break,
            Err(e) => {
                eprintln!("tar: {}", io_msg(&e));
                ex.c.errors += 1;
                break;
            }
        }
        total_bytes += BLOCK as u64;
        if block.iter().all(|&b| b == 0) {
            zero_blocks += 1;
            if zero_blocks >= 2 {
                break;
            }
            continue;
        }
        zero_blocks = 0;
        let mut h = match parse_header(&block) {
            Ok(h) => h,
            Err(e) => {
                if first {
                    eprintln!("tar: {}", io_msg(&e));
                    eprintln!("tar: Error is not recoverable: exiting now");
                } else {
                    eprintln!("tar: Skipping to next header");
                    eprintln!("tar: Exiting with failure status due to previous errors");
                }
                std::process::exit(2);
            }
        };
        first = false;
        match h.typeflag {
            b'L' | b'K' | b'x' | b'g' => {
                let data = match read_data(&mut *src, h.size) {
                    Ok(d) => d,
                    Err(e) => fatal(&io_msg(&e)),
                };
                match h.typeflag {
                    b'L' => long_name = Some(cstr(&data).to_vec()),
                    b'K' => long_link = Some(cstr(&data).to_vec()),
                    b'x' => pax = parse_pax(&data),
                    _ => global = parse_pax(&data),
                }
                continue;
            }
            _ => {}
        }
        // apply long names and pax overrides
        if let Some(n) = long_name.take() {
            h.name = n;
        }
        if let Some(l) = long_link.take() {
            h.link = l;
        }
        for (k, v) in global.iter().chain(pax.iter()) {
            let s = String::from_utf8_lossy(v).into_owned();
            match k.as_str() {
                "path" => h.name = v.clone(),
                "linkpath" => h.link = v.clone(),
                "size" => h.size = s.parse().unwrap_or(h.size),
                "mtime" => h.mtime = s.split('.').next().and_then(|x| x.parse().ok()).unwrap_or(h.mtime),
                "uid" => h.uid = s.parse().unwrap_or(h.uid),
                "gid" => h.gid = s.parse().unwrap_or(h.gid),
                "uname" => h.uname = s,
                "gname" => h.gname = s,
                _ => {}
            }
        }
        pax.clear();
        let data_follows = !matches!(h.typeflag, b'1' | b'2' | b'3' | b'4' | b'5' | b'6');
        let body_blocks = if data_follows { (h.size + BLOCK as u64 - 1) / BLOCK as u64 * BLOCK as u64 } else { 0 };
        total_bytes += body_blocks;

        let selected = wanted(ex.c, &h.name, &mut seen);
        if !selected {
            if let Err(e) = skip(&mut *src, body_blocks) {
                eprintln!("tar: {}", io_msg(&e));
                ex.c.errors += 1;
                break;
            }
            continue;
        }
        if !extract {
            // list
            if ex.c.verbose > 0 {
                let user = if h.uname.is_empty() || ex.c.numeric_owner { h.uid.to_string() } else { h.uname.clone() };
                let group = if h.gname.is_empty() || ex.c.numeric_owner { h.gid.to_string() } else { h.gname.clone() };
                let _ = &mut ids;
                let ug = format!("{}/{}", user, group);
                let size = if matches!(h.typeflag, b'3' | b'4') { format!("{},{}", h.devmajor, h.devminor) } else { h.size.to_string() };
                let w = ugswidth.max(ug.len() + 1 + size.len());
                ugswidth = w;
                let pad = w - ug.len() - size.len();
                let mut line = format!("{} {}{}{} {} ", mode_string(&h, false), ug, " ".repeat(pad), size, strftime("%Y-%m-%d %H:%M", h.mtime));
                line.push_str(&lossy(&h.name));
                match h.typeflag {
                    b'2' => line.push_str(&format!(" -> {}", lossy(&h.link))),
                    b'1' => line.push_str(&format!(" link to {}", lossy(&h.link))),
                    _ => {}
                }
                let _ = writeln!(stdout, "{}", line);
            } else {
                let _ = stdout.write_all(&h.name);
                let _ = stdout.write_all(b"\n");
            }
            if let Err(e) = skip(&mut *src, body_blocks) {
                eprintln!("tar: {}", io_msg(&e));
                ex.c.errors += 1;
                break;
            }
            continue;
        }
        // extract: sanitize the name
        let mut name = h.name.clone();
        if !ex.c.absolute {
            let had_slash = name.first() == Some(&b'/');
            while name.first() == Some(&b'/') {
                name.remove(0);
            }
            if had_slash {
                eprintln!("tar: Removing leading `/' from member names");
            }
        }
        let Some(name) = strip_name(ex.c, &name) else {
            let _ = skip(&mut *src, body_blocks);
            continue;
        };
        if name.split(|&b| b == b'/').any(|p| p == b"..") && !ex.c.absolute {
            eprintln!("tar: {}: Member name contains '..'", lossy(&name));
            ex.c.errors += 1;
            let _ = skip(&mut *src, body_blocks);
            continue;
        }
        if ex.c.verbose > 0 {
            let _ = stdout.flush();
            let line = lossy(&h.name);
            if ex.c.to_stdout {
                eprintln!("{}", line);
            } else {
                println!("{}", line);
            }
        }
        if let Err(e) = ex.extract(&h, &name, &mut *src) {
            eprintln!("tar: {}", io_msg(&e));
            ex.c.errors += 1;
            break;
        }
    }
    // apply directory permissions and times, deepest first
    let fix = std::mem::take(&mut ex.dir_fixups);
    let owner = ex.c.same_owner.unwrap_or(ex.is_root);
    for (path, mode, mtime, uid, gid) in fix.into_iter().rev() {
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
    let mut missing = false;
    let names: Vec<(Option<PathBuf>, String)> = ex.c.names.clone();
    for (idx, (_, n)) in names.iter().enumerate() {
        if !seen.contains(&idx) {
            eprintln!("tar: {}: Not found in archive", n);
            missing = true;
        }
    }
    if missing {
        ex.c.errors += 1;
    }
    if ex.c.totals && !extract {
        eprintln!("Total bytes read: {} ({})", total_bytes, human(total_bytes));
    }
}

pub fn main() {
    // behave like C tools when the reader of our output goes away (e.g. `| head`)
    unsafe {
        libc::signal(libc::SIGPIPE, libc::SIG_DFL);
    }
    let mut c = parse_args();
    match c.mode {
        Some('c') => do_create(&mut c),
        Some('x') => do_read(&mut c, true),
        Some('t') => do_read(&mut c, false),
        _ => unreachable!(),
    }
    if c.errors > 0 {
        eprintln!("tar: Exiting with failure status due to previous errors");
        std::process::exit(2);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn roundtrip(data: &[u8]) {
        let mut w = GzWriter::new(Vec::new());
        w.write_all(data).unwrap();
        let gz = w.finish().unwrap();
        let mut out = Vec::new();
        GzReader::new(BufReader::new(&gz[..])).read_to_end(&mut out).unwrap();
        assert_eq!(out, data);
    }

    #[test]
    fn gzip_roundtrip() {
        roundtrip(b"");
        roundtrip(b"a");
        roundtrip(b"hello hello hello hello hello world");
        let big: Vec<u8> = (0..1_000_000u32).map(|i| ((i * 7) ^ (i >> 5)) as u8).collect();
        roundtrip(&big);
        let rep: Vec<u8> = b"abcdefghij".iter().cycle().take(700_000).copied().collect();
        roundtrip(&rep);
    }

    #[test]
    fn crc() {
        assert_eq!(crc32_update(0, b"123456789"), 0xCBF4_3926);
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
