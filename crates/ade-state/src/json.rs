//! Zero-dependency streaming RFC-8259 JSON scanner and string quoting helpers.
//!
//! Designed for field-selective scanning without constructing a general JSON DOM tree.
//! Unselected fields (such as `env`, `headers`, `args`, `url`, or unknown state keys) are
//! validated and skipped in-place with zero `String` heap allocations.

use std::fmt;

const MAX_DEPTH: usize = 64;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonError {
    pub offset: usize,
    pub message: &'static str,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(
            f,
            "JSON parse error at byte {}: {}",
            self.offset, self.message
        )
    }
}

impl std::error::Error for JsonError {}

/// Escape and quote a Rust string as a valid JSON string literal.
pub fn quote_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\x08' => out.push_str("\\b"),
            '\x0c' => out.push_str("\\f"),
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
    out
}

/// Telemetry collected by [`JsonScanner`] proving unselected values were skipped without
/// heap string allocations.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanStats {
    pub allocated_strings: usize,
    pub skipped_strings: usize,
    pub skipped_containers: usize,
}

impl ScanStats {
    pub fn accumulate(&mut self, other: ScanStats) {
        self.allocated_strings += other.allocated_strings;
        self.skipped_strings += other.skipped_strings;
        self.skipped_containers += other.skipped_containers;
    }
}

/// Stack-allocated object key token (no heap allocation).
pub struct KeyBuf<const N: usize> {
    buf: [u8; N],
    len: usize,
    overflow: bool,
}

impl<const N: usize> KeyBuf<N> {
    pub fn as_str(&self) -> Option<&str> {
        if self.overflow {
            None
        } else {
            std::str::from_utf8(&self.buf[..self.len]).ok()
        }
    }

    pub fn prefix_str(&self) -> Option<&str> {
        std::str::from_utf8(&self.buf[..self.len]).ok()
    }
}

/// Streaming RFC-8259 JSON scanner that reads only allowlisted fields and skips everything else.
pub struct JsonScanner<'a> {
    bytes: &'a [u8],
    pos: usize,
    stats: ScanStats,
}

impl<'a> JsonScanner<'a> {
    pub fn new(input: &'a str) -> Self {
        Self {
            bytes: input.as_bytes(),
            pos: 0,
            stats: ScanStats::default(),
        }
    }

    pub fn stats(&self) -> ScanStats {
        self.stats
    }

    pub fn record_allocated_string(&mut self) {
        self.stats.allocated_strings += 1;
    }

    pub fn finish(mut self) -> Result<ScanStats, JsonError> {
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(self.err("trailing characters after JSON value"));
        }
        Ok(self.stats)
    }

    fn err(&self, message: &'static str) -> JsonError {
        JsonError {
            offset: self.pos,
            message,
        }
    }

    pub fn peek(&self) -> Option<u8> {
        self.bytes.get(self.pos).copied()
    }

    pub fn skip_ws(&mut self) {
        while let Some(b) = self.peek() {
            if matches!(b, b' ' | b'\t' | b'\r' | b'\n') {
                self.pos += 1;
            } else {
                break;
            }
        }
    }

    fn next_hex4(&mut self) -> Result<u16, JsonError> {
        let mut val: u16 = 0;
        for _ in 0..4 {
            let b = self
                .peek()
                .ok_or_else(|| self.err("truncated \\u escape"))?;
            self.pos += 1;
            let d = match b {
                b'0'..=b'9' => (b - b'0') as u16,
                b'a'..=b'f' => (b - b'a' + 10) as u16,
                b'A'..=b'F' => (b - b'A' + 10) as u16,
                _ => return Err(self.err("invalid hex digit in \\u escape")),
            };
            val = (val << 4) | d;
        }
        Ok(val)
    }

    /// Decode a JSON string, calling `on_char(ch)` for each decoded scalar value.
    fn decode_string_streaming<F>(&mut self, mut on_char: F) -> Result<(), JsonError>
    where
        F: FnMut(char),
    {
        if self.peek() != Some(b'"') {
            return Err(self.err("expected '\"'"));
        }
        self.pos += 1;

        while let Some(b) = self.peek() {
            self.pos += 1;
            match b {
                b'"' => return Ok(()),
                b'\\' => {
                    let esc = self.peek().ok_or_else(|| self.err("unterminated escape"))?;
                    self.pos += 1;
                    let ch = match esc {
                        b'"' => '"',
                        b'\\' => '\\',
                        b'/' => '/',
                        b'b' => '\x08',
                        b'f' => '\x0c',
                        b'n' => '\n',
                        b'r' => '\r',
                        b't' => '\t',
                        b'u' => {
                            let code = self.next_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                if self.peek() != Some(b'\\') {
                                    return Err(self.err("missing low surrogate"));
                                }
                                self.pos += 1;
                                if self.peek() != Some(b'u') {
                                    return Err(self.err("expected \\u for low surrogate"));
                                }
                                self.pos += 1;
                                let low = self.next_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(self.err("invalid low surrogate"));
                                }
                                let scalar = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                char::from_u32(scalar)
                                    .ok_or_else(|| self.err("invalid surrogate scalar"))?
                            } else if (0xDC00..=0xDFFF).contains(&code) {
                                return Err(self.err("unpaired low surrogate"));
                            } else {
                                char::from_u32(u32::from(code))
                                    .ok_or_else(|| self.err("invalid unicode escape"))?
                            }
                        }
                        _ => return Err(self.err("invalid escape character")),
                    };
                    on_char(ch);
                }
                c if c < 0x20 => return Err(self.err("unescaped control character in string")),
                c if c < 0x80 => on_char(c as char),
                _ => {
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| self.err("invalid UTF-8 in string"))?;
                    let ch = rest
                        .chars()
                        .next()
                        .ok_or_else(|| self.err("invalid UTF-8 char"))?;
                    self.pos = start + ch.len_utf8();
                    on_char(ch);
                }
            }
        }
        Err(self.err("unterminated string"))
    }

    fn scan_string_into<const N: usize>(
        &mut self,
        keep_prefix: bool,
    ) -> Result<KeyBuf<N>, JsonError> {
        let mut buf = [0u8; N];
        let mut len = 0usize;
        let mut overflow = false;
        self.decode_string_streaming(|ch| {
            let mut tmp = [0u8; 4];
            let s = ch.encode_utf8(&mut tmp).as_bytes();
            if !overflow && len + s.len() <= N {
                buf[len..len + s.len()].copy_from_slice(s);
                len += s.len();
            } else {
                overflow = true;
            }
        })?;
        Ok(KeyBuf {
            buf,
            len,
            overflow: if keep_prefix { false } else { overflow },
        })
    }

    fn skip_string(&mut self) -> Result<(), JsonError> {
        self.decode_string_streaming(|_| {})?;
        self.stats.skipped_strings += 1;
        Ok(())
    }

    fn expect_lit(&mut self, lit: &[u8]) -> Result<(), JsonError> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(())
        } else {
            Err(self.err("invalid literal"))
        }
    }

    fn read_number_slice(&mut self) -> Result<&'a str, JsonError> {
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
            _ => return Err(self.err("invalid number")),
        }
        if self.peek() == Some(b'.') {
            self.pos += 1;
            if !matches!(self.peek(), Some(b'0'..=b'9')) {
                return Err(self.err("expected digit after decimal point"));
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
                return Err(self.err("expected digit in exponent"));
            }
            while matches!(self.peek(), Some(b'0'..=b'9')) {
                self.pos += 1;
            }
        }
        std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| self.err("invalid number bytes"))
    }

    pub fn read_i64_or_skip(&mut self, depth: usize) -> Result<Option<i64>, JsonError> {
        self.skip_ws();
        match self.peek() {
            Some(b'-' | b'0'..=b'9') => {
                let slice = self.read_number_slice()?;
                if let Ok(n) = slice.parse::<i64>() {
                    return Ok(Some(n));
                }
                let f = slice
                    .parse::<f64>()
                    .map_err(|_| self.err("number out of range"))?;
                if !f.is_finite() {
                    return Err(self.err("non-finite number"));
                }
                if f >= i64::MIN as f64 && f <= i64::MAX as f64 {
                    Ok(Some(f.trunc() as i64))
                } else {
                    Ok(None)
                }
            }
            _ => {
                self.skip_value(depth)?;
                Ok(None)
            }
        }
    }

    pub fn read_u64_or_skip(&mut self, depth: usize) -> Result<Option<u64>, JsonError> {
        let Some(n) = self.read_i64_or_skip(depth)? else {
            return Ok(None);
        };
        if n >= 0 { Ok(Some(n as u64)) } else { Ok(None) }
    }

    pub fn read_bool_or_skip(&mut self, depth: usize) -> Result<Option<bool>, JsonError> {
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

    /// Read a short string into a fixed stack buffer with ZERO heap allocations.
    pub fn read_small_str_or_skip<const N: usize>(
        &mut self,
        depth: usize,
    ) -> Result<Option<KeyBuf<N>>, JsonError> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            self.skip_value(depth)?;
            return Ok(None);
        }
        let kb = self.scan_string_into::<N>(false)?;
        Ok(Some(kb))
    }

    /// Read ONLY the filename basename of a path string into a stack buffer with ZERO heap
    /// allocation for directory prefixes. Trailing separators are ignored.
    pub fn read_basename_or_skip(
        &mut self,
        depth: usize,
        max_chars: usize,
    ) -> Result<Option<String>, JsonError> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            self.skip_value(depth)?;
            return Ok(None);
        }
        let mut buf = [0u8; 256];
        let mut len = 0usize;
        let mut saw_non_sep = false;
        let mut reset_next = false;

        self.decode_string_streaming(|ch| {
            if ch == '/' || ch == '\\' {
                if saw_non_sep {
                    reset_next = true;
                }
                return;
            }
            if reset_next {
                len = 0;
                reset_next = false;
            }
            saw_non_sep = true;
            if ch.is_control() {
                return;
            }
            let mut tmp = [0u8; 4];
            let s = ch.encode_utf8(&mut tmp).as_bytes();
            if len + s.len() <= buf.len() {
                buf[len..len + s.len()].copy_from_slice(s);
                len += s.len();
            }
        })?;

        let Ok(raw) = std::str::from_utf8(&buf[..len]) else {
            return Ok(None);
        };
        let trimmed = raw.trim();
        if trimmed.is_empty() {
            return Ok(None);
        }
        let clean: String = trimmed.chars().take(max_chars).collect();
        if clean.is_empty() {
            Ok(None)
        } else {
            self.stats.allocated_strings += 1;
            Ok(Some(clean))
        }
    }

    /// Read a bounded string (for allowlisted fields like `cwd`, `title`, `monitor`).
    pub fn read_bounded_string_or_skip(
        &mut self,
        depth: usize,
        max_chars: usize,
    ) -> Result<Option<String>, JsonError> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            self.skip_value(depth)?;
            return Ok(None);
        }
        let mut out = String::new();
        let mut count = 0usize;
        self.decode_string_streaming(|ch| {
            if count < max_chars && !ch.is_control() {
                out.push(ch);
                count += 1;
            }
        })?;
        self.stats.allocated_strings += 1;
        Ok(Some(out))
    }

    /// Validate and capture the exact raw JSON source slice of the next value (zero string decoding).
    pub fn capture_raw_value(&mut self, depth: usize) -> Result<&'a str, JsonError> {
        self.skip_ws();
        let start = self.pos;
        self.skip_value(depth)?;
        let end = self.pos;
        std::str::from_utf8(&self.bytes[start..end])
            .map_err(|_| self.err("invalid UTF-8 in raw value"))
    }

    /// Validate and skip any JSON value without allocating strings or containers.
    pub fn skip_value(&mut self, depth: usize) -> Result<(), JsonError> {
        if depth > MAX_DEPTH {
            return Err(self.err("maximum JSON nesting depth exceeded"));
        }
        self.skip_ws();
        let first = self
            .peek()
            .ok_or_else(|| self.err("unexpected end of input"))?;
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
                        return Err(self.err("expected ':' after object key"));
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
                        _ => return Err(self.err("expected ',' or '}' in object")),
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
                        _ => return Err(self.err("expected ',' or ']' in array")),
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
                    .map_err(|_| self.err("number out of range"))?;
                if !n.is_finite() {
                    return Err(self.err("non-finite number"));
                }
                Ok(())
            }
            _ => Err(self.err("unexpected token")),
        }
    }

    /// Walk a JSON object using a fixed stack buffer of size `K` for keys (zero heap allocations).
    pub fn scan_object_keyed<const K: usize, F>(
        &mut self,
        depth: usize,
        mut visit: F,
    ) -> Result<(), JsonError>
    where
        F: FnMut(&KeyBuf<K>, &mut Self) -> Result<bool, JsonError>,
    {
        if depth > MAX_DEPTH {
            return Err(self.err("maximum JSON nesting depth exceeded"));
        }
        self.skip_ws();
        if self.peek() != Some(b'{') {
            return Err(self.err("expected JSON object"));
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            self.skip_ws();
            let key = self.scan_string_into::<K>(false)?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':' after object key"));
            }
            self.pos += 1;
            let consumed = visit(&key, self)?;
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
                _ => return Err(self.err("expected ',' or '}' in object")),
            }
        }
    }

    /// Walk a JSON object with 32-byte stack keys (convenience wrapper).
    pub fn scan_object<F>(&mut self, depth: usize, mut visit: F) -> Result<(), JsonError>
    where
        F: FnMut(Option<&str>, &mut Self) -> Result<bool, JsonError>,
    {
        self.scan_object_keyed::<32, _>(depth, |key, scanner| visit(key.as_str(), scanner))
    }

    /// Walk a JSON array calling `visit(scanner)` for each element.
    pub fn scan_array<F>(&mut self, depth: usize, mut visit: F) -> Result<(), JsonError>
    where
        F: FnMut(&mut Self) -> Result<bool, JsonError>,
    {
        if depth > MAX_DEPTH {
            return Err(self.err("maximum JSON nesting depth exceeded"));
        }
        self.skip_ws();
        if self.peek() != Some(b'[') {
            return Err(self.err("expected JSON array"));
        }
        self.pos += 1;
        self.skip_ws();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(());
        }
        loop {
            let consumed = visit(self)?;
            if !consumed {
                self.skip_value(depth + 1)?;
            }
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(());
                }
                _ => return Err(self.err("expected ',' or ']' in array")),
            }
        }
    }
}
