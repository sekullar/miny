//! Client for the Phoneix desktop bridge (`/bridge/*` on `127.0.0.1`, see Phoneix `BRIDGE.md`),
//! written on the standard library only: plain HTTP/1.1 to the loopback address, no TLS and no
//! dependency. The bridge token is never printed (not in `Debug`, not in errors).
//!
//! Phoneix treats the message `data` as opaque text; Miny puts an encrypted envelope in it (see
//! `relay`), so Phoneix and anything on the path only ever carry ciphertext.

use std::io::{Read, Write};
use std::net::{Ipv4Addr, SocketAddr, TcpStream};
use std::time::Duration;

use crate::json::{self, Value};

pub const APP_ID: &str = "miny";
pub const APP_NAME: &str = "Miny";
/// Phoneix limits one message to 512 KB; the same bound is applied to what we accept.
pub const MAX_DATA_BYTES: usize = 512 * 1024;
const MAX_RESPONSE_BYTES: usize = 2 * 1024 * 1024;
const MAX_MESSAGES_PER_POLL: usize = 64;
const MAX_HEADER_BYTES: usize = 16 * 1024;
const CONNECT_TIMEOUT: Duration = Duration::from_secs(2);
/// Longest wait Phoneix allows for a poll.
pub const POLL_WAIT_MS: u64 = 25_000;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BridgeError {
    /// Phoneix is not running or refused the connection.
    Unreachable,
    /// The bridge token was refused (Phoneix restarted with a new token).
    Unauthorized,
    /// Phoneix answered with another HTTP status.
    Http(u16),
    /// The answer was not what the bridge protocol describes.
    BadResponse,
    TooLarge,
}

/// Connection details read from `~/.dynbar-ecosystem/phoneix.json`.
#[derive(Clone)]
pub struct BridgeClient {
    port: u16,
    token: String,
}

impl std::fmt::Debug for BridgeClient {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("BridgeClient").field("port", &self.port).finish_non_exhaustive()
    }
}

/// A message the phone sent through Phoneix.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Incoming {
    pub id: String,
    pub data: String,
    /// The phone waits for an answer (`/bridge/reply`).
    pub wants_reply: bool,
}

/// What Phoneix says about the phone link (`GET /bridge/status`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct LinkStatus {
    pub phone_paired: bool,
    pub phone_online: bool,
    /// `Some(true/false)` once the phone decided whether Miny may use the bridge.
    pub allowed: Option<bool>,
    /// `lan`, `tailscale` or `offline` (bridge version 2).
    pub via: Option<String>,
}

impl BridgeClient {
    pub fn new(port: u16, token: impl Into<String>) -> Option<Self> {
        let token = token.into();
        (port > 0 && !token.is_empty() && !token.contains(['\r', '\n'])).then_some(Self { port, token })
    }

    /// Read port and token from the Phoneix config file contents.
    pub fn from_config(text: &str) -> Option<Self> {
        let v = json::parse(text, 64 * 1024).ok()?;
        let port = u16::try_from(v.get("port")?.as_u64()?).ok()?;
        Self::new(port, v.get("token")?.as_str()?)
    }

    pub fn status(&self) -> Result<LinkStatus, BridgeError> {
        let v = self.call("GET", "/bridge/status", None, Duration::from_secs(3))?;
        let phone = v.get("phone");
        let flag = |key: &str| phone.and_then(|p| p.get(key)).and_then(Value::as_bool).unwrap_or(false);
        let allowed = v
            .get("apps")
            .and_then(|a| a.get(APP_ID))
            .and_then(|a| a.get("allowed"))
            .and_then(Value::as_bool);
        Ok(LinkStatus {
            phone_paired: flag("paired"),
            phone_online: flag("online"),
            allowed,
            via: v.get("link").and_then(|l| l.get("via")).and_then(Value::as_str).map(str::to_owned),
        })
    }

    /// Register Miny with Phoneix (idempotent). `Ok(None)` means the phone has not decided yet.
    /// Registration is forgotten whenever Phoneix restarts, so the caller repeats it.
    pub fn register(&self) -> Result<Option<bool>, BridgeError> {
        let body = json::to_string(&Value::object(vec![
            ("app", Value::str(APP_ID)),
            ("name", Value::str(APP_NAME)),
        ]));
        let v = self.call("POST", "/bridge/register", Some(&body), Duration::from_secs(5))?;
        if v.get("phoneBridge").and_then(Value::as_bool) == Some(false) {
            return Err(BridgeError::BadResponse);
        }
        Ok(v.get("allowed").and_then(Value::as_bool))
    }

    /// Long poll for messages from the phone (up to `wait_ms`).
    pub fn poll(&self, wait_ms: u64) -> Result<Vec<Incoming>, BridgeError> {
        let wait = wait_ms.min(POLL_WAIT_MS);
        let path = format!("/bridge/poll?app={APP_ID}&wait={wait}");
        let v = self.call("GET", &path, None, Duration::from_millis(wait + 3_000))?;
        let Some(Value::Array(items)) = v.get("msgs") else {
            return Ok(Vec::new());
        };
        let mut out = Vec::new();
        for item in items.iter().take(MAX_MESSAGES_PER_POLL) {
            let (Some(id), Some(data)) =
                (item.get("id").and_then(Value::as_str), item.get("data").and_then(Value::as_str))
            else {
                continue;
            };
            if data.len() > MAX_DATA_BYTES {
                continue;
            }
            out.push(Incoming {
                id: id.to_owned(),
                data: data.to_owned(),
                wants_reply: item.get("reply").and_then(Value::as_bool).unwrap_or(false),
            });
        }
        Ok(out)
    }

    /// Answer a message that had `wants_reply`.
    pub fn reply(&self, id: &str, data: &str) -> Result<(), BridgeError> {
        if data.len() > MAX_DATA_BYTES {
            return Err(BridgeError::TooLarge);
        }
        let body = json::to_string(&Value::object(vec![
            ("id", Value::str(id)),
            ("data", Value::str(data)),
        ]));
        self.ok_call("/bridge/reply", &body)
    }

    /// Send without waiting for an answer; Phoneix keeps it for `ttl_ms` while the phone is away.
    pub fn send(&self, data: &str, ttl_ms: u64) -> Result<(), BridgeError> {
        if data.len() > MAX_DATA_BYTES {
            return Err(BridgeError::TooLarge);
        }
        let body = json::to_string(&Value::object(vec![
            ("app", Value::str(APP_ID)),
            ("data", Value::str(data)),
            ("ttlMs", Value::uint(ttl_ms.clamp(1_000, 600_000))),
        ]));
        self.ok_call("/bridge/send", &body)
    }

    fn ok_call(&self, path: &str, body: &str) -> Result<(), BridgeError> {
        let v = self.call("POST", path, Some(body), Duration::from_secs(5))?;
        if v.get("ok").and_then(Value::as_bool) == Some(true) {
            Ok(())
        } else {
            Err(BridgeError::BadResponse)
        }
    }

    fn call(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        timeout: Duration,
    ) -> Result<Value, BridgeError> {
        let (status, text) = self.http(method, path, body, timeout)?;
        match status {
            200..=299 => {}
            401 | 403 => return Err(BridgeError::Unauthorized),
            other => return Err(BridgeError::Http(other)),
        }
        let value = json::parse(&text, MAX_RESPONSE_BYTES).map_err(|_| BridgeError::BadResponse)?;
        // The bridge always answers `ok`; `ok:false` is a refusal, not data.
        if value.get("ok").and_then(Value::as_bool) == Some(false) {
            return Err(BridgeError::BadResponse);
        }
        Ok(value)
    }

    fn http(
        &self,
        method: &str,
        path: &str,
        body: Option<&str>,
        timeout: Duration,
    ) -> Result<(u16, String), BridgeError> {
        let addr = SocketAddr::from((Ipv4Addr::LOCALHOST, self.port));
        let mut stream =
            TcpStream::connect_timeout(&addr, CONNECT_TIMEOUT).map_err(|_| BridgeError::Unreachable)?;
        let _ = stream.set_read_timeout(Some(timeout));
        let _ = stream.set_write_timeout(Some(Duration::from_secs(5)));
        let body = body.unwrap_or("");
        let request = format!(
            "{method} {path} HTTP/1.1\r\nHost: 127.0.0.1:{}\r\nAuthorization: Bearer {}\r\n\
             Content-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
            self.port,
            self.token,
            body.len()
        );
        stream.write_all(request.as_bytes()).map_err(|_| BridgeError::Unreachable)?;
        read_response(&mut stream)
    }
}

/// Read one HTTP/1.1 response (Content-Length, chunked, or until close), bounded in size.
fn read_response(stream: &mut impl Read) -> Result<(u16, String), BridgeError> {
    let mut buf: Vec<u8> = Vec::new();
    let mut chunk = [0u8; 8192];
    let header_end = loop {
        if let Some(pos) = find(&buf, b"\r\n\r\n") {
            break pos;
        }
        if buf.len() > MAX_HEADER_BYTES {
            return Err(BridgeError::BadResponse);
        }
        let n = stream.read(&mut chunk).map_err(|_| BridgeError::Unreachable)?;
        if n == 0 {
            return Err(BridgeError::BadResponse);
        }
        buf.extend_from_slice(&chunk[..n]);
    };
    let head = std::str::from_utf8(&buf[..header_end]).map_err(|_| BridgeError::BadResponse)?;
    let mut lines = head.split("\r\n");
    let status: u16 = lines
        .next()
        .and_then(|l| l.split(' ').nth(1))
        .and_then(|s| s.parse().ok())
        .ok_or(BridgeError::BadResponse)?;
    let mut content_length: Option<usize> = None;
    let mut chunked = false;
    for line in lines {
        let Some((name, value)) = line.split_once(':') else { continue };
        let value = value.trim();
        if name.eq_ignore_ascii_case("content-length") {
            content_length = Some(value.parse().map_err(|_| BridgeError::BadResponse)?);
        } else if name.eq_ignore_ascii_case("transfer-encoding") && value.eq_ignore_ascii_case("chunked") {
            chunked = true;
        }
    }
    let mut body: Vec<u8> = buf[header_end + 4..].to_vec();
    let read_more = |body: &mut Vec<u8>, stream: &mut dyn Read| -> Result<bool, BridgeError> {
        let mut chunk = [0u8; 8192];
        let n = stream.read(&mut chunk).map_err(|_| BridgeError::Unreachable)?;
        body.extend_from_slice(&chunk[..n]);
        if body.len() > MAX_RESPONSE_BYTES {
            return Err(BridgeError::TooLarge);
        }
        Ok(n > 0)
    };
    let body = if chunked {
        loop {
            if let Some(decoded) = decode_chunked(&body)? {
                break decoded;
            }
            if !read_more(&mut body, stream)? {
                return Err(BridgeError::BadResponse);
            }
        }
    } else if let Some(len) = content_length {
        if len > MAX_RESPONSE_BYTES {
            return Err(BridgeError::TooLarge);
        }
        while body.len() < len {
            if !read_more(&mut body, stream)? {
                return Err(BridgeError::BadResponse);
            }
        }
        body.truncate(len);
        body
    } else {
        while read_more(&mut body, stream)? {}
        body
    };
    let text = String::from_utf8(body).map_err(|_| BridgeError::BadResponse)?;
    Ok((status, text))
}

fn find(haystack: &[u8], needle: &[u8]) -> Option<usize> {
    haystack.windows(needle.len()).position(|w| w == needle)
}

/// `Ok(None)` while more bytes are needed.
fn decode_chunked(data: &[u8]) -> Result<Option<Vec<u8>>, BridgeError> {
    let mut out = Vec::new();
    let mut pos = 0;
    loop {
        let Some(line_end) = find(&data[pos..], b"\r\n") else { return Ok(None) };
        let size_text = std::str::from_utf8(&data[pos..pos + line_end]).map_err(|_| BridgeError::BadResponse)?;
        let size_text = size_text.split(';').next().unwrap_or("").trim();
        let size = usize::from_str_radix(size_text, 16).map_err(|_| BridgeError::BadResponse)?;
        pos += line_end + 2;
        if size == 0 {
            return Ok(Some(out));
        }
        if out.len() + size > MAX_RESPONSE_BYTES {
            return Err(BridgeError::TooLarge);
        }
        if data.len() < pos + size + 2 {
            return Ok(None);
        }
        out.extend_from_slice(&data[pos..pos + size]);
        if &data[pos + size..pos + size + 2] != b"\r\n" {
            return Err(BridgeError::BadResponse);
        }
        pos += size + 2;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::{BufRead, BufReader};
    use std::net::TcpListener;
    use std::sync::mpsc;
    use std::thread;

    /// A one-shot fake Phoneix: answers each connection with the next canned response and
    /// reports the request line, headers and body it received.
    /// Request line, lower-cased headers, body.
    type Seen = (String, Vec<(String, String)>, String);

    struct Fake {
        port: u16,
        seen: mpsc::Receiver<Seen>,
    }

    fn fake(responses: Vec<Vec<u8>>) -> Fake {
        let listener = TcpListener::bind("127.0.0.1:0").unwrap();
        let port = listener.local_addr().unwrap().port();
        let (tx, rx) = mpsc::channel();
        thread::spawn(move || {
            for response in responses {
                let Ok((stream, _)) = listener.accept() else { return };
                let mut reader = BufReader::new(stream.try_clone().unwrap());
                let mut request_line = String::new();
                reader.read_line(&mut request_line).unwrap();
                let mut headers = Vec::new();
                let mut len = 0usize;
                loop {
                    let mut line = String::new();
                    reader.read_line(&mut line).unwrap();
                    let line = line.trim_end().to_owned();
                    if line.is_empty() {
                        break;
                    }
                    if let Some((k, v)) = line.split_once(':') {
                        if k.eq_ignore_ascii_case("content-length") {
                            len = v.trim().parse().unwrap();
                        }
                        headers.push((k.to_ascii_lowercase(), v.trim().to_owned()));
                    }
                }
                let mut body = vec![0u8; len];
                reader.read_exact(&mut body).unwrap();
                let _ = tx.send((request_line.trim_end().to_owned(), headers, String::from_utf8(body).unwrap()));
                let mut stream = stream;
                let _ = stream.write_all(&response);
            }
        });
        Fake { port, seen: rx }
    }

    fn ok(body: &str) -> Vec<u8> {
        format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\n\r\n{body}", body.len())
            .into_bytes()
    }

    fn client(f: &Fake) -> BridgeClient {
        BridgeClient::new(f.port, "gizli-token").unwrap()
    }

    #[test]
    fn register_sends_the_documented_request_and_reads_the_permission() {
        let f = fake(vec![ok(r#"{"ok":true,"allowed":null,"phoneBridge":true}"#), ok(r#"{"ok":true,"allowed":true,"phoneBridge":true}"#)]);
        let c = client(&f);
        assert_eq!(c.register().unwrap(), None, "phone has not decided yet");
        let (line, headers, body) = f.seen.recv().unwrap();
        assert_eq!(line, "POST /bridge/register HTTP/1.1");
        assert_eq!(body, r#"{"app":"miny","name":"Miny"}"#);
        assert!(headers.contains(&("authorization".into(), "Bearer gizli-token".into())));
        assert_eq!(c.register().unwrap(), Some(true));
    }

    #[test]
    fn an_old_phone_app_without_bridge_support_is_an_error() {
        let f = fake(vec![ok(r#"{"ok":true,"allowed":false,"phoneBridge":false}"#)]);
        assert_eq!(client(&f).register(), Err(BridgeError::BadResponse));
    }

    #[test]
    fn poll_parses_messages_and_drops_malformed_or_oversized_ones() {
        let big = "x".repeat(MAX_DATA_BYTES + 1);
        let body = format!(
            r#"{{"ok":true,"msgs":[{{"id":"m1","data":"abc","reply":true}},{{"id":"m2","data":"def"}},{{"id":"m3"}},{{"data":"zzz"}},{{"id":"m5","data":"{big}","reply":true}}]}}"#
        );
        let f = fake(vec![ok(&body)]);
        let msgs = client(&f).poll(25_000).unwrap();
        assert_eq!(
            msgs,
            vec![
                Incoming { id: "m1".into(), data: "abc".into(), wants_reply: true },
                Incoming { id: "m2".into(), data: "def".into(), wants_reply: false },
            ]
        );
        let (line, ..) = f.seen.recv().unwrap();
        assert_eq!(line, "GET /bridge/poll?app=miny&wait=25000 HTTP/1.1");
    }

    #[test]
    fn poll_wait_is_capped_and_empty_polls_are_fine() {
        let f = fake(vec![ok(r#"{"ok":true,"msgs":[]}"#), ok(r#"{"ok":true}"#)]);
        let c = client(&f);
        assert!(c.poll(10 * 60_000).unwrap().is_empty());
        assert_eq!(f.seen.recv().unwrap().0, "GET /bridge/poll?app=miny&wait=25000 HTTP/1.1");
        assert!(c.poll(0).unwrap().is_empty());
    }

    #[test]
    fn reply_and_send_use_the_documented_bodies() {
        let f = fake(vec![ok(r#"{"ok":true}"#), ok(r#"{"ok":true,"id":"x"}"#)]);
        let c = client(&f);
        c.reply("m1", "veri").unwrap();
        let (line, _, body) = f.seen.recv().unwrap();
        assert_eq!((line.as_str(), body.as_str()), ("POST /bridge/reply HTTP/1.1", r#"{"id":"m1","data":"veri"}"#));
        c.send("olay", 5).unwrap();
        let (line, _, body) = f.seen.recv().unwrap();
        assert_eq!(line, "POST /bridge/send HTTP/1.1");
        assert_eq!(body, r#"{"app":"miny","data":"olay","ttlMs":1000}"#, "ttl is clamped to the documented range");
        assert_eq!(c.reply("m1", &"x".repeat(MAX_DATA_BYTES + 1)), Err(BridgeError::TooLarge));
    }

    #[test]
    fn status_reads_link_and_permission() {
        let f = fake(vec![ok(
            r#"{"ok":true,"phone":{"paired":true,"online":true,"bridge":true},"apps":{"viola":{"allowed":true},"miny":{"allowed":false}},"link":{"via":"tailscale","rttMs":2}}"#,
        )]);
        assert_eq!(
            client(&f).status().unwrap(),
            LinkStatus { phone_paired: true, phone_online: true, allowed: Some(false), via: Some("tailscale".into()) }
        );
    }

    #[test]
    fn http_errors_are_classified_and_refusals_are_not_data() {
        let unauthorized = b"HTTP/1.1 401 Unauthorized\r\nContent-Length: 0\r\n\r\n".to_vec();
        let broken = b"HTTP/1.1 500 Oops\r\nContent-Length: 0\r\n\r\n".to_vec();
        let f = fake(vec![unauthorized, broken, ok(r#"{"ok":false,"error":"denied"}"#), ok("nonsense")]);
        let c = client(&f);
        assert_eq!(c.status(), Err(BridgeError::Unauthorized));
        assert_eq!(c.status(), Err(BridgeError::Http(500)));
        assert_eq!(c.status(), Err(BridgeError::BadResponse));
        assert_eq!(c.status(), Err(BridgeError::BadResponse));
    }

    #[test]
    fn chunked_and_close_delimited_bodies_are_understood() {
        let chunked = b"HTTP/1.1 200 OK\r\nTransfer-Encoding: chunked\r\n\r\n6\r\n{\"ok\":\r\n5\r\ntrue}\r\n0\r\n\r\n".to_vec();
        let until_close = b"HTTP/1.1 200 OK\r\nConnection: close\r\n\r\n{\"ok\":true,\"msgs\":[]}".to_vec();
        let f = fake(vec![chunked, until_close]);
        let c = client(&f);
        assert!(c.call("GET", "/x", None, Duration::from_secs(2)).is_ok());
        assert!(c.poll(0).unwrap().is_empty());
    }

    #[test]
    fn nothing_listening_is_unreachable_and_the_token_never_leaks() {
        let port = TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap().port();
        let c = BridgeClient::new(port, "cok-gizli").unwrap();
        assert_eq!(c.status(), Err(BridgeError::Unreachable));
        assert!(!format!("{c:?}").contains("cok-gizli"));
        assert!(BridgeClient::new(0, "t").is_none());
        assert!(BridgeClient::new(80, "").is_none());
        assert!(BridgeClient::new(80, "a\r\nX: y").is_none(), "no header injection through the token");
    }

    #[test]
    fn config_file_is_parsed_strictly() {
        let c = BridgeClient::from_config(r#"{"app":"phoneix","port":64311,"token":"abc","pid":1}"#).unwrap();
        assert_eq!(c.port, 64311);
        assert!(BridgeClient::from_config(r#"{"port":70000,"token":"abc"}"#).is_none());
        assert!(BridgeClient::from_config(r#"{"port":5}"#).is_none());
        assert!(BridgeClient::from_config("kirik").is_none());
    }
}
