//! Zero-dependency RFC-8259 streaming JSON scanner and string escaper.
//!
//! Generic DOM tree parsing (`JsonValue` / `parse`) is strictly `#[cfg(test)]`-only so production
//! usage parsers cannot accidentally materialize disallowed JSON strings on the heap.

use std::fmt;

const MAX_DEPTH: usize = 64;

#[cfg(test)]
#[allow(dead_code)]
#[derive(Clone, Debug, PartialEq)]
pub enum JsonValue {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<JsonValue>),
    Object(Vec<(String, JsonValue)>),
}

#[cfg(test)]
#[allow(dead_code)]
impl JsonValue {
    pub fn as_object(&self) -> Option<&[(String, JsonValue)]> {
        match self {
            Self::Object(entries) => Some(entries),
            _ => None,
        }
    }

    pub fn as_array(&self) -> Option<&[JsonValue]> {
        match self {
            Self::Array(items) => Some(items),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Self::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_f64(&self) -> Option<f64> {
        match self {
            Self::Number(n) if n.is_finite() => Some(*n),
            _ => None,
        }
    }

    pub fn as_i64(&self) -> Option<i64> {
        let n = self.as_f64()?;
        if n >= i64::MIN as f64 && n <= i64::MAX as f64 {
            Some(n.trunc() as i64)
        } else {
            None
        }
    }

    pub fn as_u64(&self) -> Option<u64> {
        let n = self.as_f64()?;
        if n >= 0.0 && n <= u64::MAX as f64 {
            Some(n.trunc() as u64)
        } else {
            None
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Self::Bool(b) => Some(*b),
            _ => None,
        }
    }

    pub fn get(&self, key: &str) -> Option<&JsonValue> {
        self.as_object()?
            .iter()
            .rev()
            .find(|(k, _)| k == key)
            .map(|(_, v)| v)
    }

    pub fn get_str(&self, key: &str) -> Option<&str> {
        self.get(key)?.as_str()
    }

    pub fn get_f64(&self, key: &str) -> Option<f64> {
        self.get(key)?.as_f64()
    }

    pub fn get_u64(&self, key: &str) -> Option<u64> {
        self.get(key)?.as_u64()
    }

    pub fn get_bool(&self, key: &str) -> Option<bool> {
        self.get(key)?.as_bool()
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct JsonError {
    pub offset: usize,
    pub message: &'static str,
}

impl fmt::Display for JsonError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "JSON error at byte {}: {}", self.offset, self.message)
    }
}

impl std::error::Error for JsonError {}

#[cfg(test)]
pub fn parse(input: &str) -> Result<JsonValue, JsonError> {
    let mut parser = Parser {
        bytes: input.as_bytes(),
        pos: 0,
    };
    parser.skip_ws();
    let value = parser.parse_value(0)?;
    parser.skip_ws();
    if parser.pos != parser.bytes.len() {
        return Err(parser.err("trailing characters after JSON value"));
    }
    Ok(value)
}

/// Escape a string as a JSON string literal (including surrounding quotes).
pub fn quote_string(s: &str) -> String {
    let mut out = String::with_capacity(s.len() + 2);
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
                use std::fmt::Write;
                let _ = write!(out, "\\u{:04x}", c as u32);
            }
            c => out.push(c),
        }
    }
    out.push('"');
    out
}

#[cfg(test)]
#[allow(dead_code)]
pub fn stringify(value: &JsonValue) -> String {
    let mut out = String::new();
    write_json(value, &mut out);
    out
}

#[cfg(test)]
#[allow(dead_code)]
fn write_json(value: &JsonValue, out: &mut String) {
    match value {
        JsonValue::Null => out.push_str("null"),
        JsonValue::Bool(true) => out.push_str("true"),
        JsonValue::Bool(false) => out.push_str("false"),
        JsonValue::Number(n) => {
            if n.is_finite() {
                if n.fract() == 0.0 && *n >= i64::MIN as f64 && *n <= i64::MAX as f64 {
                    out.push_str(&(*n as i64).to_string());
                } else {
                    out.push_str(&n.to_string());
                }
            } else {
                out.push_str("null");
            }
        }
        JsonValue::String(s) => out.push_str(&quote_string(s)),
        JsonValue::Array(items) => {
            out.push('[');
            for (idx, item) in items.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                write_json(item, out);
            }
            out.push(']');
        }
        JsonValue::Object(entries) => {
            out.push('{');
            for (idx, (k, v)) in entries.iter().enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&quote_string(k));
                out.push(':');
                write_json(v, out);
            }
            out.push('}');
        }
    }
}

#[cfg(test)]
struct Parser<'a> {
    bytes: &'a [u8],
    pos: usize,
}

#[cfg(test)]
impl<'a> Parser<'a> {
    fn err(&self, message: &'static str) -> JsonError {
        JsonError {
            offset: self.pos,
            message,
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

    fn parse_value(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        if depth > MAX_DEPTH {
            return Err(self.err("maximum JSON nesting depth exceeded"));
        }
        self.skip_ws();
        let first = self.peek().ok_or_else(|| self.err("unexpected end of input"))?;
        match first {
            b'{' => self.parse_object(depth + 1),
            b'[' => self.parse_array(depth + 1),
            b'"' => self.parse_string().map(JsonValue::String),
            b't' => self.expect_literal(b"true", JsonValue::Bool(true)),
            b'f' => self.expect_literal(b"false", JsonValue::Bool(false)),
            b'n' => self.expect_literal(b"null", JsonValue::Null),
            b'-' | b'0'..=b'9' => self.parse_number(),
            _ => Err(self.err("unexpected token")),
        }
    }

    fn expect_literal(&mut self, lit: &[u8], val: JsonValue) -> Result<JsonValue, JsonError> {
        if self.bytes.get(self.pos..self.pos + lit.len()) == Some(lit) {
            self.pos += lit.len();
            Ok(val)
        } else {
            Err(self.err("invalid literal"))
        }
    }

    fn parse_object(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '{'
        self.skip_ws();
        let mut entries = Vec::new();
        if self.peek() == Some(b'}') {
            self.pos += 1;
            return Ok(JsonValue::Object(entries));
        }
        loop {
            self.skip_ws();
            if self.peek() != Some(b'"') {
                return Err(self.err("expected object key string"));
            }
            let key = self.parse_string()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':' after object key"));
            }
            self.pos += 1;
            let value = self.parse_value(depth)?;
            entries.push((key, value));
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b'}') => {
                    self.pos += 1;
                    return Ok(JsonValue::Object(entries));
                }
                _ => return Err(self.err("expected ',' or '}' in object")),
            }
        }
    }

    fn parse_array(&mut self, depth: usize) -> Result<JsonValue, JsonError> {
        self.pos += 1; // '['
        self.skip_ws();
        let mut items = Vec::new();
        if self.peek() == Some(b']') {
            self.pos += 1;
            return Ok(JsonValue::Array(items));
        }
        loop {
            let value = self.parse_value(depth)?;
            items.push(value);
            self.skip_ws();
            match self.peek() {
                Some(b',') => self.pos += 1,
                Some(b']') => {
                    self.pos += 1;
                    return Ok(JsonValue::Array(items));
                }
                _ => return Err(self.err("expected ',' or ']' in array")),
            }
        }
    }

    fn parse_string(&mut self) -> Result<String, JsonError> {
        self.pos += 1; // opening '"'
        let mut out = String::new();
        while self.pos < self.bytes.len() {
            let b = self.bytes[self.pos];
            self.pos += 1;
            match b {
                b'"' => return Ok(out),
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| self.err("unterminated escape sequence"))?;
                    self.pos += 1;
                    match esc {
                        b'"' => out.push('"'),
                        b'\\' => out.push('\\'),
                        b'/' => out.push('/'),
                        b'b' => out.push('\u{0008}'),
                        b'f' => out.push('\u{000C}'),
                        b'n' => out.push('\n'),
                        b'r' => out.push('\r'),
                        b't' => out.push('\t'),
                        b'u' => {
                            let code = self.parse_hex4()?;
                            if (0xD800..=0xDBFF).contains(&code) {
                                // UTF-16 surrogate pair
                                if self.bytes.get(self.pos..self.pos + 2) != Some(b"\\u") {
                                    return Err(self.err("missing low surrogate escape"));
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
                                if !(0xDC00..=0xDFFF).contains(&low) {
                                    return Err(self.err("invalid low surrogate"));
                                }
                                let scalar = 0x10000
                                    + (((u32::from(code) - 0xD800) << 10)
                                        | (u32::from(low) - 0xDC00));
                                let ch = char::from_u32(scalar)
                                    .ok_or_else(|| self.err("invalid surrogate scalar"))?;
                                out.push(ch);
                            } else {
                                let ch = char::from_u32(u32::from(code))
                                    .ok_or_else(|| self.err("invalid unicode escape"))?;
                                out.push(ch);
                            }
                        }
                        _ => return Err(self.err("invalid escape character")),
                    }
                }
                c if c < 0x20 => return Err(self.err("unescaped control character in string")),
                _ => {
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| self.err("invalid UTF-8 in string"))?;
                    let ch = rest
                        .chars()
                        .next()
                        .ok_or_else(|| self.err("invalid UTF-8 char"))?;
                    out.push(ch);
                    self.pos = start + ch.len_utf8();
                }
            }
        }
        Err(self.err("unterminated string"))
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| self.err("short unicode escape"))?;
        let text = std::str::from_utf8(slice).map_err(|_| self.err("invalid hex escape"))?;
        let val = u16::from_str_radix(text, 16).map_err(|_| self.err("invalid hex digits"))?;
        self.pos += 4;
        Ok(val)
    }

    fn parse_number(&mut self) -> Result<JsonValue, JsonError> {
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
        let slice = std::str::from_utf8(&self.bytes[start..self.pos])
            .map_err(|_| self.err("invalid number bytes"))?;
        let n = slice
            .parse::<f64>()
            .map_err(|_| self.err("number out of range"))?;
        if !n.is_finite() {
            return Err(self.err("non-finite number"));
        }
        Ok(JsonValue::Number(n))
    }
}

// -----------------------------------------------------------------------------
// Zero-allocation field-selective streaming JSON scanner
// -----------------------------------------------------------------------------

/// Telemetry counters proving disallowed fields were skipped without heap string allocation.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct ScanStats {
    pub allocated_strings: usize,
    pub skipped_strings: usize,
    pub skipped_containers: usize,
}

impl ScanStats {
    pub fn accumulate(&mut self, other: Self) {
        self.allocated_strings += other.allocated_strings;
        self.skipped_strings += other.skipped_strings;
        self.skipped_containers += other.skipped_containers;
    }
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

/// Streaming RFC-8259 JSON scanner that extracts only allowlisted scalar/nested fields and skips
/// all disallowed strings, objects, and arrays directly on `&[u8]` without allocating `String`s.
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

    pub fn finish(&mut self) -> Result<(), JsonError> {
        self.skip_ws();
        if self.pos != self.bytes.len() {
            return Err(self.err("trailing characters after JSON value"));
        }
        Ok(())
    }

    fn parse_hex4(&mut self) -> Result<u16, JsonError> {
        let slice = self
            .bytes
            .get(self.pos..self.pos + 4)
            .ok_or_else(|| self.err("short unicode escape"))?;
        let text = std::str::from_utf8(slice).map_err(|_| self.err("invalid hex escape"))?;
        let val = u16::from_str_radix(text, 16).map_err(|_| self.err("invalid hex digits"))?;
        self.pos += 4;
        Ok(val)
    }

    fn scan_string_into(&mut self, buf: Option<&mut [u8]>) -> Result<Option<usize>, JsonError> {
        self.scan_string_into_mode(buf, false)
    }

    fn scan_string_into_mode(
        &mut self,
        buf: Option<&mut [u8]>,
        allow_truncate: bool,
    ) -> Result<Option<usize>, JsonError> {
        if self.peek() != Some(b'"') {
            return Err(self.err("expected string"));
        }
        self.pos += 1;
        let mut out = buf;
        let mut len = 0usize;
        let mut overflow = false;

        let push_byte = |b: u8, out: &mut Option<&mut [u8]>, len: &mut usize, overflow: &mut bool| {
            if let Some(dst) = out.as_deref_mut() {
                if !*overflow && *len < dst.len() {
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
                if !*overflow && *len + enc.len() <= dst.len() {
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
                    return Ok(if out.is_some() && (!overflow || allow_truncate) {
                        Some(len)
                    } else {
                        None
                    });
                }
                b'\\' => {
                    let esc = *self
                        .bytes
                        .get(self.pos)
                        .ok_or_else(|| self.err("unterminated escape sequence"))?;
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
                                    return Err(self.err("missing low surrogate escape"));
                                }
                                self.pos += 2;
                                let low = self.parse_hex4()?;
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
                            };
                            push_char(ch, &mut out, &mut len, &mut overflow);
                        }
                        _ => return Err(self.err("invalid escape character")),
                    }
                }
                c if c < 0x20 => return Err(self.err("unescaped control character in string")),
                c if c < 0x80 => push_byte(c, &mut out, &mut len, &mut overflow),
                _ => {
                    let start = self.pos - 1;
                    let rest = std::str::from_utf8(&self.bytes[start..])
                        .map_err(|_| self.err("invalid UTF-8 in string"))?;
                    let ch = rest
                        .chars()
                        .next()
                        .ok_or_else(|| self.err("invalid UTF-8 char"))?;
                    self.pos = start + ch.len_utf8();
                    push_char(ch, &mut out, &mut len, &mut overflow);
                }
            }
        }
        Err(self.err("unterminated string"))
    }

    fn read_key(&mut self) -> Result<KeyToken, JsonError> {
        let mut buf = [0u8; 32];
        match self.scan_string_into(Some(&mut buf))? {
            Some(len) => Ok(KeyToken::Short { buf, len }),
            None => Ok(KeyToken::Other),
        }
    }

    fn skip_string(&mut self) -> Result<(), JsonError> {
        self.scan_string_into(None)?;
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

    pub fn read_f64_or_skip(&mut self, depth: usize) -> Result<Option<f64>, JsonError> {
        self.skip_ws();
        match self.peek() {
            Some(b'-' | b'0'..=b'9') => {
                let slice = self.read_number_slice()?;
                let n = slice
                    .parse::<f64>()
                    .map_err(|_| self.err("number out of range"))?;
                if !n.is_finite() {
                    return Err(self.err("non-finite number"));
                }
                Ok(Some(n))
            }
            _ => {
                self.skip_value(depth)?;
                Ok(None)
            }
        }
    }

    pub fn read_u64_or_skip(&mut self, depth: usize) -> Result<Option<u64>, JsonError> {
        let Some(n) = self.read_f64_or_skip(depth)? else {
            return Ok(None);
        };
        if n >= 0.0 && n <= u64::MAX as f64 {
            Ok(Some(n.trunc() as u64))
        } else {
            Ok(None)
        }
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

    /// Read a short string into a caller-provided stack buffer with ZERO heap allocation.
    pub fn read_small_str_or_skip<const N: usize>(
        &mut self,
        depth: usize,
        buf: &mut [u8; N],
    ) -> Result<Option<usize>, JsonError> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            self.skip_value(depth)?;
            return Ok(None);
        }
        self.scan_string_into(Some(buf))
    }

    /// Read up to `N` UTF-8 bytes of a string into a caller-provided stack buffer with ZERO heap
    /// allocation, still validating and skipping any remaining characters through the closing `"`.
    pub fn read_prefix_str_or_skip<const N: usize>(
        &mut self,
        depth: usize,
        buf: &mut [u8; N],
    ) -> Result<Option<usize>, JsonError> {
        self.skip_ws();
        if self.peek() != Some(b'"') {
            self.skip_value(depth)?;
            return Ok(None);
        }
        self.scan_string_into_mode(Some(buf), true)
    }

    /// Read a timestamp (epoch seconds/ms number OR ISO-8601 string) without heap allocation.
    pub fn read_timestamp_epoch_or_skip(&mut self, depth: usize) -> Result<Option<i64>, JsonError> {
        self.skip_ws();
        match self.peek() {
            Some(b'-' | b'0'..=b'9') => {
                let slice = self.read_number_slice()?;
                if let Ok(n) = slice.parse::<i64>() {
                    return Ok(crate::time::normalize_epoch_secs(n));
                }
                let f = slice
                    .parse::<f64>()
                    .map_err(|_| self.err("number out of range"))?;
                if !f.is_finite() {
                    return Err(self.err("non-finite number"));
                }
                if f >= i64::MIN as f64 && f <= i64::MAX as f64 {
                    Ok(crate::time::normalize_epoch_secs(f.trunc() as i64))
                } else {
                    Ok(None)
                }
            }
            Some(b'"') => {
                let mut buf = [0u8; 64];
                if let Some(len) = self.scan_string_into(Some(&mut buf))?
                    && let Ok(s) = std::str::from_utf8(&buf[..len])
                {
                    let trimmed = s.trim();
                    if let Ok(n) = trimmed.parse::<i64>() {
                        return Ok(crate::time::normalize_epoch_secs(n));
                    }
                    return Ok(crate::time::parse_iso8601_epoch(trimmed));
                }
                Ok(None)
            }
            _ => {
                self.skip_value(depth)?;
                Ok(None)
            }
        }
    }

    /// Read an allowlisted bounded string (e.g. `model.display_name`).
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
            if clean.chars().count() >= max_chars {
                break;
            }
            if !ch.is_control() {
                clean.push(ch);
            }
        }
        if clean.is_empty() {
            Ok(None)
        } else {
            self.stats.allocated_strings += 1;
            Ok(Some(clean))
        }
    }

    /// Validate and skip any JSON value without allocating strings or containers.
    pub fn skip_value(&mut self, depth: usize) -> Result<(), JsonError> {
        if depth > MAX_DEPTH {
            return Err(self.err("maximum JSON nesting depth exceeded"));
        }
        self.skip_ws();
        let first = self.peek().ok_or_else(|| self.err("unexpected end of input"))?;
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

    /// Walk a JSON object calling `visit(key, scanner)` for each entry.
    /// Returning `Ok(false)` instructs the scanner to skip the value without allocating.
    pub fn scan_object<F>(&mut self, depth: usize, mut visit: F) -> Result<(), JsonError>
    where
        F: FnMut(Option<&str>, &mut Self) -> Result<bool, JsonError>,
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
            let key = self.read_key()?;
            self.skip_ws();
            if self.peek() != Some(b':') {
                return Err(self.err("expected ':' after object key"));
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
                _ => return Err(self.err("expected ',' or '}' in object")),
            }
        }
    }

    /// Walk a JSON array calling `visit(scanner)` for each element.
    /// Returning `Ok(false)` instructs the scanner to skip the element without allocating.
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
