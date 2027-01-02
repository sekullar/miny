//! Local MCP stdio bridge (`miny-room`) connecting an agent to Miny's shared room over loopback.

use std::fs;
use std::io::{self, BufRead, BufReader, Read, Write};
use std::net::{SocketAddr, TcpStream};
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

use ade_remote::json::{self, Value};

const DEFAULT_PROTOCOL_VERSION: &str = "2024-11-05";
const SERVER_NAME: &str = "miny_room";

const MAX_LINE_BYTES: usize = 1024 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_KEY_FILE_BYTES: u64 = 4096;

const CONNECT_TIMEOUT: Duration = Duration::from_secs(1);
const RESPONSE_TIMEOUT: Duration = Duration::from_secs(15);

const ERR_PARSE: i64 = -32700;
const ERR_INVALID_REQUEST: i64 = -32600;
const ERR_METHOD_NOT_FOUND: i64 = -32601;
const ERR_INVALID_PARAMS: i64 = -32602;

const NOT_IN_ROOM: &str = "Bu oturum şu an bir odada değil.";
const NO_REPLY: &str = "Oda yanıt vermedi, biraz sonra yeniden dene.";

struct KeyConfig {
    port: u16,
    key: String,
}

enum LineRead {
    Eof,
    Line,
    Oversized,
}

/// Parse CLI arguments (`--key-file <path>`).
pub fn parse_args<I>(args: I) -> Result<PathBuf, String>
where
    I: IntoIterator<Item = String>,
{
    let mut key_file: Option<PathBuf> = None;
    let mut iter = args.into_iter();
    while let Some(arg) = iter.next() {
        match arg.as_str() {
            "--key-file" => {
                if key_file.is_some() {
                    return Err("duplicate --key-file argument".to_owned());
                }
                let val = iter
                    .next()
                    .ok_or_else(|| "missing value after --key-file".to_owned())?;
                if val.is_empty() {
                    return Err("--key-file path cannot be empty".to_owned());
                }
                key_file = Some(PathBuf::from(val));
            }
            "-h" | "--help" => {
                return Err("usage: miny-room --key-file <path>".to_owned());
            }
            other => {
                return Err(format!("unknown argument: {other}"));
            }
        }
    }
    key_file.ok_or_else(|| "missing required argument: --key-file <path>".to_owned())
}

/// Serve JSON-RPC MCP requests from `reader` and write JSON-RPC responses to `writer`.
/// Nothing other than JSON-RPC responses is written to `writer`.
pub fn serve<R: Read, W: Write>(reader: R, writer: &mut W, key_file: &Path) -> io::Result<()> {
    serve_with_timeouts(reader, writer, key_file, CONNECT_TIMEOUT, RESPONSE_TIMEOUT)
}

fn serve_with_timeouts<R: Read, W: Write>(
    reader: R,
    writer: &mut W,
    key_file: &Path,
    connect_timeout: Duration,
    response_timeout: Duration,
) -> io::Result<()> {
    let mut buf_reader = BufReader::new(reader);
    let mut raw = Vec::new();
    loop {
        raw.clear();
        let response = match read_line_bounded(&mut buf_reader, &mut raw, MAX_LINE_BYTES)? {
            LineRead::Eof => break,
            LineRead::Oversized => Some(error_response(Value::Null, ERR_PARSE, "Parse error")),
            LineRead::Line => {
                if raw.iter().all(u8::is_ascii_whitespace) {
                    continue;
                }
                match std::str::from_utf8(&raw) {
                    Ok(line) => handle_line(line, key_file, connect_timeout, response_timeout),
                    Err(_) => Some(error_response(Value::Null, ERR_PARSE, "Parse error")),
                }
            }
        };

        if let Some(resp) = response {
            let encoded = json::to_string(&resp);
            writer.write_all(encoded.as_bytes())?;
            writer.write_all(b"\n")?;
            writer.flush()?;
        }
    }
    Ok(())
}

/// Read one `\n`-delimited line (or until EOF). If the line content exceeds `max_bytes`, the
/// entire remainder up to `\n` is drained and discarded, returning `LineRead::Oversized`.
fn read_line_bounded<R: BufRead>(
    reader: &mut R,
    out: &mut Vec<u8>,
    max_bytes: usize,
) -> io::Result<LineRead> {
    let mut saw_any = false;
    let mut oversized = false;
    // Allow up to two extra bytes for a trailing `\r\n` before checking the payload limit.
    let buf_cap = max_bytes.saturating_add(2);

    loop {
        let available = reader.fill_buf()?;
        if available.is_empty() {
            if !saw_any {
                return Ok(LineRead::Eof);
            }
            break;
        }
        saw_any = true;
        if let Some(pos) = available.iter().position(|&b| b == b'\n') {
            let take = pos + 1;
            if !oversized {
                if out.len().saturating_add(take) <= buf_cap {
                    out.extend_from_slice(&available[..take]);
                } else {
                    oversized = true;
                    out.clear();
                }
            }
            reader.consume(take);
            break;
        }
        let len = available.len();
        if !oversized {
            if out.len().saturating_add(len) <= buf_cap {
                out.extend_from_slice(available);
            } else {
                oversized = true;
                out.clear();
            }
        }
        reader.consume(len);
    }

    if oversized {
        out.clear();
        return Ok(LineRead::Oversized);
    }

    if out.last() == Some(&b'\n') {
        out.pop();
    }
    if out.last() == Some(&b'\r') {
        out.pop();
    }
    if out.len() > max_bytes {
        out.clear();
        return Ok(LineRead::Oversized);
    }
    Ok(LineRead::Line)
}

fn handle_line(
    line: &str,
    key_file: &Path,
    connect_timeout: Duration,
    response_timeout: Duration,
) -> Option<Value> {
    let Ok(msg) = json::parse(line, MAX_LINE_BYTES) else {
        return Some(error_response(Value::Null, ERR_PARSE, "Parse error"));
    };

    if !matches!(msg, Value::Object(_)) {
        return Some(error_response(
            Value::Null,
            ERR_INVALID_REQUEST,
            "Invalid Request",
        ));
    }

    let id = msg.get("id").cloned();
    let Some(method) = msg.get("method").and_then(Value::as_str) else {
        return Some(error_response(
            id.unwrap_or(Value::Null),
            ERR_INVALID_REQUEST,
            "Invalid Request",
        ));
    };

    let req_id = id?; // a notification gets no answer
    let params = msg.get("params");

    match method {
        "initialize" => {
            let client_version = params
                .and_then(|p| p.get("protocolVersion"))
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty())
                .unwrap_or(DEFAULT_PROTOCOL_VERSION);
            let result = Value::object(vec![
                ("protocolVersion", Value::str(client_version)),
                (
                    "capabilities",
                    Value::object(vec![("tools", Value::object(vec![]))]),
                ),
                (
                    "serverInfo",
                    Value::object(vec![
                        ("name", Value::str(SERVER_NAME)),
                        ("version", Value::str(env!("CARGO_PKG_VERSION"))),
                    ]),
                ),
            ]);
            Some(ok_response(req_id, result))
        }
        "ping" => Some(ok_response(req_id, Value::object(vec![]))),
        "tools/list" => Some(ok_response(
            req_id,
            Value::object(vec![("tools", ade_room::tool_list())]),
        )),
        "tools/call" => {
            let Some(tool_name) = params.and_then(|p| p.get("name")).and_then(Value::as_str) else {
                return Some(error_response(
                    req_id,
                    ERR_INVALID_PARAMS,
                    "Missing tool name",
                ));
            };
            let args = params
                .and_then(|p| p.get("arguments"))
                .filter(|v| !matches!(v, Value::Null))
                .cloned()
                .unwrap_or_else(|| Value::object(vec![]));

            let result =
                match call_room(key_file, tool_name, args, connect_timeout, response_timeout) {
                    Ok(text) => tool_result(&text, false),
                    Err(text) => tool_result(&text, true),
                };
            Some(ok_response(req_id, result))
        }
        _ => Some(error_response(
            req_id,
            ERR_METHOD_NOT_FOUND,
            "Method not found",
        )),
    }
}

fn call_room(
    key_file: &Path,
    tool_name: &str,
    args: Value,
    connect_timeout: Duration,
    response_timeout: Duration,
) -> Result<String, String> {
    let cfg = read_key_file(key_file).ok_or_else(|| NOT_IN_ROOM.to_owned())?;
    let addr = SocketAddr::from(([127, 0, 0, 1], cfg.port));
    let mut stream =
        TcpStream::connect_timeout(&addr, connect_timeout).map_err(|_| NOT_IN_ROOM.to_owned())?;

    let request = Value::object(vec![
        ("key", Value::str(cfg.key)),
        ("tool", Value::str(tool_name)),
        ("args", args),
    ]);
    let mut encoded = json::to_string(&request);
    encoded.push('\n');

    let deadline = Instant::now() + response_timeout;
    write_all_with_deadline(&mut stream, encoded.as_bytes(), deadline)
        .map_err(|_| NO_REPLY.to_owned())?;

    let reply_bytes = read_line_with_deadline(&mut stream, MAX_RESPONSE_BYTES, deadline)
        .ok_or_else(|| NO_REPLY.to_owned())?;
    let reply_str = std::str::from_utf8(&reply_bytes).map_err(|_| NO_REPLY.to_owned())?;
    let reply = json::parse(reply_str, MAX_RESPONSE_BYTES).map_err(|_| NO_REPLY.to_owned())?;

    if let Some(ok) = reply.get("ok").and_then(Value::as_str) {
        return Ok(ok.to_owned());
    }
    if let Some(err) = reply.get("error").and_then(Value::as_str) {
        return Err(err.to_owned());
    }
    Err(NO_REPLY.to_owned())
}

fn read_key_file(path: &Path) -> Option<KeyConfig> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_KEY_FILE_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let root = json::parse(&text, MAX_KEY_FILE_BYTES as usize).ok()?;
    if root.get("v").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let port_u64 = root.get("port").and_then(Value::as_u64)?;
    let port = u16::try_from(port_u64).ok().filter(|&p| p > 0)?;
    let key = root.get("key").and_then(Value::as_str)?;
    if key.len() != 64 || !key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')) {
        return None;
    }
    Some(KeyConfig {
        port,
        key: key.to_owned(),
    })
}

fn write_all_with_deadline(
    stream: &mut TcpStream,
    mut bytes: &[u8],
    deadline: Instant,
) -> io::Result<()> {
    while !bytes.is_empty() {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
            .ok_or_else(|| io::Error::from(io::ErrorKind::TimedOut))?;
        stream.set_write_timeout(Some(remaining))?;
        match stream.write(bytes) {
            Ok(0) => return Err(io::Error::from(io::ErrorKind::WriteZero)),
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(e) => return Err(e),
        }
    }
    stream.flush()
}

fn read_line_with_deadline(
    stream: &mut TcpStream,
    max_bytes: usize,
    deadline: Instant,
) -> Option<Vec<u8>> {
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let limit = max_bytes.saturating_add(2);

    loop {
        let remaining = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())?;
        stream.set_read_timeout(Some(remaining)).ok()?;
        match stream.read(&mut chunk) {
            Ok(0) => return None,
            Ok(n) => {
                if let Some(pos) = chunk[..n].iter().position(|&b| b == b'\n') {
                    if buf.len().saturating_add(pos) > limit {
                        return None;
                    }
                    buf.extend_from_slice(&chunk[..pos]);
                    break;
                }
                if buf.len().saturating_add(n) > limit {
                    return None;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return None,
        }
    }

    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    if buf.len() > max_bytes {
        return None;
    }
    Some(buf)
}

fn tool_result(text: &str, is_error: bool) -> Value {
    Value::object(vec![
        (
            "content",
            Value::Array(vec![Value::object(vec![
                ("type", Value::str("text")),
                ("text", Value::str(text)),
            ])]),
        ),
        ("isError", Value::Bool(is_error)),
    ])
}

fn ok_response(id: Value, result: Value) -> Value {
    Value::object(vec![
        ("jsonrpc", Value::str("2.0")),
        ("id", id),
        ("result", result),
    ])
}

fn error_response(id: Value, code: i64, message: &str) -> Value {
    Value::object(vec![
        ("jsonrpc", Value::str("2.0")),
        ("id", id),
        (
            "error",
            Value::object(vec![
                ("code", Value::Number(code as f64)),
                ("message", Value::str(message)),
            ]),
        ),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;
    use std::net::TcpListener;
    use std::sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    };
    use std::time::{SystemTime, UNIX_EPOCH};

    fn err_code(val: &Value) -> Option<i64> {
        match val.get("error")?.get("code")? {
            Value::Number(n) => Some(*n as i64),
            _ => None,
        }
    }

    fn temp_key_path(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "miny-room-unit-{tag}-{}-{nanos}.json",
            std::process::id()
        ))
    }

    #[test]
    fn mcp_sequence_unknown_broken_oversized_and_recovery() {
        let oversized_payload = "a".repeat(1024 * 1024 + 128);
        let oversized_line = format!(
            r#"{{"jsonrpc":"2.0","id":99,"method":"tools/call","params":{{"name":"room_say","arguments":{{"text":"{oversized_payload}"}}}}}}"#
        );
        let input = format!(
            concat!(
                r#"{{"jsonrpc":"2.0","id":1,"method":"initialize","params":{{"protocolVersion":"2025-03-26","capabilities":{{}}}}}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","method":"notifications/initialized"}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":2,"method":"ping"}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":"liste-çğıöşü","method":"tools/list"}}"#,
                "\n",
                r#"{{"jsonrpc":"2.0","id":3,"method":"does/not_exist"}}"#,
                "\n",
                "{{broken json\n",
                "{}\n",
                r#"{{"jsonrpc":"2.0","id":4,"method":"ping"}}"#,
                "\n"
            ),
            oversized_line
        );

        let key_path = temp_key_path("seq");
        let mut out = Vec::new();
        serve(Cursor::new(input.as_bytes()), &mut out, &key_path).unwrap();
        let text = String::from_utf8(out).unwrap();
        let lines: Vec<&str> = text.lines().collect();
        // Notification produces no output -> 7 responses total.
        assert_eq!(lines.len(), 7, "got: {lines:#?}");

        let r1 = json::parse(lines[0], 64 * 1024).unwrap();
        assert_eq!(r1.get("id").and_then(Value::as_u64), Some(1));
        assert_eq!(
            r1.get("result")
                .and_then(|r| r.get("protocolVersion"))
                .and_then(Value::as_str),
            Some("2025-03-26")
        );
        assert_eq!(
            r1.get("result")
                .and_then(|r| r.get("serverInfo"))
                .and_then(|s| s.get("name"))
                .and_then(Value::as_str),
            Some("miny_room")
        );

        let r2 = json::parse(lines[1], 64 * 1024).unwrap();
        assert_eq!(r2.get("id").and_then(Value::as_u64), Some(2));
        assert!(r2.get("result").is_some());

        let r3 = json::parse(lines[2], 64 * 1024).unwrap();
        assert_eq!(r3.get("id").and_then(Value::as_str), Some("liste-çğıöşü"));
        let Some(Value::Array(tools)) = r3.get("result").and_then(|r| r.get("tools")) else {
            panic!("missing tools array");
        };
        assert_eq!(tools.len(), 12);

        let r4 = json::parse(lines[3], 64 * 1024).unwrap();
        assert_eq!(r4.get("id").and_then(Value::as_u64), Some(3));
        assert_eq!(err_code(&r4), Some(-32601));

        let r5 = json::parse(lines[4], 64 * 1024).unwrap();
        assert_eq!(r5.get("id"), Some(&Value::Null));
        assert_eq!(err_code(&r5), Some(-32700));

        let r6 = json::parse(lines[5], 64 * 1024).unwrap();
        assert_eq!(r6.get("id"), Some(&Value::Null));
        assert_eq!(err_code(&r6), Some(-32700));

        let r7 = json::parse(lines[6], 64 * 1024).unwrap();
        assert_eq!(r7.get("id").and_then(Value::as_u64), Some(4));
        assert!(r7.get("result").is_some());
    }

    #[test]
    fn response_timeout_reports_retry_message() {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let port = listener.local_addr().unwrap().port();
        let stop = Arc::new(AtomicBool::new(false));
        let stop_bg = stop.clone();
        let accept_thread = std::thread::spawn(move || {
            let (_stream, _) = listener.accept().unwrap();
            while !stop_bg.load(Ordering::Relaxed) {
                std::thread::sleep(Duration::from_millis(20));
            }
        });

        let key_path = temp_key_path("timeout");
        let key_json = format!(r#"{{"v":1,"port":{port},"key":"{}"}}"#, "a".repeat(64));
        std::fs::write(&key_path, key_json).unwrap();

        let input = concat!(
            r#"{"jsonrpc":"2.0","id":1,"method":"tools/call","params":{"name":"room_read","arguments":{}}}"#,
            "\n"
        );
        let mut out = Vec::new();
        let started = Instant::now();
        serve_with_timeouts(
            Cursor::new(input.as_bytes()),
            &mut out,
            &key_path,
            Duration::from_millis(300),
            Duration::from_millis(150),
        )
        .unwrap();
        let elapsed = started.elapsed();
        stop.store(true, Ordering::Relaxed);
        let _ = TcpStream::connect_timeout(
            &SocketAddr::from(([127, 0, 0, 1], port)),
            Duration::from_millis(100),
        );
        let _ = std::fs::remove_file(&key_path);
        let _ = accept_thread.join();

        assert!(elapsed < Duration::from_secs(1), "took {elapsed:?}");
        let line = String::from_utf8(out).unwrap();
        let resp = json::parse(line.trim(), 64 * 1024).unwrap();
        let result = resp.get("result").unwrap();
        assert_eq!(result.get("isError").and_then(Value::as_bool), Some(true));
        let text = result
            .get("content")
            .and_then(|c| match c {
                Value::Array(items) => items.first(),
                _ => None,
            })
            .and_then(|i| i.get("text"))
            .and_then(Value::as_str);
        assert_eq!(text, Some(NO_REPLY));
    }

    #[test]
    fn only_a_key_file_of_this_version_is_used() {
        let path = temp_key_path("version");
        for (version, used) in [(1, true), (2, false)] {
            let key = "a".repeat(64);
            fs::write(
                &path,
                format!(r#"{{"v":{version},"port":5,"key":"{key}"}}"#),
            )
            .unwrap();
            assert_eq!(read_key_file(&path).is_some(), used);
        }
        let _ = fs::remove_file(&path);
    }

    #[test]
    fn cli_args_require_key_file() {
        assert!(parse_args(Vec::<String>::new()).is_err());
        assert!(parse_args(vec!["--key-file".into()]).is_err());
        assert!(parse_args(vec!["--unknown".into()]).is_err());
        assert_eq!(
            parse_args(vec!["--key-file".into(), "C:/tmp/k.json".into()]).unwrap(),
            PathBuf::from("C:/tmp/k.json")
        );
    }
}
