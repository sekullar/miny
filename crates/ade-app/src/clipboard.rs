//! Local clipboard provider (text + Win32 image formats `PNG`/`CF_DIBV5`/`CF_DIB`),
//! pure-Rust PNG encoder (zero extra dependencies), local paste-file storage, and 7-day cleanup.
//!
//! Privacy: pasted images are stored ONLY locally under `%LOCALAPPDATA%\Miny\paste\` and are
//! never transmitted anywhere by Miny itself.

use std::{
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use ade_sessions::AgentKind as ProcessAgent;

/// Maximum allowed saved/encoded PNG image size (20 MB).
pub const MAX_CLIPBOARD_IMAGE_BYTES: usize = 20 * 1024 * 1024;
/// Maximum allowed raw uncompressed DIB buffer read from Win32 clipboard before PNG compression
/// (64 MB covers 4K 32-bit screenshots ~33 MB, which compress well below 20 MB PNG).
pub const MAX_RAW_DIB_BYTES: usize = 64 * 1024 * 1024;
/// Retention window for `%LOCALAPPDATA%\Miny\paste\` files (7 days).
pub const PASTE_RETENTION_SECS: u64 = 7 * 24 * 3600;

static PASTE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Decoded clipboard payload ready for routing into Picker, Ministür, or Code terminal.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClipboardContent {
    Text(String),
    Image(ClipboardImage),
    TooLarge { bytes: usize },
    UnsupportedImageFormat { bpp: u16 },
    ClipboardBusy,
    Empty,
}

/// Reason why a `CF_DIB` / `CF_DIBV5` buffer could not be decoded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum DibDecodeError {
    Invalid,
    TooLarge { bytes: usize },
    UnsupportedBpp(u16),
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ClipboardImage {
    pub png_bytes: Vec<u8>,
    pub width: u32,
    pub height: u32,
}

/// Pluggable clipboard abstraction so unit tests use a fake provider without touching the OS clipboard.
pub trait ClipboardProvider: Send + Sync {
    fn read(&self) -> ClipboardContent;
    fn write_text(&self, text: &str);
}

/// Default local paste directory (`%LOCALAPPDATA%\Miny\paste`).
pub fn default_paste_dir() -> PathBuf {
    if let Some(local) = std::env::var_os("LOCALAPPDATA") {
        PathBuf::from(local).join("Miny").join("paste")
    } else {
        std::env::temp_dir().join("Miny").join("paste")
    }
}

/// Save a clipboard image as a local PNG file inside `paste_dir`, enforcing `MAX_CLIPBOARD_IMAGE_BYTES`.
pub fn save_pasted_image(paste_dir: &Path, img: &ClipboardImage) -> Result<PathBuf, String> {
    if img.png_bytes.is_empty() {
        return Err("Boş görüntü verisi".into());
    }
    if img.png_bytes.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err(format!(
            "Görüntü çok büyük ({:.1} MB; en fazla 20 MB)",
            img.png_bytes.len() as f64 / (1024.0 * 1024.0)
        ));
    }
    std::fs::create_dir_all(paste_dir)
        .map_err(|e| format!("paste klasörü oluşturulamadı: {e}"))?;
    let ms = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_millis())
        .unwrap_or(0);
    let seq = PASTE_SEQ.fetch_add(1, Ordering::Relaxed);
    let path = paste_dir.join(format!("paste-{ms}-{seq}.png"));
    std::fs::write(&path, &img.png_bytes)
        .map_err(|e| format!("görüntü dosyası yazılamadı: {e}"))?;
    Ok(path)
}

/// Delete files inside `paste_dir` whose modification time is older than `max_age`.
/// Returns the number of removed files; never touches files outside `paste_dir`.
pub fn cleanup_old_paste_files(paste_dir: &Path, max_age: Duration) -> usize {
    cleanup_old_paste_files_at(paste_dir, max_age, SystemTime::now())
}

pub fn cleanup_old_paste_files_at(paste_dir: &Path, max_age: Duration, now: SystemTime) -> usize {
    let Ok(entries) = std::fs::read_dir(paste_dir) else {
        return 0;
    };
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_file() {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let Ok(modified) = meta.modified() else {
            continue;
        };
        if let Ok(age) = now.duration_since(modified)
            && age >= max_age
            && std::fs::remove_file(&path).is_ok()
        {
            removed += 1;
        }
    }
    removed
}

/// True when `path` has a common raster image file extension.
pub fn is_image_file_path(path: &Path) -> bool {
    let Some(ext) = path.extension().and_then(|e| e.to_str()) else {
        return false;
    };
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "png" | "jpg" | "jpeg" | "webp" | "gif" | "bmp"
    )
}

/// Format a local file/image path for injection into the active CLI session's input line.
///
/// - **Claude Code:** `@<path>` (or `@"<path>"` when path contains whitespace) — Claude's native
///   file/image mention syntax.
/// - **Codex / agy / Shell:** plain path (quoted `"<path>"` when containing whitespace).
pub fn format_path_for_agent(agent: ProcessAgent, path: &Path) -> String {
    let raw = path.to_string_lossy();
    let needs_quotes = raw.chars().any(char::is_whitespace);
    match agent {
        ProcessAgent::Claude => {
            if needs_quotes {
                format!("@\"{raw}\"")
            } else {
                format!("@{raw}")
            }
        }
        ProcessAgent::Codex | ProcessAgent::Agy | ProcessAgent::Shell => {
            if needs_quotes {
                format!("\"{raw}\"")
            } else {
                raw.into_owned()
            }
        }
    }
}

/// Validate a PNG header and extract `(width, height)` from its `IHDR` chunk.
pub fn parse_png_dimensions(bytes: &[u8]) -> Option<(u32, u32)> {
    const SIG: [u8; 8] = [137, 80, 78, 71, 13, 10, 26, 10];
    if bytes.len() < 24 || bytes[..8] != SIG || &bytes[12..16] != b"IHDR" {
        return None;
    }
    let w = u32::from_be_bytes([bytes[16], bytes[17], bytes[18], bytes[19]]);
    let h = u32::from_be_bytes([bytes[20], bytes[21], bytes[22], bytes[23]]);
    if w == 0 || h == 0 {
        return None;
    }
    Some((w, h))
}

/// Decode a Windows `CF_DIB` / `CF_DIBV5` buffer (24-bit BGR or 32-bit BGRA, `BI_RGB` or
/// `BI_BITFIELDS`, bottom-up or top-down) into tightly packed RGBA8888 bytes.
#[cfg(test)]
pub fn decode_dib_to_rgba(dib: &[u8]) -> Option<(u32, u32, Vec<u8>)> {
    decode_dib_to_rgba_checked(dib).ok()
}

/// Checked `CF_DIB` / `CF_DIBV5` decoder that distinguishes unsupported bit depths (e.g. 4/8/16 bpp)
/// and oversized buffers from malformed data so the UI can show an informative toast.
pub fn decode_dib_to_rgba_checked(dib: &[u8]) -> Result<(u32, u32, Vec<u8>), DibDecodeError> {
    if dib.len() < 40 {
        return Err(DibDecodeError::Invalid);
    }
    let header_size = u32::from_le_bytes([dib[0], dib[1], dib[2], dib[3]]) as usize;
    if header_size < 40 || header_size > dib.len() {
        return Err(DibDecodeError::Invalid);
    }
    let width_i32 = i32::from_le_bytes([dib[4], dib[5], dib[6], dib[7]]);
    let height_i32 = i32::from_le_bytes([dib[8], dib[9], dib[10], dib[11]]);
    let planes = u16::from_le_bytes([dib[12], dib[13]]);
    let bpp = u16::from_le_bytes([dib[14], dib[15]]);
    let compression = u32::from_le_bytes([dib[16], dib[17], dib[18], dib[19]]);
    let clr_used = u32::from_le_bytes([dib[32], dib[33], dib[34], dib[35]]) as usize;

    if planes != 1 || width_i32 <= 0 || height_i32 == 0 {
        return Err(DibDecodeError::Invalid);
    }
    if bpp != 24 && bpp != 32 {
        return Err(DibDecodeError::UnsupportedBpp(bpp));
    }
    let width = width_i32 as u32;
    let top_down = height_i32 < 0;
    let height = height_i32.unsigned_abs();
    if width > 16_384 || height > 16_384 {
        return Err(DibDecodeError::Invalid);
    }
    let rgba_bytes = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or(DibDecodeError::Invalid)?;
    if rgba_bytes > MAX_RAW_DIB_BYTES {
        return Err(DibDecodeError::TooLarge { bytes: rgba_bytes });
    }

    const BI_RGB: u32 = 0;
    const BI_BITFIELDS: u32 = 3;
    if compression != BI_RGB && compression != BI_BITFIELDS {
        return Err(DibDecodeError::Invalid);
    }

    // For BITMAPINFOHEADER (40 bytes) with BI_BITFIELDS, 3 DWORD color masks follow the header.
    let masks_extra = if header_size == 40 && compression == BI_BITFIELDS {
        12
    } else {
        0
    };
    let palette_bytes = clr_used.saturating_mul(4);
    let pixel_offset = header_size
        .checked_add(masks_extra)
        .and_then(|n| n.checked_add(palette_bytes))
        .ok_or(DibDecodeError::Invalid)?;
    if pixel_offset >= dib.len() {
        return Err(DibDecodeError::Invalid);
    }

    let stride = ((width as usize) * (bpp as usize)).div_ceil(32) * 4;
    let needed = stride
        .checked_mul(height as usize)
        .ok_or(DibDecodeError::Invalid)?;
    if dib.len().saturating_sub(pixel_offset) < needed {
        return Err(DibDecodeError::Invalid);
    }

    let pixels = &dib[pixel_offset..];
    let mut rgba = vec![0u8; rgba_bytes];
    let mut any_nonzero_alpha = false;

    for y in 0..(height as usize) {
        let src_y = if top_down {
            y
        } else {
            (height as usize) - 1 - y
        };
        let src_row = &pixels[src_y * stride..src_y * stride + stride];
        let dst_row = &mut rgba[y * (width as usize) * 4..(y + 1) * (width as usize) * 4];
        if bpp == 32 {
            for x in 0..(width as usize) {
                let b = src_row[x * 4];
                let g = src_row[x * 4 + 1];
                let r = src_row[x * 4 + 2];
                let a = src_row[x * 4 + 3];
                if a != 0 {
                    any_nonzero_alpha = true;
                }
                dst_row[x * 4] = r;
                dst_row[x * 4 + 1] = g;
                dst_row[x * 4 + 2] = b;
                dst_row[x * 4 + 3] = a;
            }
        } else {
            for x in 0..(width as usize) {
                dst_row[x * 4] = src_row[x * 3 + 2];
                dst_row[x * 4 + 1] = src_row[x * 3 + 1];
                dst_row[x * 4 + 2] = src_row[x * 3];
                dst_row[x * 4 + 3] = 255;
            }
            any_nonzero_alpha = true;
        }
    }

    // Many Windows apps (GDI/Snipping) leave alpha=0 across all pixels of a 32bpp DIB -> force opaque.
    if bpp == 32 && !any_nonzero_alpha {
        for px in rgba.as_chunks_mut::<4>().0 {
            px[3] = 255;
        }
    }

    Ok((width, height, rgba))
}

/// Encode RGBA8888 pixels into a valid compressed PNG byte stream using PNG Sub scanline
/// filtering + RFC 1951 fixed-Huffman LZ77 DEFLATE (falling back to stored blocks only if
/// incompressible). 100% pure Rust standard library, zero extra crate dependencies.
pub fn encode_rgba_to_png(width: u32, height: u32, rgba: &[u8]) -> Result<Vec<u8>, String> {
    let expected = (width as usize)
        .checked_mul(height as usize)
        .and_then(|n| n.checked_mul(4))
        .ok_or_else(|| "Görüntü boyut taşması".to_owned())?;
    if width == 0 || height == 0 || rgba.len() != expected {
        return Err("Geçersiz RGBA görüntü tamponu".into());
    }

    let row_bytes = (width as usize) * 4;
    let raw_len = (row_bytes + 1) * (height as usize);
    let mut raw = Vec::with_capacity(raw_len);
    for row in rgba.chunks_exact(row_bytes) {
        // Filter type 1 (Sub): predicts each byte from the corresponding byte 4 bytes left (bpp=4).
        // Turns flat UI backgrounds and horizontal runs into zero bytes for high LZ77 compression.
        raw.push(1u8);
        for (i, &b) in row.iter().enumerate() {
            let left = if i >= 4 { row[i - 4] } else { 0 };
            raw.push(b.wrapping_sub(left));
        }
    }

    let compressed = deflate_fixed_lz77(&raw);
    let stored_len = raw.len() + (raw.len() / 65_535 + 1) * 5;
    let mut zlib = Vec::with_capacity(compressed.len().min(stored_len) + 6);
    zlib.push(0x78);
    if compressed.len() < stored_len {
        zlib.push(0x9C);
        zlib.extend_from_slice(&compressed);
    } else {
        zlib.push(0x01);
        let mut pos = 0usize;
        while pos < raw.len() {
            let chunk_len = (raw.len() - pos).min(65_535);
            let is_final = pos + chunk_len >= raw.len();
            zlib.push(if is_final { 0x01 } else { 0x00 });
            let len_u16 = chunk_len as u16;
            zlib.extend_from_slice(&len_u16.to_le_bytes());
            zlib.extend_from_slice(&(!len_u16).to_le_bytes());
            zlib.extend_from_slice(&raw[pos..pos + chunk_len]);
            pos += chunk_len;
        }
    }
    zlib.extend_from_slice(&adler32(&raw).to_be_bytes());

    let mut out = Vec::with_capacity(8 + 25 + 12 + zlib.len() + 12);
    out.extend_from_slice(&[137, 80, 78, 71, 13, 10, 26, 10]);

    let mut ihdr = [0u8; 13];
    ihdr[0..4].copy_from_slice(&width.to_be_bytes());
    ihdr[4..8].copy_from_slice(&height.to_be_bytes());
    ihdr[8] = 8; // bit depth
    ihdr[9] = 6; // color type RGBA
    ihdr[10] = 0; // compression
    ihdr[11] = 0; // filter
    ihdr[12] = 0; // interlace
    push_png_chunk(&mut out, b"IHDR", &ihdr);
    push_png_chunk(&mut out, b"IDAT", &zlib);
    push_png_chunk(&mut out, b"IEND", &[]);

    if out.len() > MAX_CLIPBOARD_IMAGE_BYTES {
        return Err("Kodlanan PNG 20 MB sınırını aşıyor".into());
    }
    Ok(out)
}

struct BitWriter {
    out: Vec<u8>,
    bit_buf: u64,
    bit_len: u32,
}

impl BitWriter {
    fn with_capacity(cap: usize) -> Self {
        Self {
            out: Vec::with_capacity(cap),
            bit_buf: 0,
            bit_len: 0,
        }
    }

    #[inline]
    fn write_bits(&mut self, bits: u32, count: u32) {
        self.bit_buf |= u64::from(bits) << self.bit_len;
        self.bit_len += count;
        while self.bit_len >= 8 {
            self.out.push((self.bit_buf & 0xFF) as u8);
            self.bit_buf >>= 8;
            self.bit_len -= 8;
        }
    }

    #[inline]
    fn write_huffman_msb(&mut self, code: u32, bits: u32) {
        let rev = (code.reverse_bits()) >> (32 - bits);
        self.write_bits(rev, bits);
    }

    fn finish(mut self) -> Vec<u8> {
        if self.bit_len > 0 {
            self.out.push((self.bit_buf & 0xFF) as u8);
        }
        self.out
    }
}

#[inline]
fn write_fixed_litlen(bw: &mut BitWriter, sym: u32) {
    if sym <= 143 {
        bw.write_huffman_msb(0x30 + sym, 8);
    } else if sym <= 255 {
        bw.write_huffman_msb(0x190 + (sym - 144), 9);
    } else if sym <= 279 {
        bw.write_huffman_msb(sym - 256, 7);
    } else {
        bw.write_huffman_msb(0xC0 + (sym - 280), 8);
    }
}

fn write_length_and_distance(bw: &mut BitWriter, length: usize, distance: usize) {
    const LEN_BASE: [u16; 29] = [
        3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99, 115,
        131, 163, 195, 227, 258,
    ];
    const LEN_EXTRA: [u8; 29] = [
        0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
    ];
    const DIST_BASE: [u16; 30] = [
        1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025, 1537,
        2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
    ];
    const DIST_EXTRA: [u8; 30] = [
        0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12, 12,
        13, 13,
    ];

    let l = length.clamp(3, 258) as u16;
    let l_idx = if l == 258 {
        28
    } else {
        let mut idx = 0usize;
        while idx + 1 < 28 && LEN_BASE[idx + 1] <= l {
            idx += 1;
        }
        idx
    };
    write_fixed_litlen(bw, 257 + l_idx as u32);
    let lextra = u32::from(LEN_EXTRA[l_idx]);
    if lextra > 0 {
        bw.write_bits(u32::from(l - LEN_BASE[l_idx]), lextra);
    }

    let d = distance.clamp(1, 32_768) as u16;
    let mut d_idx = 0usize;
    while d_idx + 1 < 30 && DIST_BASE[d_idx + 1] <= d {
        d_idx += 1;
    }
    bw.write_huffman_msb(d_idx as u32, 5);
    let dextra = u32::from(DIST_EXTRA[d_idx]);
    if dextra > 0 {
        bw.write_bits(u32::from(d - DIST_BASE[d_idx]), dextra);
    }
}

/// Single-block RFC 1951 fixed-Huffman LZ77 compressor (32 KiB sliding window, fast 3-byte hash).
fn deflate_fixed_lz77(data: &[u8]) -> Vec<u8> {
    const HASH_BITS: usize = 14;
    const HASH_SIZE: usize = 1 << HASH_BITS;
    const MAX_DIST: usize = 32_768;
    const MAX_LEN: usize = 258;

    let mut bw = BitWriter::with_capacity((data.len() / 2).max(64));
    // BFINAL = 1 (1 bit), BTYPE = 01 (fixed Huffman, 2 bits -> 0b01 LSB-first)
    bw.write_bits(0b011, 3);

    let mut head = vec![u32::MAX; HASH_SIZE];
    let n = data.len();
    let mut i = 0usize;

    #[inline]
    fn hash3(b0: u8, b1: u8, b2: u8) -> usize {
        let v = (u32::from(b0) << 16) | (u32::from(b1) << 8) | u32::from(b2);
        ((v.wrapping_mul(2_654_435_761)) >> (32 - HASH_BITS)) as usize
    }

    while i < n {
        if i + 3 <= n {
            // Fast RLE check (distance 1) — extremely common after PNG Sub filter on flat UI regions
            let mut best_len = 0usize;
            let mut best_dist = 0usize;
            if i > 0 && data[i] == data[i - 1] && data[i + 1] == data[i] && data[i + 2] == data[i] {
                let mut rlen = 3usize;
                let max_l = (n - i).min(MAX_LEN);
                let byte = data[i];
                while rlen < max_l && data[i + rlen] == byte {
                    rlen += 1;
                }
                best_len = rlen;
                best_dist = 1;
            }

            let h = hash3(data[i], data[i + 1], data[i + 2]);
            let prev = head[h];
            head[h] = i as u32;

            if best_len < MAX_LEN && prev != u32::MAX {
                let cand = prev as usize;
                let dist = i.saturating_sub(cand);
                if (1..=MAX_DIST).contains(&dist) {
                    let max_l = (n - i).min(MAX_LEN);
                    if max_l > best_len && data[cand] == data[i] && data[cand + 1] == data[i + 1] && data[cand + 2] == data[i + 2] {
                        let mut mlen = 3usize;
                        while mlen < max_l && data[cand + mlen] == data[i + mlen] {
                            mlen += 1;
                        }
                        if mlen > best_len {
                            best_len = mlen;
                            best_dist = dist;
                        }
                    }
                }
            }

            if best_len >= 3 {
                write_length_and_distance(&mut bw, best_len, best_dist);
                // Seed hash table for a couple interior positions on shorter matches to keep hit rate high
                let end = (i + best_len).min(n);
                if best_len <= 16 {
                    for p in (i + 1)..end.saturating_sub(2) {
                        let hp = hash3(data[p], data[p + 1], data[p + 2]);
                        head[hp] = p as u32;
                    }
                }
                i += best_len;
                continue;
            }
        }

        write_fixed_litlen(&mut bw, u32::from(data[i]));
        i += 1;
    }

    write_fixed_litlen(&mut bw, 256); // End-of-block symbol
    bw.finish()
}

fn push_png_chunk(out: &mut Vec<u8>, chunk_type: &[u8; 4], data: &[u8]) {
    out.extend_from_slice(&(data.len() as u32).to_be_bytes());
    out.extend_from_slice(chunk_type);
    out.extend_from_slice(data);
    let crc = crc32_chunk(chunk_type, data);
    out.extend_from_slice(&crc.to_be_bytes());
}

fn adler32(data: &[u8]) -> u32 {
    const MOD: u32 = 65_521;
    let mut a = 1u32;
    let mut b = 0u32;
    for &byte in data {
        a = (a + u32::from(byte)) % MOD;
        b = (b + a) % MOD;
    }
    (b << 16) | a
}

fn crc32_chunk(chunk_type: &[u8; 4], data: &[u8]) -> u32 {
    let mut crc = 0xFFFF_FFFFu32;
    for &byte in chunk_type.iter().chain(data.iter()) {
        crc ^= u32::from(byte);
        for _ in 0..8 {
            if crc & 1 != 0 {
                crc = (crc >> 1) ^ 0xEDB8_8320;
            } else {
                crc >>= 1;
            }
        }
    }
    !crc
}

pub fn encode_clipboard_text(text: &str) -> Vec<u16> {
    text.encode_utf16().chain(std::iter::once(0)).collect()
}

pub fn decode_clipboard_text(wide: &[u16]) -> Option<String> {
    let end = wide.iter().position(|&ch| ch == 0).unwrap_or(wide.len());
    String::from_utf16(&wide[..end]).ok()
}

/// Real OS Win32 clipboard provider (direct Win32 APIs, zero external dependencies).
#[cfg(windows)]
pub struct Win32ClipboardProvider;

#[cfg(windows)]
impl ClipboardProvider for Win32ClipboardProvider {
    fn read(&self) -> ClipboardContent {
        win32_impl::read_clipboard()
    }

    fn write_text(&self, text: &str) {
        win32_impl::write_text(text);
    }
}

#[cfg(windows)]
mod win32_impl {
    use super::*;
    use std::{ffi::c_void, ptr};

    const GMEM_MOVEABLE: u32 = 0x0002;
    const CF_DIB: u32 = 8;
    const CF_UNICODETEXT: u32 = 13;
    const CF_DIBV5: u32 = 17;

    #[link(name = "user32")]
    unsafe extern "system" {
        fn OpenClipboard(owner: *mut c_void) -> i32;
        fn CloseClipboard() -> i32;
        fn EmptyClipboard() -> i32;
        fn GetClipboardData(format: u32) -> *mut c_void;
        fn SetClipboardData(format: u32, memory: *mut c_void) -> *mut c_void;
        fn RegisterClipboardFormatW(name: *const u16) -> u32;
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn GlobalAlloc(flags: u32, bytes: usize) -> *mut c_void;
        fn GlobalSize(memory: *mut c_void) -> usize;
        fn GlobalLock(memory: *mut c_void) -> *mut c_void;
        fn GlobalUnlock(memory: *mut c_void) -> i32;
        fn GlobalFree(memory: *mut c_void) -> *mut c_void;
    }

    unsafe fn read_raw_format(fmt: u32, max_bytes: usize) -> Option<Result<Vec<u8>, usize>> {
        let memory = unsafe { GetClipboardData(fmt) };
        if memory.is_null() {
            return None;
        }
        let size = unsafe { GlobalSize(memory) };
        if size == 0 {
            return None;
        }
        if size > max_bytes {
            return Some(Err(size));
        }
        let ptr_src = unsafe { GlobalLock(memory) }.cast::<u8>();
        if ptr_src.is_null() {
            return None;
        }
        let bytes = unsafe { std::slice::from_raw_parts(ptr_src, size) }.to_vec();
        unsafe {
            GlobalUnlock(memory);
        }
        Some(Ok(bytes))
    }

    unsafe fn open_clipboard_with_retry() -> bool {
        for attempt in 0..5 {
            if unsafe { OpenClipboard(ptr::null_mut()) } != 0 {
                return true;
            }
            if attempt < 4 {
                std::thread::sleep(Duration::from_millis(10));
            }
        }
        false
    }

    pub fn read_clipboard() -> ClipboardContent {
        unsafe {
            if !open_clipboard_with_retry() {
                return ClipboardContent::ClipboardBusy;
            }
            // 1. Text first: preserve standard text paste behavior when clipboard holds text.
            let text_mem = GetClipboardData(CF_UNICODETEXT);
            if !text_mem.is_null() {
                let src = GlobalLock(text_mem).cast::<u16>();
                if !src.is_null() {
                    let max_len = GlobalSize(text_mem) / std::mem::size_of::<u16>();
                    let text = decode_clipboard_text(std::slice::from_raw_parts(src, max_len));
                    GlobalUnlock(text_mem);
                    if let Some(t) = text.filter(|s| !s.is_empty()) {
                        CloseClipboard();
                        return ClipboardContent::Text(t);
                    }
                }
            }

            // 2. Registered "PNG" format (Snipping Tool, browsers, Chromium/Electron apps).
            let png_name = encode_clipboard_text("PNG");
            let png_fmt = RegisterClipboardFormatW(png_name.as_ptr());
            if png_fmt != 0
                && let Some(res) = read_raw_format(png_fmt, MAX_CLIPBOARD_IMAGE_BYTES)
            {
                CloseClipboard();
                return match res {
                    Ok(bytes) => {
                        if let Some((width, height)) = parse_png_dimensions(&bytes) {
                            ClipboardContent::Image(ClipboardImage {
                                png_bytes: bytes,
                                width,
                                height,
                            })
                        } else {
                            ClipboardContent::Empty
                        }
                    }
                    Err(bytes) => ClipboardContent::TooLarge { bytes },
                };
            }

            // 3. CF_DIBV5 or CF_DIB raw bitmap -> decode RGBA & encode compressed PNG locally.
            for dib_fmt in [CF_DIBV5, CF_DIB] {
                if let Some(res) = read_raw_format(dib_fmt, MAX_RAW_DIB_BYTES) {
                    CloseClipboard();
                    return match res {
                        Ok(dib_bytes) => match decode_dib_to_rgba_checked(&dib_bytes) {
                            Ok((w, h, rgba)) => match encode_rgba_to_png(w, h, &rgba) {
                                Ok(png_bytes) => ClipboardContent::Image(ClipboardImage {
                                    png_bytes,
                                    width: w,
                                    height: h,
                                }),
                                Err(_) => ClipboardContent::TooLarge {
                                    bytes: dib_bytes.len(),
                                },
                            },
                            Err(DibDecodeError::UnsupportedBpp(bpp)) => {
                                ClipboardContent::UnsupportedImageFormat { bpp }
                            }
                            Err(DibDecodeError::TooLarge { bytes }) => {
                                ClipboardContent::TooLarge { bytes }
                            }
                            Err(DibDecodeError::Invalid) => ClipboardContent::Empty,
                        },
                        Err(bytes) => ClipboardContent::TooLarge { bytes },
                    };
                }
            }

            CloseClipboard();
            ClipboardContent::Empty
        }
    }

    pub fn write_text(text: &str) {
        let wide = encode_clipboard_text(text);
        unsafe {
            let memory = GlobalAlloc(GMEM_MOVEABLE, wide.len() * 2);
            if memory.is_null() {
                return;
            }
            let target = GlobalLock(memory).cast::<u16>();
            if target.is_null() {
                GlobalFree(memory);
                return;
            }
            ptr::copy_nonoverlapping(wide.as_ptr(), target, wide.len());
            GlobalUnlock(memory);
            if !open_clipboard_with_retry() {
                GlobalFree(memory);
                return;
            }
            if EmptyClipboard() == 0 {
                CloseClipboard();
                GlobalFree(memory);
                return;
            }
            if SetClipboardData(CF_UNICODETEXT, memory).is_null() {
                GlobalFree(memory);
            }
            CloseClipboard();
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    /// Pure in-memory fake clipboard provider (NEVER touches the real OS clipboard).
    pub struct FakeClipboard {
        content: Mutex<ClipboardContent>,
        written: Mutex<Vec<String>>,
    }

    impl FakeClipboard {
        pub fn with(content: ClipboardContent) -> Self {
            Self {
                content: Mutex::new(content),
                written: Mutex::new(Vec::new()),
            }
        }
    }

    impl ClipboardProvider for FakeClipboard {
        fn read(&self) -> ClipboardContent {
            self.content.lock().unwrap().clone()
        }

        fn write_text(&self, text: &str) {
            self.written.lock().unwrap().push(text.to_owned());
        }
    }

    #[test]
    fn dib_decode_and_png_encode_roundtrip_header_and_fake_clipboard_states() {
        // Build a synthetic 2x2 32-bit BGRA bottom-up CF_DIB buffer
        let mut dib = vec![0u8; 40 + 2 * 2 * 4];
        dib[0..4].copy_from_slice(&40u32.to_le_bytes()); // biSize
        dib[4..8].copy_from_slice(&2i32.to_le_bytes()); // biWidth = 2
        dib[8..12].copy_from_slice(&2i32.to_le_bytes()); // biHeight = 2 (bottom-up)
        dib[12..14].copy_from_slice(&1u16.to_le_bytes()); // biPlanes
        dib[14..16].copy_from_slice(&32u16.to_le_bytes()); // biBitCount = 32
        // Bottom row (y=1 in output): pure blue (B=255,G=0,R=0,A=255)
        dib[40..44].copy_from_slice(&[255, 0, 0, 255]);
        dib[44..48].copy_from_slice(&[0, 255, 0, 255]);
        // Top row (y=0 in output): pure red (B=0,G=0,R=255,A=255)
        dib[48..52].copy_from_slice(&[0, 0, 255, 255]);
        dib[52..56].copy_from_slice(&[255, 255, 255, 255]);

        let (w, h, rgba) = decode_dib_to_rgba(&dib).expect("decode 2x2 dib");
        assert_eq!((w, h), (2, 2));
        // Top-left pixel (y=0, x=0) must be RGBA red (255, 0, 0, 255)
        assert_eq!(&rgba[0..4], &[255, 0, 0, 255]);
        // Bottom-left pixel (y=1, x=0) must be RGBA blue (0, 0, 255, 255)
        assert_eq!(&rgba[8..12], &[0, 0, 255, 255]);

        let png = encode_rgba_to_png(w, h, &rgba).expect("encode valid png");
        assert_eq!(parse_png_dimensions(&png), Some((2, 2)));

        // Verify FakeClipboard provider across text / image / empty / too-large states
        let fake_text = FakeClipboard::with(ClipboardContent::Text("hello".into()));
        assert_eq!(fake_text.read(), ClipboardContent::Text("hello".into()));
        let fake_empty = FakeClipboard::with(ClipboardContent::Empty);
        assert_eq!(fake_empty.read(), ClipboardContent::Empty);
        let fake_big = FakeClipboard::with(ClipboardContent::TooLarge {
            bytes: MAX_CLIPBOARD_IMAGE_BYTES + 1,
        });
        assert!(matches!(fake_big.read(), ClipboardContent::TooLarge { .. }));
        let fake_img = FakeClipboard::with(ClipboardContent::Image(ClipboardImage {
            png_bytes: png.clone(),
            width: 2,
            height: 2,
        }));
        assert!(matches!(fake_img.read(), ClipboardContent::Image(_)));
    }

    #[test]
    fn save_pasted_image_enforces_size_limit_and_cleanup_removes_stale_files() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let dir = std::env::temp_dir().join(format!("miny-paste-test-{unique}"));

        let png = encode_rgba_to_png(2, 2, &[255u8; 16]).unwrap();
        let saved = save_pasted_image(
            &dir,
            &ClipboardImage {
                png_bytes: png,
                width: 2,
                height: 2,
            },
        )
        .expect("save valid png");
        assert!(saved.exists());
        assert_eq!(
            parse_png_dimensions(&std::fs::read(&saved).unwrap()),
            Some((2, 2))
        );

        // Oversized payload must be rejected cleanly
        let huge = ClipboardImage {
            png_bytes: vec![0u8; MAX_CLIPBOARD_IMAGE_BYTES + 1],
            width: 1,
            height: 1,
        };
        assert!(save_pasted_image(&dir, &huge).is_err());

        // Cleanup with future clock (8 days later) deletes the old paste file
        let future = SystemTime::now() + Duration::from_secs(8 * 24 * 3600);
        let removed = cleanup_old_paste_files_at(
            &dir,
            Duration::from_secs(PASTE_RETENTION_SECS),
            future,
        );
        assert_eq!(removed, 1);
        assert!(!saved.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn agent_path_formatting_uses_at_mention_for_claude_and_quotes_spaces() {
        let simple = Path::new(r"C:\Users\dev\paste-1.png");
        let spaced = Path::new(r"C:\Users\my user\paste 1.png");
        assert_eq!(
            format_path_for_agent(ProcessAgent::Claude, simple),
            r"@C:\Users\dev\paste-1.png"
        );
        assert_eq!(
            format_path_for_agent(ProcessAgent::Claude, spaced),
            "@\"C:\\Users\\my user\\paste 1.png\""
        );
        assert_eq!(
            format_path_for_agent(ProcessAgent::Codex, simple),
            r"C:\Users\dev\paste-1.png"
        );
        assert_eq!(
            format_path_for_agent(ProcessAgent::Codex, spaced),
            "\"C:\\Users\\my user\\paste 1.png\""
        );
        assert_eq!(
            format_path_for_agent(ProcessAgent::Agy, spaced),
            "\"C:\\Users\\my user\\paste 1.png\""
        );
    }

    fn inflate_fixed_or_stored_png_idat(png: &[u8]) -> (u32, u32, Vec<u8>) {
        let (w, h) = parse_png_dimensions(png).expect("valid PNG header");
        // Locate IDAT chunk
        let mut off = 8usize;
        let mut zlib = Vec::new();
        while off + 12 <= png.len() {
            let len = u32::from_be_bytes([png[off], png[off + 1], png[off + 2], png[off + 3]]) as usize;
            let ctype = &png[off + 4..off + 8];
            let data = &png[off + 8..off + 8 + len];
            if ctype == b"IDAT" {
                zlib.extend_from_slice(data);
            }
            off += 12 + len;
        }
        assert!(zlib.len() >= 6, "IDAT zlib stream too short");
        assert_eq!(zlib[0], 0x78);
        assert_eq!(((u16::from(zlib[0]) << 8) | u16::from(zlib[1])) % 31, 0);
        let body = &zlib[2..zlib.len() - 4];
        let expected_adler = u32::from_be_bytes([
            zlib[zlib.len() - 4],
            zlib[zlib.len() - 3],
            zlib[zlib.len() - 2],
            zlib[zlib.len() - 1],
        ]);

        // Minimal RFC 1951 reader for BTYPE=00 (stored) and BTYPE=01 (fixed Huffman)
        struct BitReader<'a> {
            buf: &'a [u8],
            bit_pos: usize,
        }
        impl<'a> BitReader<'a> {
            fn read_bits(&mut self, n: usize) -> u32 {
                let mut v = 0u32;
                for i in 0..n {
                    let byte = self.buf[self.bit_pos / 8];
                    let bit = (byte >> (self.bit_pos % 8)) & 1;
                    v |= u32::from(bit) << i;
                    self.bit_pos += 1;
                }
                v
            }
            fn read_huffman_fixed(&mut self) -> u32 {
                let mut code = 0u32;
                for len in 1..=9 {
                    code = (code << 1) | self.read_bits(1);
                    if len == 7 && code <= 0x17 {
                        return 256 + code;
                    }
                    if len == 8 {
                        if (0x30..=0xBF).contains(&code) {
                            return code - 0x30;
                        }
                        if (0xC0..=0xC7).contains(&code) {
                            return 280 + (code - 0xC0);
                        }
                    }
                    if len == 9 && (0x190..=0x1FF).contains(&code) {
                        return 144 + (code - 0x190);
                    }
                }
                panic!("invalid fixed Huffman code");
            }
            fn read_dist_fixed(&mut self) -> u32 {
                let mut code = 0u32;
                for _ in 0..5 {
                    code = (code << 1) | self.read_bits(1);
                }
                code
            }
        }

        const LEN_BASE: [u16; 29] = [
            3, 4, 5, 6, 7, 8, 9, 10, 11, 13, 15, 17, 19, 23, 27, 31, 35, 43, 51, 59, 67, 83, 99,
            115, 131, 163, 195, 227, 258,
        ];
        const LEN_EXTRA: [usize; 29] = [
            0, 0, 0, 0, 0, 0, 0, 0, 1, 1, 1, 1, 2, 2, 2, 2, 3, 3, 3, 3, 4, 4, 4, 4, 5, 5, 5, 5, 0,
        ];
        const DIST_BASE: [u16; 30] = [
            1, 2, 3, 4, 5, 7, 9, 13, 17, 25, 33, 49, 65, 97, 129, 193, 257, 385, 513, 769, 1025,
            1537, 2049, 3073, 4097, 6145, 8193, 12289, 16385, 24577,
        ];
        const DIST_EXTRA: [usize; 30] = [
            0, 0, 0, 0, 1, 1, 2, 2, 3, 3, 4, 4, 5, 5, 6, 6, 7, 7, 8, 8, 9, 9, 10, 10, 11, 11, 12,
            12, 13, 13,
        ];

        let mut br = BitReader { buf: body, bit_pos: 0 };
        let mut raw = Vec::new();
        loop {
            let bfinal = br.read_bits(1);
            let btype = br.read_bits(2);
            if btype == 0 {
                let rem = br.bit_pos % 8;
                if rem != 0 {
                    br.bit_pos += 8 - rem;
                }
                let idx = br.bit_pos / 8;
                let len = u16::from_le_bytes([body[idx], body[idx + 1]]) as usize;
                let nlen = u16::from_le_bytes([body[idx + 2], body[idx + 3]]);
                assert_eq!(len as u16, !nlen);
                raw.extend_from_slice(&body[idx + 4..idx + 4 + len]);
                br.bit_pos = (idx + 4 + len) * 8;
            } else if btype == 1 {
                loop {
                    let sym = br.read_huffman_fixed();
                    if sym < 256 {
                        raw.push(sym as u8);
                    } else if sym == 256 {
                        break;
                    } else {
                        let l_idx = (sym - 257) as usize;
                        let length = usize::from(LEN_BASE[l_idx])
                            + br.read_bits(LEN_EXTRA[l_idx]) as usize;
                        let d_idx = br.read_dist_fixed() as usize;
                        let dist = usize::from(DIST_BASE[d_idx])
                            + br.read_bits(DIST_EXTRA[d_idx]) as usize;
                        for _ in 0..length {
                            let b = raw[raw.len() - dist];
                            raw.push(b);
                        }
                    }
                }
            } else {
                panic!("unexpected btype {btype}");
            }
            if bfinal == 1 {
                break;
            }
        }
        assert_eq!(adler32(&raw), expected_adler, "Adler-32 mismatch");

        // Unfilter PNG scanlines (filter 0 or 1 Sub)
        let row_bytes = (w as usize) * 4;
        let mut rgba = Vec::with_capacity(row_bytes * (h as usize));
        for y in 0..(h as usize) {
            let start = y * (row_bytes + 1);
            let filter = raw[start];
            let row = &raw[start + 1..start + 1 + row_bytes];
            let mut decoded = vec![0u8; row_bytes];
            match filter {
                0 => decoded.copy_from_slice(row),
                1 => {
                    for i in 0..row_bytes {
                        let left = if i >= 4 { decoded[i - 4] } else { 0 };
                        decoded[i] = row[i].wrapping_add(left);
                    }
                }
                other => panic!("unexpected PNG filter {other}"),
            }
            rgba.extend_from_slice(&decoded);
        }
        (w, h, rgba)
    }

    #[test]
    fn png_encoder_compresses_ui_screenshot_and_roundtrips_pixel_exact() {
        let w = 640u32;
        let h = 360u32;
        let raw_rgba_len = (w * h * 4) as usize;
        let mut rgba = vec![0u8; raw_rgba_len];
        // Synthetic UI screenshot: solid dark background, accent header bar, horizontal text stripes
        for y in 0..h as usize {
            for x in 0..w as usize {
                let off = (y * w as usize + x) * 4;
                let (r, g, b) = if y < 32 {
                    (20, 42, 38)
                } else if y % 18 == 0 && (40..500).contains(&x) && x % 7 != 0 {
                    (220, 232, 228)
                } else {
                    (15, 22, 20)
                };
                rgba[off] = r;
                rgba[off + 1] = g;
                rgba[off + 2] = b;
                rgba[off + 3] = 255;
            }
        }

        let png = encode_rgba_to_png(w, h, &rgba).expect("encode compressed png");
        assert!(
            png.len() < raw_rgba_len / 10,
            "expected >10x PNG compression on UI screenshot, got {} vs {} raw bytes",
            png.len(),
            raw_rgba_len
        );
        let (dw, dh, decoded) = inflate_fixed_or_stored_png_idat(&png);
        assert_eq!((dw, dh), (w, h));
        assert_eq!(decoded, rgba, "compressed PNG must decode pixel-for-pixel identically");
    }

    #[test]
    fn dib_decoder_reports_unsupported_bpp_instead_of_silent_empty() {
        for bpp in [4u16, 8u16, 16u16] {
            let mut dib = vec![0u8; 64];
            dib[0..4].copy_from_slice(&40u32.to_le_bytes());
            dib[4..8].copy_from_slice(&4i32.to_le_bytes());
            dib[8..12].copy_from_slice(&4i32.to_le_bytes());
            dib[12..14].copy_from_slice(&1u16.to_le_bytes());
            dib[14..16].copy_from_slice(&bpp.to_le_bytes());
            assert_eq!(
                decode_dib_to_rgba_checked(&dib),
                Err(DibDecodeError::UnsupportedBpp(bpp))
            );
        }
    }
}
