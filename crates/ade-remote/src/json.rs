//! Minimal bounded JSON value type with a parser and a writer (RFC 8259).
//!
//! Remote messages come from another device, so everything here is bounded: input size, nesting
//! depth and number handling are limited and malformed input only returns `Err` (no panics).

#[derive(Clone, Debug, PartialEq)]
pub enum Value {
    Null,
    Bool(bool),
    Number(f64),
    String(String),
    Array(Vec<Value>),
    Object(Vec<(String, Value)>),
}

/// Largest integer that is unambiguous as an f64 (2^53 - 1, like JavaScript's MAX_SAFE_INTEGER).
/// Larger values are rejected: 2^53 + 1 would silently round to 2^53.
pub const MAX_SAFE_INTEGER: u64 = (1 << 53) - 1;
const MAX_DEPTH: usize = 32;

/// Parse error. Position and cause are intentionally not reported: the input is foreign content.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct JsonError;

impl Value {
    pub fn str(s: impl Into<String>) -> Value {
        Value::String(s.into())
    }

    pub fn uint(n: u64) -> Value {
        Value::Number(n as f64)
    }

    pub fn object(entries: Vec<(&str, Value)>) -> Value {
        Value::Object(entries.into_iter().map(|(k, v)| (k.to_owned(), v)).collect())
    }

    pub fn get(&self, key: &str) -> Option<&Value> {
        match self {
            Value::Object(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
            _ => None,
        }
    }

    pub fn as_str(&self) -> Option<&str> {
        match self {
            Value::String(s) => Some(s),
            _ => None,
        }
    }

    pub fn as_bool(&self) -> Option<bool> {
        match self {
            Value::Bool(b) => Some(*b),
            _ => None,
        }
    }

    /// A non-negative whole number that fits exactly in an f64.
    pub fn as_u64(&self) -> Option<u64> {
        match self {
            Value::Number(n)
                if n.is_finite() && *n >= 0.0 && n.fract() == 0.0 && *n <= MAX_SAFE_INTEGER as f64 =>
            {
                Some(*n as u64)
            }
            _ => None,
        }
    }
}

/// Parse `input`, refusing anything larger than `max_bytes`.
pub fn parse(input: &str, max_bytes: usize) -> Result<Value, JsonError> {
    if input.len() > max_bytes {
        return Err(JsonError);
    }
    let mut p = Parser {
        b: input.as_bytes(),
        pos: 0,
    };
    p.ws();
    let v = p.value(0).map_err(|()| JsonError)?;
    p.ws();
    if p.pos != p.b.len() {
        return Err(JsonError);
    }
    Ok(v)
}

struct Parser<'a> {
    b: &'a [u8],
    pos: usize,
}

impl Parser<'_> {
    fn ws(&mut self) {
        while self.pos < self.b.len() && matches!(self.b[self.pos], b' ' | b'\t' | b'\n' | b'\r') {
            self.pos += 1;
        }
    }

    fn peek(&self) -> Option<u8> {
        self.b.get(self.pos).copied()
    }

    fn lit(&mut self, s: &str) -> Result<(), ()> {
        if self.b[self.pos..].starts_with(s.as_bytes()) {
            self.pos += s.len();
            Ok(())
        } else {
            Err(())
        }
    }

    fn value(&mut self, depth: usize) -> Result<Value, ()> {
        if depth > MAX_DEPTH {
            return Err(());
        }
        match self.peek().ok_or(())? {
            b'n' => self.lit("null").map(|()| Value::Null),
            b't' => self.lit("true").map(|()| Value::Bool(true)),
            b'f' => self.lit("false").map(|()| Value::Bool(false)),
            b'"' => self.string().map(Value::String),
            b'[' => {
                self.pos += 1;
                let mut items = Vec::new();
                self.ws();
                if self.peek() == Some(b']') {
                    self.pos += 1;
                    return Ok(Value::Array(items));
                }
                loop {
                    self.ws();
                    items.push(self.value(depth + 1)?);
                    self.ws();
                    match self.peek().ok_or(())? {
                        b',' => self.pos += 1,
                        b']' => {
                            self.pos += 1;
                            return Ok(Value::Array(items));
                        }
                        _ => return Err(()),
                    }
                }
            }
            b'{' => {
                self.pos += 1;
                let mut items: Vec<(String, Value)> = Vec::new();
                self.ws();
                if self.peek() == Some(b'}') {
                    self.pos += 1;
                    return Ok(Value::Object(items));
                }
                loop {
                    self.ws();
                    if self.peek() != Some(b'"') {
                        return Err(());
                    }
                    let key = self.string()?;
                    // A repeated key is ambiguous; refuse it instead of picking one silently.
                    if items.iter().any(|(k, _)| *k == key) {
                        return Err(());
                    }
                    self.ws();
                    if self.peek() != Some(b':') {
                        return Err(());
                    }
                    self.pos += 1;
                    self.ws();
                    let v = self.value(depth + 1)?;
                    items.push((key, v));
                    self.ws();
                    match self.peek().ok_or(())? {
                        b',' => self.pos += 1,
                        b'}' => {
                            self.pos += 1;
                            return Ok(Value::Object(items));
                        }
                        _ => return Err(()),
                    }
                }
            }
            b'-' | b'0'..=b'9' => self.number(),
            _ => Err(()),
        }
    }

    fn number(&mut self) -> Result<Value, ()> {
        let start = self.pos;
        while self.pos < self.b.len()
            && matches!(self.b[self.pos], b'-' | b'+' | b'.' | b'e' | b'E' | b'0'..=b'9')
        {
            self.pos += 1;
        }
        std::str::from_utf8(&self.b[start..self.pos])
            .ok()
            .and_then(|s| s.parse::<f64>().ok())
            .filter(|n| n.is_finite())
            .map(Value::Number)
            .ok_or(())
    }

    fn hex4(&mut self) -> Result<u32, ()> {
        if self.pos + 4 > self.b.len() {
            return Err(());
        }
        let s = std::str::from_utf8(&self.b[self.pos..self.pos + 4]).map_err(|_| ())?;
        let v = u32::from_str_radix(s, 16).map_err(|_| ())?;
        self.pos += 4;
        Ok(v)
    }

    fn string(&mut self) -> Result<String, ()> {
        self.pos += 1; // opening quote
        let mut out: Vec<u8> = Vec::new();
        loop {
            let c = *self.b.get(self.pos).ok_or(())?;
            self.pos += 1;
            match c {
                b'"' => return String::from_utf8(out).map_err(|_| ()),
                b'\\' => {
                    let e = *self.b.get(self.pos).ok_or(())?;
                    self.pos += 1;
                    match e {
                        b'"' => out.push(b'"'),
                        b'\\' => out.push(b'\\'),
                        b'/' => out.push(b'/'),
                        b'b' => out.push(8),
                        b'f' => out.push(12),
                        b'n' => out.push(b'\n'),
                        b'r' => out.push(b'\r'),
                        b't' => out.push(b'\t'),
                        b'u' => {
                            let hi = self.hex4()?;
                            let cp = if (0xD800..0xDC00).contains(&hi) {
                                if self.b[self.pos..].starts_with(b"\\u") {
                                    self.pos += 2;
                                    let lo = self.hex4()?;
                                    if !(0xDC00..0xE000).contains(&lo) {
                                        return Err(());
                                    }
                                    0x10000 + ((hi - 0xD800) << 10) + (lo - 0xDC00)
                                } else {
                                    return Err(());
                                }
                            } else {
                                hi
                            };
                            let ch = char::from_u32(cp).ok_or(())?;
                            let mut tmp = [0u8; 4];
                            out.extend_from_slice(ch.encode_utf8(&mut tmp).as_bytes());
                        }
                        _ => return Err(()),
                    }
                }
                0..=0x1f => return Err(()),
                _ => out.push(c),
            }
        }
    }
}

/// Serialise `value` as compact JSON.
pub fn to_string(value: &Value) -> String {
    let mut out = String::new();
    write_value(value, &mut out);
    out
}

fn write_value(value: &Value, out: &mut String) {
    match value {
        Value::Null => out.push_str("null"),
        Value::Bool(true) => out.push_str("true"),
        Value::Bool(false) => out.push_str("false"),
        Value::Number(n) => {
            if !n.is_finite() {
                out.push_str("null");
            } else if n.fract() == 0.0 && n.abs() <= MAX_SAFE_INTEGER as f64 {
                out.push_str(&(*n as i64).to_string());
            } else {
                out.push_str(&n.to_string());
            }
        }
        Value::String(s) => write_string(s, out),
        Value::Array(items) => {
            out.push('[');
            for (i, item) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_value(item, out);
            }
            out.push(']');
        }
        Value::Object(items) => {
            out.push('{');
            for (i, (k, v)) in items.iter().enumerate() {
                if i > 0 {
                    out.push(',');
                }
                write_string(k, out);
                out.push(':');
                write_value(v, out);
            }
            out.push('}');
        }
    }
}

fn write_string(s: &str, out: &mut String) {
    out.push('"');
    for ch in s.chars() {
        match ch {
            '"' => out.push_str("\\\""),
            '\\' => out.push_str("\\\\"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            c if (c as u32) < 0x20 => out.push_str(&format!("\\u{:04x}", c as u32)),
            c => out.push(c),
        }
    }
    out.push('"');
}

#[cfg(test)]
mod tests {
    use super::*;

    const BIG: usize = 1 << 20;

    #[test]
    fn round_trips_nested_values_and_unicode() {
        let text = r#"{"a":[1,true,null,"xç😀\n"],"b":{"c":-1.5}}"#;
        let v = parse(text, BIG).unwrap();
        assert_eq!(parse(&to_string(&v), BIG).unwrap(), v);
        assert_eq!(v.get("b").unwrap().get("c"), Some(&Value::Number(-1.5)));
    }

    #[test]
    fn rejects_malformed_deep_oversized_and_duplicate_key_input() {
        assert!(parse("{", BIG).is_err());
        assert!(parse(r#"{"a":1} x"#, BIG).is_err());
        assert!(parse("\"bad\ncontrol\"", BIG).is_err());
        assert!(parse(r#"{"a":1,"a":2}"#, BIG).is_err(), "duplicate keys are ambiguous");
        let deep = "[".repeat(100) + &"]".repeat(100);
        assert!(parse(&deep, BIG).is_err());
        assert!(parse(r#""aaaaaaaaaa""#, 5).is_err(), "size limit");
        assert!(parse("1e999", BIG).is_err(), "non-finite numbers");
    }

    #[test]
    fn integers_are_exact_and_bounded() {
        assert_eq!(parse("42", BIG).unwrap().as_u64(), Some(42));
        assert_eq!(parse("-1", BIG).unwrap().as_u64(), None);
        assert_eq!(parse("1.5", BIG).unwrap().as_u64(), None);
        assert_eq!(parse("9007199254740993", BIG).unwrap().as_u64(), None);
        assert_eq!(to_string(&Value::uint(9_007_199_254_740_992)), "9007199254740992");
    }

    #[test]
    fn writer_escapes_control_characters_and_quotes() {
        let s = to_string(&Value::str("a\"b\\c\u{1}\n"));
        assert_eq!(s, "\"a\\\"b\\\\c\\u0001\\n\"");
        assert_eq!(parse(&s, BIG).unwrap(), Value::str("a\"b\\c\u{1}\n"));
    }
}
