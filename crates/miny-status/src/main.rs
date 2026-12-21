//! Minimal zero-dependency statusLine helper for Miny.
//!
//! Reads Claude Code statusLine JSON from stdin, performs a strict streaming
//! allowlist projection (never allocating or writing raw stdin, session IDs,
//! paths, or free-form text), and writes the projected JSON atomically
//! (temp file + rename) inside `%LOCALAPPDATA%\Miny\status\<session>.json`.

use std::{
    env,
    ffi::OsStr,
    fs::{self, File},
    io::{self, Read, Write},
    path::{Component, Path, PathBuf},
    process::ExitCode,
    sync::atomic::{AtomicU64, Ordering},
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const MAX_STDIN_BYTES: usize = 512 * 1024;
const MAX_JSON_DEPTH: usize = 64;
const MAX_MODEL_NAME_CHARS: usize = 96;
static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Default, PartialEq, Eq)]
struct CliArgs {
    session_override: Option<String>,
    dir_override: Option<PathBuf>,
}

#[derive(Debug, PartialEq, Eq)]
enum ProcessError {
    PayloadTooLarge,
    InvalidUtf8,
    InvalidJson(&'static str),
    DisallowedDir(&'static str),
    Io(io::ErrorKind),
}

impl ProcessError {
    fn static_message(&self) -> &'static str {
        match self {
            Self::PayloadTooLarge => "statusLine payload exceeds 512 KiB limit",
            Self::InvalidUtf8 => "statusLine payload is not valid UTF-8",
            Self::InvalidJson(msg) => msg,
            Self::DisallowedDir(msg) => msg,
            Self::Io(_) => "failed to write projected status file",
        }
    }
}

fn parse_args<I, S>(iter: I) -> CliArgs
where
    I: IntoIterator<Item = S>,
    S: AsRef<str>,
{
    let mut out = CliArgs::default();
    let mut args = iter.into_iter();
    while let Some(arg) = args.next() {
        let s = arg.as_ref();
        if s == "--session" {
            if let Some(val) = args.next() {
                let v = val.as_ref().trim();
                if !v.is_empty() {
                    out.session_override = Some(v.to_owned());
                }
            }
        } else if let Some(val) = s.strip_prefix("--session=") {
            let v = val.trim();
            if !v.is_empty() {
                out.session_override = Some(v.to_owned());
            }
        } else if s == "--dir" {
            if let Some(val) = args.next() {
                let v = val.as_ref().trim();
                if !v.is_empty() {
                    out.dir_override = Some(PathBuf::from(v));
                }
            }
        } else if let Some(val) = s.strip_prefix("--dir=") {
            let v = val.trim();
            if !v.is_empty() {
                out.dir_override = Some(PathBuf::from(v));
            }
        }
    }
    out
}

/// Base directory under which `miny-status` is permitted to write status files.
fn base_status_dir() -> PathBuf {
    #[cfg(windows)]
    if let Some(local) = env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("Miny").join("status");
    }
    if let Some(xdg) = env::var_os("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("Miny").join("status");
    }
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("Miny")
            .join("status");
    }
    env::temp_dir().join("Miny").join("status")
}

fn is_unc_or_device_path(raw: &OsStr) -> bool {
    let s = raw.to_string_lossy();
    s.starts_with(r"\\") || s.starts_with("//")
}

fn normalize_lexical(path: &Path) -> Result<Vec<Component<'_>>, ProcessError> {
    let mut comps = Vec::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                return Err(ProcessError::DisallowedDir(
                    "parent directory traversal is not allowed",
                ));
            }
            Component::Prefix(prefix) => {
                use std::path::Prefix;
                match prefix.kind() {
                    Prefix::Disk(_) => comps.push(comp),
                    Prefix::UNC(_, _)
                    | Prefix::VerbatimUNC(_, _)
                    | Prefix::Verbatim(_)
                    | Prefix::VerbatimDisk(_)
                    | Prefix::DeviceNS(_) => {
                        return Err(ProcessError::DisallowedDir(
                            "UNC or verbatim/device paths are not allowed",
                        ));
                    }
                }
            }
            Component::RootDir | Component::Normal(_) => comps.push(comp),
        }
    }
    Ok(comps)
}

fn component_eq(a: &Component<'_>, b: &Component<'_>) -> bool {
    #[cfg(windows)]
    {
        a.as_os_str()
            .to_string_lossy()
            .eq_ignore_ascii_case(&b.as_os_str().to_string_lossy())
    }
    #[cfg(not(windows))]
    {
        a == b
    }
}

fn comps_to_pathbuf(comps: &[Component<'_>]) -> PathBuf {
    let mut pb = PathBuf::new();
    for c in comps {
        pb.push(c.as_os_str());
    }
    pb
}

/// Validate that `candidate` stays strictly inside `base` (no `..`, no UNC, no other drive/root).
fn validate_dir_within_base(base: &Path, candidate: &Path) -> Result<PathBuf, ProcessError> {
    if candidate.as_os_str().is_empty() {
        return Err(ProcessError::DisallowedDir("empty directory override"));
    }
    if is_unc_or_device_path(candidate.as_os_str()) {
        return Err(ProcessError::DisallowedDir(
            "UNC or device path override rejected",
        ));
    }

    let base_abs = if base.is_absolute() {
        base.to_path_buf()
    } else {
        env::current_dir()
            .map_err(|e| ProcessError::Io(e.kind()))?
            .join(base)
    };
    let base_comps = normalize_lexical(&base_abs)?;
    let cand_comps = normalize_lexical(candidate)?;

    let resolved = if candidate.is_absolute() {
        if cand_comps.len() < base_comps.len() {
            return Err(ProcessError::DisallowedDir(
                "status directory override escapes base status directory",
            ));
        }
        for (bc, cc) in base_comps.iter().zip(cand_comps.iter()) {
            if !component_eq(bc, cc) {
                return Err(ProcessError::DisallowedDir(
                    "status directory override escapes base status directory",
                ));
            }
        }
        comps_to_pathbuf(&cand_comps)
    } else {
        // Reject drive-relative (`C:foo`) or root-relative (`\foo`) paths.
        if cand_comps
            .iter()
            .any(|c| matches!(c, Component::Prefix(_) | Component::RootDir))
        {
            return Err(ProcessError::DisallowedDir(
                "root-relative or drive-relative status directory override rejected",
            ));
        }
        let mut combined = comps_to_pathbuf(&base_comps);
        for c in &cand_comps {
            combined.push(c.as_os_str());
        }
        combined
    };

    // Symlink/junction escape check when base already exists on disk.
    if base_abs.exists()
        && let Ok(canon_base) = fs::canonicalize(&base_abs)
    {
        let mut probe = resolved.as_path();
        while !probe.exists() {
            let Some(parent) = probe.parent() else {
                break;
            };
            probe = parent;
        }
        if probe.exists()
            && let Ok(canon_probe) = fs::canonicalize(probe)
            && !canon_probe.starts_with(&canon_base)
        {
            return Err(ProcessError::DisallowedDir(
                "canonical status directory escapes base status directory",
            ));
        }
    }

    Ok(resolved)
}

fn resolve_target_dir(
    base: &Path,
    dir_override: Option<&Path>,
    env_override: Option<&OsStr>,
) -> Result<PathBuf, ProcessError> {
    if let Some(dir) = dir_override {
        return validate_dir_within_base(base, dir);
    }
    if let Some(env_dir) = env_override
        && !env_dir.is_empty()
    {
        return validate_dir_within_base(base, Path::new(env_dir));
    }
    Ok(base.to_path_buf())
}

/// Sanitize a session identifier into a safe filename stem (no path separators or traversal).
fn sanitize_session_key(raw: &str) -> String {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        return "default".to_owned();
    }
    let mut clean = String::with_capacity(trimmed.len().min(96));
    for ch in trimmed.chars() {
        if clean.len() >= 96 {
            break;
        }
        if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_' | '.') {
            clean.push(ch);
        } else {
            clean.push('_');
        }
    }
    let trimmed_dots = clean.trim_matches('.');
    if trimmed_dots.is_empty() || clean.contains("..") {
        return "default".to_owned();
    }
    clean
}

// -----------------------------------------------------------------------------
// Zero-allocation streaming JSON allowlist projector
// -----------------------------------------------------------------------------

#[derive(Debug, Default, PartialEq)]
struct ProjectedWindow {
    used_percentage: f64,
    resets_at: Option<i64>,
}

#[derive(Debug, Default, PartialEq)]
struct ProjectedContext {
    remaining_percentage: Option<f64>,
    used_percentage: Option<f64>,
    context_window_size: Option<u64>,
    total_input_tokens: Option<u64>,
    total_output_tokens: Option<u64>,
}

impl ProjectedContext {
    fn is_empty(&self) -> bool {
        self.remaining_percentage.is_none()
            && self.used_percentage.is_none()
            && self.context_window_size.is_none()
            && self.total_input_tokens.is_none()
            && self.total_output_tokens.is_none()
    }
}

#[derive(Debug, Default, PartialEq)]
struct ProjectedStatus {
    updated_at: i64,
    model_display_name: Option<String>,
    context_window: ProjectedContext,
    exceeds_200k_tokens: Option<bool>,
    five_hour: Option<ProjectedWindow>,
    seven_day: Option<ProjectedWindow>,
}

#[derive(Debug, Default)]
struct ScanStats {
    skipped_strings: usize,
    skipped_containers: usize,
}

struct JsonScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
    stats: ScanStats,
}

enum KeyToken {
    Short { buf: [u8; 32], len: usize },
    Other,
}

impl KeyToken {
    fn as_str(&self) -> Option<&str> {
        match self {
            Self::Short { buf, len } => std::str::from_utf8(&buf[..*len]).ok(),
            Self::Other => None,
        }
    }
}

impl<'a> JsonScanner<'a> {
    fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
            stats: ScanStats::default(),
        }
    }

    fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn parse_hex4(&mut self) -> Result<u16, ProcessError> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or(ProcessError::InvalidJson("short unicode escape"))?;
        let text = std::str::from_utf8(slice)
            .map_err(|_| ProcessError::InvalidJson("invalid hex escape"))?;
        let val = u16::from_str_radix(text, 16)
            .map_err(|_| ProcessError::InvalidJson("invalid hex digits"))?;
        self.pos += 4;
        Ok(val)
    }

    /// Validate and scan a JSON string, optionally copying up to `buf.len()` bytes into a stack buffer.
    /// Returns `Ok(Some(len))` if it fit in `buf`, or `Ok(None)` if it exceeded `buf` (still validated!).
    fn scan_string_into(&mut self, buf: Option<&mut [u8]>) -> Result<Option<usize>, ProcessError> {
        if self.peek() != Some(b'"') {
            return Err(ProcessError::InvalidJson("expected string"));
        }
        self.pos += 1;
        let mut out = buf;
        let mut len = 0usize;
        let mut overflow = false;

        let push_byte = |b: u8, out: &mut Option<&mut [u8]>, len: &mut usize, overflow: &mut bool| {
            if let Some(dst) = out.as_deref_mut() {
                if *len < dst.len() {
                    dst[*len] = b;
                    *len += 1;
                } else {
                    *overflow = true;
                }
            }
        };

        let push_char = |ch: char, out: &mut Option<&mut [u8]>, len: &mut usize, overflow: &mut bool| {
            if let Some(dst) = out.as_deref_mut() {
                let mut tmp = [0u8; 4];
                let enc = ch.encode_utf8(&mut tmp).as_bytes();
                if *len + enc.len() <= dst.len() {
                    dst[*len..*len + enc.len()].copy_from_slice(enc);
                    *len += enc.len();
                } else {
                    *overflow = true;
                }
            }
        };

        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => {
                    return Ok(if out.is_some() && !overflow {
                        Some(len)
                    } else {
                        None
                    });
                }
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or(ProcessError::InvalidJson("unterminated escape"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => push_byte(b'"', &mut out, &mut len, &mut overflow),
                        b'\\' => push_byte(b'\\', &mut out, &mut len, &mut overflow),
                        b'/' => push_byte(b'/', &mut out, &mut len, &mut overflow),
                        b'b' => push_byte(0x08, &mut out, &mut len, &mut overflow),
                        b'f' => push_byte(0x0C, &mut out, &mut len, &mut overflow),
                        b'n' => push_byte(b'\n', &mut out, &mut len, &mut overflow),
                        b'r' => push_byte(b'\r', &mut out, &mut len, &mut overflow),
                        b't' => push_byte(b'\t', &mut out, &mut len, &mut overflow),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            let ch = if (0xD800..=0xDBFF).contains(&code) {
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err(ProcessError::InvalidJson("missing low surrogate"));
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(ProcessError::InvalidJson("invalid low surrogate"));
                                }
                                let scalar = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                char::from_u32(scalar)
                                    .ok_or(ProcessError::InvalidJson("invalid surrogate scalar"))?
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return Err(ProcessError::InvalidJson("unpaired low surrogate"));
                            } else {
                                char::from_u32(u32::from(code))
                                    .ok_or(ProcessError::InvalidJson("invalid unicode escape"))?
                            };
                            push_char(ch, &mut out, &mut len, &mut overflow);
                        }
                        _ => return Err(ProcessError::InvalidJson("invalid escape sequence")),
                    }
                }
                c if c < 0x20 => {
                    return Err(ProcessError::InvalidJson(
                        "unescaped control character in string",
                    ));
                }
                c if c < 0x80 => push_byte(c, &mut out, &mut len, &mut overflow),
                _ => {
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| ProcessError::InvalidJson("invalid UTF-8 in string"))?;
                    let ch = rest
                        .chars()
                        .next()
                        .ok_or(ProcessError::InvalidJson("invalid UTF-8 char"))?;
                    self.pos = start + ch.len_utf8();
                    push_char(ch, &mut out, &mut len, &mut overflow);
                }
            }
        }
        Err(ProcessError::InvalidJson("unterminated string"))
    }

    fn read_key(&mut self) -> Result<KeyToken, ProcessError> {
        let mut buf = [0u8; 32];
        match self.scan_string_into(Some(&mut buf))? {
            Some(len) => Ok(KeyToken::Short { buf, len }),
            None => Ok(KeyToken::Other),
        }
    }

    fn skip_string(&mut self) -> Result<(), ProcessError> {
        self.scan_string_into(None)?;
        self.stats.skipped_strings += 1;
        Ok(())
    }

    fn read_number_slice(&mut self) -> Result<&'a str, ProcessError> {
        let start = self.pos;
        if self.peek() == Some(b'-') {
            self.pos += 1;
        }
        match self.peek() {
            Some(b'0') => self.pos += 1,
            Some(b'1'..=b'9') => {
                self.pos += 1;
                while matches!(self.peek(), Some(b'0'..=b'9')) {
                    self.pos += 1;
                }
            }
            _ => return Err(ProcessError::InvalidJson("invalid number")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(ProcessError::InvalidJson("expected digit after decimal"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        if matches!(self.peek(), Some(b'e' | b'E')) {
            self.pos += 1;
            if matches!(self.peek(), Some(b'+' | b'-')) {
                self.pos += 1;
            }
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(ProcessError::InvalidJson("expected digit in exponent"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| ProcessError::InvalidJson("invalid number bytes"))
    }

    fn read_f64_or_skip(&mut self, depth: usize) -> Result<Option<f64>, ProcessError> {
        self.skip_ws();
        match self.peek() {
            Some(b'-' | b'0'..=b'9') => {
                let slice = self.read_number_slice()?;
                let n = slice
                    .parse::<f64>()
                    .map_err(|_| ProcessError::InvalidJson("number out of range"))?;
                if !n.is_finite() {
                    return Err(ProcessError::InvalidJson("non-finite number"));
                }
                Ok(Some(n))
            }
            _ => {
                self.skip_value(depth)?;
                Ok(None)
            }
        }
    }

    fn read_u64_or_skip(&mut self, depth: usize) -> Result<Option<u64>, ProcessError> {
        let Some(n) = self.read_f64_or_skip(depth)? else {
            return Ok(None);
        };
        if n >= 0.0 && n <= u64::MAX as f64 {
            Ok(Some(n.trunc() as u64))
        } else {
            Ok(None)
        }
    }

    fn read_bool_or_skip(&mut self, depth: usize) -> Result<Option<bool>, ProcessError> {
        self.skip_ws();
        match self.peek() {
            Some(b't') => {
                self.expect_lit(b"true")?;
                Ok(Some(true))
            }
            Some(b'f') => {
                self.expect_lit(b"false")?;
                Ok(Some(false))
            }
            _ => {
                self.skip_value(depth)?;
                Ok(None)
            }
        }
    }

    /// Read a timestamp (epoch seconds/ms number OR ISO-8601 string) without heap allocation.
    fn read_timestamp_or_skip(&mut self, depth: usize) -> Result<Option<i64>, ProcessError> {
        self.skip_ws();
        match self.peek() {
            Some(b'-' | b'0'..=b'9') => {
                let slice = self.read_number_slice()?;
                if let Ok(n) = slice.parse::<i64>() {
                    return Ok(normalize_epoch_secs(n));
                }
                let f = slice
                    .parse::<f64>()
                    .map_err(|_| ProcessError::InvalidJson("number out of range"))?;
                if !f.is_finite() {
                    return Err(ProcessError::InvalidJson("non-finite number"));
                }
                if f >= i64::MIN as f64 && f <= i64::MAX as f64 {
                    Ok(normalize_epoch_secs(f.trunc() as i64))
                } else {
                    Ok(None)
                }
            }
            Some(b'"') => {
                let mut buf = [0u8; 64];
                if let Some(len) = self.scan_string_into(Some(&mut buf))?
                    && let Ok(s) = std::str::from_utf8(&buf[..len])
                {
                    let t = s.trim();
                    if let Ok(n) = t.parse::<i64>() {
                        return Ok(normalize_epoch_secs(n));
                    }
                    return Ok(parse_iso8601_epoch(t));
                }
                Ok(None)
            }
            _ => {
                self.skip_value(depth)?;
                Ok(None)
            }
        }
    }

    /// Read a bounded display name string (ONLY used for allowlisted `model.display_name`).
    fn read_bounded_display_name(&mut self, depth: usize) -> Result<Option<String>, ProcessError> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            self.skip_value(depth)?;
            return Ok(None);
        }
        let mut buf = [0u8; 256];
        let Some(len) = self.scan_string_into(Some(&mut buf))? else {
            return Ok(None);
        };
        let Ok(raw) = std::str::from_utf8(&buf[..len]) else {
            return Ok(None);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let mut clean = String::new();
        for ch in trimmed.chars() {
            if clean.chars().count() >= MAX_MODEL_NAME_CHARS {
                break;
            }
            if !ch.is_control() {
                clean.push(ch);
            }
        }
        if clean.is_empty() {
            Ok(None)
        } else {
            Ok(Some(clean))
        }
    }

    fn expect_lit(&mut self, lit: &[u8]) -> Result<(), ProcessError> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(ProcessError::InvalidJson("invalid JSON literal"))
        }
    }

    fn skip_value(&mut self, depth: usize) -> Result<(), ProcessError> {
        if depth > MAX_JSON_DEPTH {
            return Err(ProcessError::InvalidJson("JSON nesting depth exceeded"));
        }
        self.skip_ws();
        let first = self
            .peek()
            .ok_or(ProcessError::InvalidJson("unexpected end of JSON"))?;
        match first {
            b'"' => self.skip_string(),
            b'{' => {
                self.stats.skipped_containers += 1;
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_ws();
                    self.skip_string()?;
                    self.skip_ws();
                    if self.peek() != Some(b':') {
                        return Err(ProcessError::InvalidJson("expected ':' in object"));
                    }
                    self.pos += 1;
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b'}') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(ProcessError::InvalidJson("expected ',' or '}'")),
                    }
                }
            }
            b'[' => {
                self.stats.skipped_containers += 1;
                self.pos += 1;
                self.skip_ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(());
                }
                loop {
                    self.skip_value(depth + 1)?;
                    self.skip_ws();
                    match self.peek() {
                        Some(b',') => self.pos += 1,
                        Some(b']') => {
                            self.pos += 1;
                            return Ok(());
                        }
                        _ => return Err(ProcessError::InvalidJson("expected ',' or ']'")),
                    }
                }
            }
            b't' => self.expect_lit(b"true"),
            b'f' => self.expect_lit(b"false"),
            b'n' => self.expect_lit(b"null"),
            b'-' | b'0'..=b'9' => {
                let slice = self.read_number_slice()?;
                let n = slice
                    .parse::<f64>()
                    .map_err(|_| ProcessError::InvalidJson("number out of range"))?;
                if !n.is_finite() {
                    return Err(ProcessError::InvalidJson("non-finite number"));
                }
                Ok(())
            }
            _ => Err(ProcessError::InvalidJson("unexpected JSON token")),
        }
    }

    /// Walk a JSON object invoking `visit(key, scanner)` for each field.
    /// If `visit` returns `Ok(false)`, the value is automatically skipped without allocation.
    fn scan_object<F>(&mut self, depth: usize, mut visit: F) -> Result<(), ProcessError>
    where
        F: FnMut(Option<&str>, &mut Self) -> Result<bool, ProcessError>,
    {
        if depth > MAX_JSON_DEPTH {
            return Err(ProcessError::InvalidJson("JSON nesting depth exceeded"));
        }
        self.skip_ws();
        if self.peek() != Some(b'{') {
            return Err(ProcessError::InvalidJson("expected JSON object"));
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.skip_ws();
            let key = self.read_key()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(ProcessError::InvalidJson("expected ':' after object key"));
            }
            self.pos += 1;
            let consumed = visit(key.as_str(), self)?;
            if !consumed {
                self.skip_value(depth + 1)?;
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => return Err(ProcessError::InvalidJson("expected ',' or '}' in object")),
            }
        }
    }
}

fn normalize_epoch_secs(raw: i64) -> Option<i64> {
    if raw <= 0 {
        return None;
    }
    if raw > 100_000_000_000 {
        Some(raw / 1_000)
    } else {
        Some(raw)
    }
}

fn parse_iso8601_epoch(input: &str) -> Option<i64> {
    let s = input.trim();
    if s.len() < 19 {
        return None;
    }
    let bytes = s.as_bytes();
    if bytes[4] != b'-'
        || bytes[7] != b'-'
        || !matches!(bytes[10], b'T' | b't' | b' ')
        || bytes[13] != b':'
        || bytes[16] != b':'
    {
        return None;
    }
    let year: i64 = s.get(0..4)?.parse().ok()?;
    let month: u32 = s.get(5..7)?.parse().ok()?;
    let day: u32 = s.get(8..10)?.parse().ok()?;
    let hour: u32 = s.get(11..13)?.parse().ok()?;
    let minute: u32 = s.get(14..16)?.parse().ok()?;
    let second: u32 = s.get(17..19)?.parse().ok()?;
    if !(1..=12).contains(&month) || !(1..=31).contains(&day) || hour > 23 || minute > 59 || second > 60 {
        return None;
    }
    let leap = (year % 4 == 0 && year % 100 != 0) || (year % 400 == 0);
    let max_day = match month {
        1 | 3 | 5 | 7 | 8 | 10 | 12 => 31,
        4 | 6 | 9 | 11 => 30,
        2 if leap => 29,
        2 => 28,
        _ => return None,
    };
    if day > max_day {
        return None;
    }

    let mut rest = &s[19..];
    if let Some(after_dot) = rest.strip_prefix('.') {
        let frac_len = after_dot.bytes().take_while(u8::is_ascii_digit).count();
        if frac_len == 0 {
            return None;
        }
        rest = &after_dot[frac_len..];
    }

    let tz_offset_secs: i64 = if rest.is_empty() || rest == "Z" || rest == "z" {
        0
    } else if let Some(sign) = rest.as_bytes().first().copied()
        && matches!(sign, b'+' | b'-')
    {
        let tz = &rest[1..];
        let (tz_h, tz_m) = if tz.len() == 5 && tz.as_bytes()[2] == b':' {
            (tz[0..2].parse::<i64>().ok()?, tz[3..5].parse::<i64>().ok()?)
        } else if tz.len() == 4 {
            (tz[0..2].parse::<i64>().ok()?, tz[2..4].parse::<i64>().ok()?)
        } else {
            return None;
        };
        if tz_h > 23 || tz_m > 59 {
            return None;
        }
        let secs = tz_h * 3600 + tz_m * 60;
        if sign == b'+' { secs } else { -secs }
    } else {
        return None;
    };

    let y = if month <= 2 { year - 1 } else { year };
    let era = if y >= 0 { y } else { y - 399 } / 400;
    let yoe = (y - era * 400) as u64;
    let m = u64::from(month);
    let d = u64::from(day);
    let doy = (153 * (if m > 2 { m - 3 } else { m + 9 }) + 2) / 5 + d - 1;
    let doe = yoe * 365 + yoe / 4 - yoe / 100 + doy;
    let days = era * 146_097 + doe as i64 - 719_468;
    Some(
        days * 86_400
            + i64::from(hour) * 3_600
            + i64::from(minute) * 60
            + i64::from(second.min(59))
            - tz_offset_secs,
    )
}

fn scan_rate_limit_window(
    scanner: &mut JsonScanner<'_>,
    depth: usize,
) -> Result<Option<ProjectedWindow>, ProcessError> {
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        scanner.skip_value(depth)?;
        return Ok(None);
    }
    let mut used_pct: Option<f64> = None;
    let mut resets_at: Option<i64> = None;
    scanner.scan_object(depth, |key, s| match key {
        Some("used_percentage") | Some("utilization") => {
            if let Some(v) = s.read_f64_or_skip(depth + 1)? {
                used_pct = Some(v.clamp(0.0, 100.0));
            }
            Ok(true)
        }
        Some("resets_at") | Some("resetsAt") => {
            if let Some(ts) = s.read_timestamp_or_skip(depth + 1)? {
                resets_at = Some(ts);
            }
            Ok(true)
        }
        _ => Ok(false),
    })?;
    Ok(used_pct.map(|used_percentage| ProjectedWindow {
        used_percentage,
        resets_at,
    }))
}

fn project_statusline_json(input: &str, now_epoch: i64) -> Result<(ProjectedStatus, ScanStats), ProcessError> {
    let mut scanner = JsonScanner::new(input);
    let mut out = ProjectedStatus {
        updated_at: now_epoch,
        ..ProjectedStatus::default()
    };

    scanner.scan_object(0, |key, s| match key {
        Some("model") => {
            s.skip_ws();
            if s.peek() == Some(b'{') {
                s.scan_object(1, |mk, ms| match mk {
                    Some("display_name") => {
                        out.model_display_name = ms.read_bounded_display_name(2)?;
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
            } else {
                s.skip_value(1)?;
            }
            Ok(true)
        }
        Some("context_window") => {
            s.skip_ws();
            if s.peek() == Some(b'{') {
                s.scan_object(1, |ck, cs| match ck {
                    Some("remaining_percentage") => {
                        out.context_window.remaining_percentage = cs
                            .read_f64_or_skip(2)?
                            .map(|v| v.clamp(0.0, 100.0));
                        Ok(true)
                    }
                    Some("used_percentage") => {
                        out.context_window.used_percentage = cs
                            .read_f64_or_skip(2)?
                            .map(|v| v.clamp(0.0, 100.0));
                        Ok(true)
                    }
                    Some("context_window_size") => {
                        out.context_window.context_window_size = cs.read_u64_or_skip(2)?;
                        Ok(true)
                    }
                    Some("total_input_tokens") => {
                        out.context_window.total_input_tokens = cs.read_u64_or_skip(2)?;
                        Ok(true)
                    }
                    Some("total_output_tokens") => {
                        out.context_window.total_output_tokens = cs.read_u64_or_skip(2)?;
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
            } else {
                s.skip_value(1)?;
            }
            Ok(true)
        }
        Some("exceeds_200k_tokens") => {
            out.exceeds_200k_tokens = s.read_bool_or_skip(1)?;
            Ok(true)
        }
        Some("rate_limits") => {
            s.skip_ws();
            if s.peek() == Some(b'{') {
                s.scan_object(1, |rk, rs| match rk {
                    Some("five_hour") => {
                        out.five_hour = scan_rate_limit_window(rs, 2)?;
                        Ok(true)
                    }
                    Some("seven_day") => {
                        out.seven_day = scan_rate_limit_window(rs, 2)?;
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
            } else {
                s.skip_value(1)?;
            }
            Ok(true)
        }
        // Strictly ignore session_id, transcript_path, cwd, workspace, cost, and all other fields.
        _ => Ok(false),
    })?;

    scanner.skip_ws();
    if scanner.pos != scanner.bytes.len() {
        return Err(ProcessError::InvalidJson("trailing characters after JSON"));
    }

    Ok((out, scanner.stats))
}

fn push_json_string(out: &mut String, s: &str) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\u{0008}' => out.push_str("\\b"),
            '\u{000C}' => out.push_str("\\f"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
}

fn push_json_f64(out: &mut String, n: f64) {
    use std::fmt::Write as _;
    let clamped = n.clamp(0.0, 100.0);
    if (clamped - clamped.round()).abs() < 1e-9 {
        let _ = write!(out, "{}", clamped.round() as i64);
    } else {
        // Round to 2 decimals for compact deterministic JSON.
        let rounded = (clamped * 100.0).round() / 100.0;
        let _ = write!(out, "{rounded}");
    }
}

fn push_window_json(out: &mut String, w: &ProjectedWindow) {
    use std::fmt::Write as _;
    out.push_str("{\"used_percentage\":");
    push_json_f64(out, w.used_percentage);
    if let Some(ts) = w.resets_at {
        let _ = write!(out, ",\"resets_at\":{ts}");
    }
    out.push('}');
}

fn serialize_projected(p: &ProjectedStatus) -> String {
    use std::fmt::Write as _;
    let mut out = String::with_capacity(256);
    out.push('{');
    let _ = write!(out, "\"updated_at\":{}", p.updated_at);

    if let Some(ref name) = p.model_display_name {
        out.push_str(",\"model\":{\"display_name\":");
        push_json_string(&mut out, name);
        out.push('}');
    }

    if !p.context_window.is_empty() {
        out.push_str(",\"context_window\":{");
        let mut first = true;
        if let Some(v) = p.context_window.remaining_percentage {
            out.push_str("\"remaining_percentage\":");
            push_json_f64(&mut out, v);
            first = false;
        }
        if let Some(v) = p.context_window.used_percentage {
            if !first {
                out.push(',');
            }
            out.push_str("\"used_percentage\":");
            push_json_f64(&mut out, v);
            first = false;
        }
        if let Some(v) = p.context_window.context_window_size {
            if !first {
                out.push(',');
            }
            let _ = write!(out, "\"context_window_size\":{v}");
            first = false;
        }
        if let Some(v) = p.context_window.total_input_tokens {
            if !first {
                out.push(',');
            }
            let _ = write!(out, "\"total_input_tokens\":{v}");
            first = false;
        }
        if let Some(v) = p.context_window.total_output_tokens {
            if !first {
                out.push(',');
            }
            let _ = write!(out, "\"total_output_tokens\":{v}");
        }
        out.push('}');
    }

    if let Some(exceeds) = p.exceeds_200k_tokens {
        let _ = write!(out, ",\"exceeds_200k_tokens\":{exceeds}");
    }

    if p.five_hour.is_some() || p.seven_day.is_some() {
        out.push_str(",\"rate_limits\":{");
        let mut first = true;
        if let Some(ref w) = p.five_hour {
            out.push_str("\"five_hour\":");
            push_window_json(&mut out, w);
            first = false;
        }
        if let Some(ref w) = p.seven_day {
            if !first {
                out.push(',');
            }
            out.push_str("\"seven_day\":");
            push_window_json(&mut out, w);
        }
        out.push('}');
    }

    out.push('}');
    out
}

fn atomic_write_file(dir: &Path, session_key: &str, payload: &[u8]) -> io::Result<PathBuf> {
    fs::create_dir_all(dir)?;
    let safe = sanitize_session_key(session_key);
    let dest = dir.join(format!("{safe}.json"));
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let nanos = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos());
    let tmp = dir.join(format!(".{safe}.{pid}.{seq}.{nanos}.tmp"));

    {
        let mut file = File::create(&tmp)?;
        file.write_all(payload)?;
        file.flush()?;
    }

    let mut last_err = None;
    for attempt in 0..16u32 {
        match fs::rename(&tmp, &dest) {
            Ok(()) => return Ok(dest),
            Err(err) => {
                let retryable = err.kind() == io::ErrorKind::PermissionDenied
                    || matches!(err.raw_os_error(), Some(5 | 32 | 183));
                last_err = Some(err);
                if !retryable || attempt == 15 {
                    break;
                }
                thread::sleep(Duration::from_millis(u64::from(attempt.min(6)) + 1));
            }
        }
    }

    let _ = fs::remove_file(&tmp);
    Err(last_err.unwrap_or_else(|| io::Error::other("atomic rename failed")))
}

fn now_epoch_secs() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |d| d.as_secs() as i64)
}

fn process_payload_with_base(
    args: &CliArgs,
    base_dir: &Path,
    env_dir_override: Option<&OsStr>,
    env_session_id: Option<&str>,
    raw_stdin: &[u8],
    now_epoch: i64,
) -> Result<Option<PathBuf>, ProcessError> {
    if raw_stdin.len() > MAX_STDIN_BYTES {
        return Err(ProcessError::PayloadTooLarge);
    }

    let text = std::str::from_utf8(raw_stdin).map_err(|_| ProcessError::InvalidUtf8)?;
    let trimmed = text.trim();
    if trimmed.is_empty() {
        return Ok(None);
    }

    // Strict allowlist projection BEFORE touching disk; rejects broken/truncated JSON.
    let (projected, _stats) = project_statusline_json(trimmed, now_epoch)?;
    let serialized = serialize_projected(&projected);

    // Target directory MUST remain bounded inside `base_dir`.
    let dir = resolve_target_dir(base_dir, args.dir_override.as_deref(), env_dir_override)?;

    // Session filename comes ONLY from Miny's own `--session` or `MINY_SESSION_ID` (NEVER stdin).
    let session_key = args
        .session_override
        .as_deref()
        .or_else(|| env_session_id.map(str::trim).filter(|s| !s.is_empty()))
        .unwrap_or("default");

    atomic_write_file(&dir, session_key, serialized.as_bytes())
        .map(Some)
        .map_err(|e| ProcessError::Io(e.kind()))
}

fn main() -> ExitCode {
    let cli = parse_args(env::args().skip(1));
    let mut buf = Vec::with_capacity(4096);
    let mut stdin = io::stdin().take((MAX_STDIN_BYTES + 1) as u64);
    if stdin.read_to_end(&mut buf).is_err() {
        return ExitCode::from(1);
    }
    let base = base_status_dir();
    let env_dir = env::var_os("MINY_STATUS_DIR");
    let env_sess = env::var("MINY_SESSION_ID").ok();
    match process_payload_with_base(
        &cli,
        &base,
        env_dir.as_deref(),
        env_sess.as_deref(),
        &buf,
        now_epoch_secs(),
    ) {
        Ok(_) => ExitCode::SUCCESS,
        Err(err) => {
            // Static message only: never echoes stdin content or CANARY values.
            let _ = writeln!(io::stderr(), "miny-status: {}", err.static_message());
            ExitCode::from(1)
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Arc;

    fn unique_test_base(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir()
            .join(format!("miny-status-test-{tag}-{}-{nanos}", std::process::id()))
            .join("Miny")
            .join("status");
        fs::create_dir_all(&dir).expect("create test base dir");
        dir
    }

    #[test]
    fn projection_writes_only_allowlisted_fields_and_drops_canary_and_stdin_session_id() {
        let base = unique_test_base("projection");
        let canary_sid = "00000000-0000-0000-0000-000000000001";
        let canary_path = r"C:\\Users\\test\\proj\\CANARY_TRANSCRIPT_9182.jsonl";
        let canary_cwd = r"C:\\Users\\test\\proj\\CANARY_CWD_4419";
        let canary_text = "CANARY_SECRET_PROMPT_7721";
        let payload = format!(
            r#"{{
                "session_id": "{canary_sid}",
                "transcript_path": "{canary_path}",
                "cwd": "{canary_cwd}",
                "workspace": {{"current_dir": "{canary_cwd}", "project_dir": "{canary_cwd}"}},
                "cost": {{"total_cost_usd": 1.23, "note": "{canary_text}"}},
                "extra_free_text": "{canary_text}",
                "model": {{"id": "claude-synth-id-CANARY_MODEL_ID", "display_name": "Sonnet Synth"}},
                "context_window": {{
                    "remaining_percentage": 88,
                    "used_percentage": 12,
                    "context_window_size": 1000000,
                    "total_input_tokens": 120000,
                    "total_output_tokens": 3500,
                    "current_usage": {{"note": "{canary_text}"}}
                }},
                "exceeds_200k_tokens": false,
                "rate_limits": {{
                    "five_hour": {{"used_percentage": 35, "resets_at": 1800003600, "extra": "{canary_text}"}},
                    "seven_day": {{"utilization": 20.5, "resetsAt": "2026-12-22T20:20:07Z"}}
                }}
            }}"#
        );

        let (projected, stats) = project_statusline_json(&payload, 1_800_000_000).expect("project");
        assert!(stats.skipped_strings >= 5, "disallowed strings must be skipped");
        assert!(stats.skipped_containers >= 2, "disallowed containers must be skipped");
        assert_eq!(projected.model_display_name.as_deref(), Some("Sonnet Synth"));
        assert_eq!(projected.context_window.remaining_percentage, Some(88.0));
        assert_eq!(projected.five_hour.as_ref().unwrap().used_percentage, 35.0);
        assert_eq!(projected.seven_day.as_ref().unwrap().used_percentage, 20.5);

        let args = CliArgs {
            session_override: Some("s7".into()),
            dir_override: None,
        };
        let written = process_payload_with_base(
            &args,
            &base,
            None,
            None,
            payload.as_bytes(),
            1_800_000_000,
        )
        .expect("write projected")
        .expect("file path");

        // Filename MUST come from Miny's --session, NOT stdin's session_id.
        assert_eq!(written, base.join("s7.json"));
        assert!(!base.join(format!("{canary_sid}.json")).exists());

        let saved = fs::read_to_string(&written).expect("read saved");
        assert!(!saved.contains("session_id"));
        assert!(!saved.contains(canary_sid));
        assert!(!saved.contains("transcript_path"));
        assert!(!saved.contains("cwd"));
        assert!(!saved.contains("workspace"));
        assert!(!saved.contains("cost"));
        assert!(!saved.contains("CANARY"));
        assert!(!saved.contains("Users"));
        assert!(saved.contains("\"updated_at\":1800000000"));
        assert!(saved.contains("\"display_name\":\"Sonnet Synth\""));
        assert!(saved.contains("\"remaining_percentage\":88"));
        assert!(saved.contains("\"five_hour\":{\"used_percentage\":35,\"resets_at\":1800003600}"));
        assert!(saved.contains("\"seven_day\":{\"used_percentage\":20.5,\"resets_at\":"));

        // Verify top-level keys of written file are STRICTLY within the allowlist.
        let mut verifier = JsonScanner::new(&saved);
        let mut keys = Vec::new();
        verifier
            .scan_object(0, |k, s| {
                keys.push(k.unwrap_or("UNKNOWN").to_owned());
                s.skip_value(1)?;
                Ok(true)
            })
            .expect("valid JSON written");
        for k in &keys {
            assert!(
                matches!(
                    k.as_str(),
                    "updated_at" | "model" | "context_window" | "exceeds_200k_tokens" | "rate_limits"
                ),
                "unexpected key in projected output: {k}"
            );
        }

        let _ = fs::remove_dir_all(base.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn sanitizes_session_keys_against_path_traversal() {
        assert_eq!(sanitize_session_key("s12"), "s12");
        assert_eq!(sanitize_session_key("00000000-0000"), "00000000-0000");
        assert_eq!(sanitize_session_key("../secret"), "default");
        assert_eq!(sanitize_session_key("..\\secret"), "default");
        assert_eq!(sanitize_session_key("   "), "default");
        assert_eq!(sanitize_session_key("a/b:c*d"), "a_b_c_d");
    }

    #[test]
    fn oversized_and_broken_stdin_are_rejected_without_overwriting_existing_good_file() {
        let base = unique_test_base("reject-bad");
        let args = CliArgs {
            session_override: Some("s1".into()),
            dir_override: None,
        };
        let good_in = br#"{"context_window":{"remaining_percentage":77},"rate_limits":{"five_hour":{"used_percentage":23,"resets_at":1800001000}}}"#;
        let path = process_payload_with_base(&args, &base, None, None, good_in, 1_800_000_000)
            .expect("good write")
            .expect("path");
        let good_saved = fs::read_to_string(&path).expect("read good");

        // 1. Oversized (> 512 KiB) payload MUST be rejected and leave good file untouched.
        let mut huge = Vec::with_capacity(MAX_STDIN_BYTES + 128);
        huge.extend_from_slice(br#"{"pad":""#);
        huge.resize(MAX_STDIN_BYTES + 64, b'a');
        huge.extend_from_slice(br#""}"#);
        let huge_err = process_payload_with_base(&args, &base, None, None, &huge, 1_800_000_050)
            .expect_err("oversized must fail");
        assert_eq!(huge_err, ProcessError::PayloadTooLarge);
        assert_eq!(fs::read_to_string(&path).unwrap(), good_saved);

        // 2. Truncated/broken JSON with CANARY text MUST be rejected, never leak CANARY in error,
        // and never overwrite the good file.
        let broken = br#"{"context_window":{"remaining_percentage":10},"secret":"CANARY_BROKEN_991"#;
        let broken_err =
            process_payload_with_base(&args, &base, None, None, broken, 1_800_000_060)
                .expect_err("broken JSON must fail");
        assert!(!broken_err.static_message().contains("CANARY"));
        assert!(!format!("{broken_err:?}").contains("CANARY"));
        assert_eq!(fs::read_to_string(&path).unwrap(), good_saved);

        // 3. Non-object JSON or trailing garbage MUST be rejected.
        assert!(process_payload_with_base(&args, &base, None, None, b"[1,2,3]", 1_800_000_070).is_err());
        assert!(
            process_payload_with_base(&args, &base, None, None, b"{} trailing", 1_800_000_070).is_err()
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), good_saved);

        // 4. Empty stdin skips writing and preserves good file.
        assert_eq!(
            process_payload_with_base(&args, &base, None, None, b"  \r\n\t ", 1_800_000_080)
                .unwrap(),
            None
        );
        assert_eq!(fs::read_to_string(&path).unwrap(), good_saved);

        let _ = fs::remove_dir_all(base.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn dir_and_env_overrides_are_bounded_inside_base_status_dir() {
        let base = unique_test_base("dir-bound");

        // Allowed: exact base, absolute subdir inside base, relative subdir.
        assert_eq!(validate_dir_within_base(&base, &base).unwrap(), base);
        let sub = base.join("nested").join("team");
        assert_eq!(validate_dir_within_base(&base, &sub).unwrap(), sub);
        assert_eq!(
            validate_dir_within_base(&base, Path::new("sub/dir")).unwrap(),
            base.join("sub").join("dir")
        );

        // Rejected: parent traversal (`..`), sibling dir, different drive, UNC, verbatim prefix.
        assert!(validate_dir_within_base(&base, Path::new("..")).is_err());
        assert!(validate_dir_within_base(&base, &base.join("..").join("other")).is_err());
        assert!(validate_dir_within_base(&base, base.parent().unwrap()).is_err());
        assert!(validate_dir_within_base(&base, Path::new(r"\\server\share\status")).is_err());
        assert!(validate_dir_within_base(&base, Path::new("//server/share/status")).is_err());
        #[cfg(windows)]
        {
            assert!(validate_dir_within_base(&base, Path::new(r"Z:\other\status")).is_err());
            assert!(validate_dir_within_base(&base, Path::new(r"\\?\C:\Windows\Temp")).is_err());
            assert!(validate_dir_within_base(&base, Path::new(r"\root-escape")).is_err());
            assert!(validate_dir_within_base(&base, Path::new(r"C:drive-rel")).is_err());
        }

        // Rejected via MINY_STATUS_DIR env override too.
        let outside = base.parent().unwrap().join("escape");
        let err = resolve_target_dir(&base, None, Some(outside.as_os_str()))
            .expect_err("env escape must fail");
        assert!(matches!(err, ProcessError::DisallowedDir(_)));

        let _ = fs::remove_dir_all(base.parent().unwrap().parent().unwrap());
    }

    #[test]
    fn concurrent_writers_never_leave_partial_json_or_temp_files() {
        let base = unique_test_base("concurrent");
        let base_arc = Arc::new(base.clone());
        let mut handles = Vec::new();

        for worker in 0..8usize {
            let d = base_arc.clone();
            handles.push(thread::spawn(move || {
                let args = CliArgs {
                    session_override: Some("shared-session".into()),
                    dir_override: None,
                };
                for iter in 0..20usize {
                    let rem = (worker * 10 + iter) % 100;
                    let payload = format!(
                        r#"{{"session_id":"CANARY_DROP_{worker}","context_window":{{"remaining_percentage":{rem}}},"pad":"{}"}}"#,
                        "x".repeat(256)
                    );
                    process_payload_with_base(
                        &args,
                        &d,
                        None,
                        None,
                        payload.as_bytes(),
                        1_800_000_000 + iter as i64,
                    )
                    .expect("atomic write succeeds");
                    if let Ok(content) = fs::read_to_string(d.join("shared-session.json")) {
                        assert!(
                            content.starts_with('{') && content.ends_with('}'),
                            "observed torn write: {content}"
                        );
                        assert!(
                            !content.contains("CANARY") && !content.contains("session_id"),
                            "disallowed data leaked: {content}"
                        );
                        assert!(
                            project_statusline_json(&content, 1_800_000_000).is_ok(),
                            "observed corrupted JSON: {content}"
                        );
                    }
                }
            }));
        }

        for h in handles {
            h.join().expect("writer thread joined cleanly");
        }

        let final_text =
            fs::read_to_string(base.join("shared-session.json")).expect("final file");
        assert!(project_statusline_json(&final_text, 1_800_000_000).is_ok());
        assert!(!final_text.contains("CANARY") && !final_text.contains("session_id"));

        let leftovers: Vec<String> = fs::read_dir(&base)
            .unwrap()
            .map(|e| e.unwrap().file_name().to_string_lossy().into_owned())
            .filter(|name| name.ends_with(".tmp"))
            .collect();
        assert!(
            leftovers.is_empty(),
            "leftover temp files after concurrent writes: {leftovers:?}"
        );
        let _ = fs::remove_dir_all(base.parent().unwrap().parent().unwrap());
    }
}
