//! Local loopback bridge between `miny-room` processes and the open room in Miny.
//!
//! Each registered session gets a random 32-byte key written to `<dir>/<pid>-<ui_id>.json`.
//! The session is determined solely by that key; requests carry no trusted session field.
#![cfg_attr(not(test), allow(dead_code))]

use std::{
    fs,
    io::{self, Read, Write},
    net::{SocketAddr, TcpListener, TcpStream},
    path::{Path, PathBuf},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc::{self, SyncSender},
    },
    thread::{self, JoinHandle},
    time::{Duration, Instant},
};

use ade_remote::json::{self, Value};
use ade_room::RoomTool;
use ade_sessions::SessionId;

use crate::room_text;

const MAX_REQUEST_BYTES: usize = 512 * 1024;
const MAX_RESPONSE_BYTES: usize = 1024 * 1024;
const MAX_KEY_FILE_BYTES: u64 = 4096;
const MAX_CONCURRENT_CONNS: usize = 16;

const NO_REPLY: &str = "Oda yanıt vermedi, biraz sonra yeniden dene.";
const REPLY_TOO_LONG: &str = "Yanıt çok uzun.";

pub struct RoomCall {
    pub session: SessionId,
    pub tool: RoomTool,
    pub reply: SyncSender<Result<String, String>>,
}

#[derive(Clone, Copy)]
struct Timeouts {
    read: Duration,
    write: Duration,
    reply: Duration,
    probe: Duration,
}

impl Timeouts {
    const DEFAULT: Self = Self {
        read: Duration::from_secs(5),
        write: Duration::from_secs(5),
        reply: Duration::from_secs(10),
        probe: Duration::from_millis(200),
    };
}

struct KeyEntry {
    session: SessionId,
    key: [u8; 32],
    path: PathBuf,
}

struct Shared {
    keys: Mutex<Vec<KeyEntry>>,
    on_call: Arc<dyn Fn(RoomCall) + Send + Sync>,
    shutdown: AtomicBool,
    active_conns: AtomicUsize,
    timeouts: Timeouts,
}

struct ConnGuard(Arc<Shared>);

impl Drop for ConnGuard {
    fn drop(&mut self) {
        self.0.active_conns.fetch_sub(1, Ordering::AcqRel);
    }
}

pub struct RoomLink {
    dir: PathBuf,
    port: u16,
    shared: Arc<Shared>,
    listener_thread: Option<JoinHandle<()>>,
}

impl RoomLink {
    /// `on_call` runs on a connection thread and must only hand the call over.
    pub fn start(
        dir: PathBuf,
        on_call: Arc<dyn Fn(RoomCall) + Send + Sync>,
    ) -> io::Result<RoomLink> {
        Self::start_with_timeouts(dir, on_call, Timeouts::DEFAULT)
    }

    fn start_with_timeouts(
        dir: PathBuf,
        on_call: Arc<dyn Fn(RoomCall) + Send + Sync>,
        timeouts: Timeouts,
    ) -> io::Result<RoomLink> {
        fs::create_dir_all(&dir)?;
        // Done before the first key is made: an agy plugin left by a crash counts as in use as long as
        // its key file is there.
        for (pid, path) in foreign_key_files(&dir) {
            if ade_state::process_has_ended(pid) {
                let _ = fs::remove_file(path);
            }
        }
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0)))?;
        let port = listener.local_addr()?.port();

        let shared = Arc::new(Shared {
            keys: Mutex::new(Vec::new()),
            on_call,
            shutdown: AtomicBool::new(false),
            active_conns: AtomicUsize::new(0),
            timeouts,
        });

        let bg_shared = shared.clone();
        let sweep_dir = dir.clone();
        let listener_thread = thread::Builder::new()
            .name("room-link".into())
            .spawn(move || accept_loop(listener, sweep_dir, bg_shared))?;

        Ok(RoomLink {
            dir,
            port,
            shared,
            listener_thread: Some(listener_thread),
        })
    }

    pub fn register(&self, session: SessionId) -> io::Result<PathBuf> {
        let key: [u8; 32] = ade_remote::crypto::random_array()
            .map_err(|_| io::Error::other("secure random bytes unavailable"))?;
        let path = self
            .dir
            .join(format!("{}-{}.json", std::process::id(), session.as_ui_id()));
        let payload = json::to_string(&Value::object(vec![
            ("v", Value::uint(1)),
            ("port", Value::uint(u64::from(self.port))),
            ("key", Value::str(ade_remote::crypto::to_hex(&key))),
        ]));

        // Install the new key before the file becomes visible so the previous key is immediately
        // invalid and a reader seeing the new file is never rejected.
        let prev = {
            let mut keys = self.shared.keys.lock().unwrap_or_else(|e| e.into_inner());
            let old = keys
                .iter()
                .position(|e| e.session == session)
                .map(|i| keys.remove(i));
            keys.push(KeyEntry {
                session,
                key,
                path: path.clone(),
            });
            old
        };

        if let Err(err) = write_key_file(&path, payload.as_bytes()) {
            let mut keys = self.shared.keys.lock().unwrap_or_else(|e| e.into_inner());
            keys.retain(|e| e.session != session);
            if let Some(old) = prev {
                keys.push(old);
            }
            return Err(err);
        }

        Ok(path)
    }

    pub fn revoke(&self, session: SessionId) {
        let removed = {
            let mut keys = self.shared.keys.lock().unwrap_or_else(|e| e.into_inner());
            keys.iter()
                .position(|e| e.session == session)
                .map(|i| keys.remove(i).path)
        };
        if let Some(path) = removed {
            let _ = fs::remove_file(path);
        }
    }
}

impl Drop for RoomLink {
    fn drop(&mut self) {
        self.shared.shutdown.store(true, Ordering::Release);
        let paths: Vec<PathBuf> = {
            let mut keys = self.shared.keys.lock().unwrap_or_else(|e| e.into_inner());
            std::mem::take(&mut *keys)
                .into_iter()
                .map(|e| e.path)
                .collect()
        };
        for path in paths {
            let _ = fs::remove_file(path);
        }

        // Wake the blocking `accept()` so the listener thread drops the socket and exits promptly.
        let addr = SocketAddr::from(([127, 0, 0, 1], self.port));
        let _ = TcpStream::connect_timeout(&addr, Duration::from_millis(200));

        if let Some(handle) = self.listener_thread.take() {
            let _ = handle.join();
        }
    }
}

pub fn default_dir() -> Option<PathBuf> {
    ade_state::default_state_path()
        .parent()
        .map(|dir| dir.join("room"))
}

fn try_acquire_conn(active: &AtomicUsize) -> bool {
    let mut cur = active.load(Ordering::Acquire);
    while cur < MAX_CONCURRENT_CONNS {
        match active.compare_exchange_weak(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire) {
            Ok(_) => return true,
            Err(observed) => cur = observed,
        }
    }
    false
}

fn accept_loop(listener: TcpListener, sweep_dir: PathBuf, shared: Arc<Shared>) {
    sweep_dead_key_files(&sweep_dir, shared.timeouts.probe, &shared.shutdown);

    while !shared.shutdown.load(Ordering::Acquire) {
        match listener.accept() {
            Ok((stream, _)) => {
                if shared.shutdown.load(Ordering::Acquire) {
                    break;
                }
                if !try_acquire_conn(&shared.active_conns) {
                    continue; // one too many: closed without being read
                }
                let guard = ConnGuard(shared.clone());
                // If this fails, the closure and with it the guard and the connection are dropped.
                let _ = thread::Builder::new()
                    .name("room-conn".into())
                    .spawn(move || handle_connection(stream, guard));
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            // Out of sockets, for example. Trying again at once would only burn the processor.
            Err(_) => thread::sleep(Duration::from_millis(100)),
        }
    }
}

enum ReadOutcome {
    Line(Vec<u8>),
    TooLong,
    Broken,
    EmptyEof,
    TimeoutOrIo,
}

fn handle_connection(mut stream: TcpStream, guard: ConnGuard) {
    let shared = &guard.0;
    let response = match read_request_line(&mut stream, MAX_REQUEST_BYTES, shared.timeouts.read) {
        ReadOutcome::Line(line) => answer(&line, shared),
        ReadOutcome::TooLong | ReadOutcome::Broken => Err(room_text::NOT_IN_ROOM.to_owned()),
        ReadOutcome::EmptyEof | ReadOutcome::TimeoutOrIo => return,
    };
    send_response(&mut stream, response, shared.timeouts.write);
}

/// Hands the request in `line` over and waits for its answer. Whatever is wrong before the key was
/// accepted gets the same refusal, so a caller cannot find out what it was.
fn answer(line: &[u8], shared: &Shared) -> Result<String, String> {
    let request = std::str::from_utf8(line).ok().and_then(|line| json::parse(line, MAX_REQUEST_BYTES).ok());
    let accepted = request.as_ref().and_then(|request| {
        let key = request.get("key").and_then(Value::as_str).and_then(decode_key_hex)?;
        let keys = shared.keys.lock().unwrap_or_else(|e| e.into_inner());
        let session = lookup_session(&keys, &key)?;
        Some((session, request.get("tool").and_then(Value::as_str)?, request.get("args")))
    });
    let Some((session, tool, args)) = accepted else {
        return Err(room_text::NOT_IN_ROOM.to_owned());
    };
    let no_args = Value::object(vec![]);
    let args = args.filter(|v| !matches!(v, Value::Null)).unwrap_or(&no_args);
    let tool = RoomTool::parse(tool, args)?;

    let (reply, answer) = mpsc::sync_channel(1);
    (shared.on_call)(RoomCall { session, tool, reply });
    answer.recv_timeout(shared.timeouts.reply).unwrap_or_else(|_| Err(NO_REPLY.to_owned()))
}

fn read_request_line(stream: &mut TcpStream, max_bytes: usize, timeout: Duration) -> ReadOutcome {
    let deadline = Instant::now() + timeout;
    let mut buf = Vec::new();
    let mut chunk = [0u8; 4096];
    let limit = max_bytes.saturating_add(1);

    loop {
        let Some(remaining) = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
        else {
            return ReadOutcome::TimeoutOrIo;
        };
        if stream.set_read_timeout(Some(remaining)).is_err() {
            return ReadOutcome::TimeoutOrIo;
        }
        match stream.read(&mut chunk) {
            Ok(0) => {
                return if buf.is_empty() {
                    ReadOutcome::EmptyEof
                } else {
                    ReadOutcome::Broken
                };
            }
            Ok(n) => {
                if let Some(pos) = chunk[..n].iter().position(|&b| b == b'\n') {
                    if buf.len().saturating_add(pos) > limit {
                        return ReadOutcome::TooLong;
                    }
                    buf.extend_from_slice(&chunk[..pos]);
                    break;
                }
                if buf.len().saturating_add(n) > limit {
                    return ReadOutcome::TooLong;
                }
                buf.extend_from_slice(&chunk[..n]);
            }
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return ReadOutcome::TimeoutOrIo,
        }
    }

    if buf.last() == Some(&b'\r') {
        buf.pop();
    }
    if buf.len() > max_bytes {
        return ReadOutcome::TooLong;
    }
    ReadOutcome::Line(buf)
}

fn send_response(stream: &mut TcpStream, response: Result<String, String>, timeout: Duration) {
    let encode = |name, text: &str| json::to_string(&Value::object(vec![(name, Value::str(text))])) + "\n";
    let mut encoded = match &response {
        Ok(text) => encode("ok", text),
        Err(reason) => encode("error", reason),
    };
    if encoded.len() > MAX_RESPONSE_BYTES {
        encoded = encode("error", REPLY_TOO_LONG);
    }

    let deadline = Instant::now() + timeout;
    let mut bytes = encoded.as_bytes();
    while !bytes.is_empty() {
        let Some(remaining) = deadline
            .checked_duration_since(Instant::now())
            .filter(|d| !d.is_zero())
        else {
            return;
        };
        if stream.set_write_timeout(Some(remaining)).is_err() {
            return;
        }
        match stream.write(bytes) {
            Ok(0) => return,
            Ok(n) => bytes = &bytes[n..],
            Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
            Err(_) => return,
        }
    }
    let _ = stream.flush();
}

fn decode_key_hex(text: &str) -> Option<[u8; 32]> {
    let bytes = text.as_bytes();
    if bytes.len() != 64 {
        return None;
    }
    let nibble = |c: u8| match c {
        b'0'..=b'9' => Some(c - b'0'),
        b'a'..=b'f' => Some(c - b'a' + 10),
        _ => None,
    };
    let mut out = [0u8; 32];
    for (i, slot) in out.iter_mut().enumerate() {
        *slot = (nibble(bytes[i * 2])? << 4) | nibble(bytes[i * 2 + 1])?;
    }
    Some(out)
}

fn ct_eq_bytes(a: &[u8; 32], b: &[u8; 32]) -> bool {
    let mut diff = 0u8;
    for (x, y) in a.iter().zip(b.iter()) {
        diff |= x ^ y;
    }
    std::hint::black_box(diff) == 0
}

/// Visits every registered key without exiting early.
fn lookup_session(entries: &[KeyEntry], candidate: &[u8; 32]) -> Option<SessionId> {
    let mut found = false;
    let mut session = SessionId(0);
    for entry in entries {
        if std::hint::black_box(ct_eq_bytes(&entry.key, candidate)) {
            found = true;
            session = entry.session;
        }
    }
    found.then_some(session)
}

/// The key files of other processes in `dir`.
fn foreign_key_files(dir: &Path) -> Vec<(u32, PathBuf)> {
    let entries = fs::read_dir(dir).into_iter().flatten().flatten();
    entries
        .filter(|entry| entry.file_type().is_ok_and(|t| t.is_file()))
        .filter_map(|entry| Some((parse_key_filename_pid(entry.file_name().to_str()?)?, entry.path())))
        .filter(|(pid, _)| *pid != std::process::id())
        .collect()
}

/// Removes key files nobody answers for. Their process number may belong to another program by now.
fn sweep_dead_key_files(dir: &Path, probe_timeout: Duration, shutdown: &AtomicBool) {
    for (_, path) in foreign_key_files(dir) {
        if shutdown.load(Ordering::Acquire) {
            return;
        }
        let alive = read_port_from_key_file(&path).is_some_and(|port| {
            let addr = SocketAddr::from(([127, 0, 0, 1], port));
            TcpStream::connect_timeout(&addr, probe_timeout).is_ok()
        });
        if !alive {
            let _ = fs::remove_file(path);
        }
    }
}

/// Matches `<digits>-s<digits>.json` and returns the leading PID.
fn parse_key_filename_pid(name: &str) -> Option<u32> {
    let stem = name.strip_suffix(".json")?;
    let (pid_str, sid_str) = stem.split_once("-s")?;
    if pid_str.is_empty()
        || sid_str.is_empty()
        || !pid_str.bytes().all(|b| b.is_ascii_digit())
        || !sid_str.bytes().all(|b| b.is_ascii_digit())
    {
        return None;
    }
    sid_str.parse::<u64>().ok()?;
    pid_str.parse::<u32>().ok()
}

fn read_port_from_key_file(path: &Path) -> Option<u16> {
    let meta = fs::metadata(path).ok()?;
    if !meta.is_file() || meta.len() > MAX_KEY_FILE_BYTES {
        return None;
    }
    let text = fs::read_to_string(path).ok()?;
    let root = json::parse(&text, MAX_KEY_FILE_BYTES as usize).ok()?;
    if root.get("v").and_then(Value::as_u64) != Some(1) {
        return None;
    }
    let port = root.get("port").and_then(Value::as_u64)?;
    u16::try_from(port).ok().filter(|&p| p > 0)
}

#[cfg(unix)]
fn write_key_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    use std::os::unix::fs::OpenOptionsExt;
    static TMP_SEQ: AtomicUsize = AtomicUsize::new(0);

    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str()))
    else {
        return Err(io::ErrorKind::InvalidInput.into());
    };
    fs::create_dir_all(parent)?;
    let seq = TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{name}.tmp.{}.{seq}", std::process::id()));

    let mut file = fs::OpenOptions::new()
        .create_new(true)
        .write(true)
        .mode(0o600)
        .open(&tmp_path)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = written {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    if let Err(err) = fs::rename(&tmp_path, path) {
        let _ = fs::remove_file(&tmp_path);
        return Err(err);
    }
    Ok(())
}

#[cfg(not(unix))]
fn write_key_file(path: &Path, bytes: &[u8]) -> io::Result<()> {
    ade_state::write_atomic(path, bytes)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::{
        collections::VecDeque,
        io::{BufRead, BufReader, Cursor},
        process::{Command, Stdio},
        sync::Condvar,
    };

    use ade_room::plan::{MAX_PLAN_BODY_BYTES, MAX_PLAN_TASKS};

    use crate::room_host::tests::temp_dir;

    struct GuardDir(PathBuf);

    impl GuardDir {
        fn new(name: &str) -> Self {
            Self(temp_dir(&format!("link-{name}")))
        }

        fn path(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for GuardDir {
        fn drop(&mut self) {
            let _ = fs::remove_dir_all(&self.0);
        }
    }

    /// Calls one tool through the real `miny_room::serve` MCP loop and returns `(is_error, text)`.
    fn mcp_call(key_file: &Path, name: &str, args: Value) -> (bool, String) {
        let req = Value::object(vec![
            ("jsonrpc", Value::str("2.0")),
            ("id", Value::uint(1)),
            ("method", Value::str("tools/call")),
            (
                "params",
                Value::object(vec![("name", Value::str(name)), ("arguments", args)]),
            ),
        ]);
        let line = format!("{}\n", json::to_string(&req));
        let mut out = Vec::new();
        miny_room::serve(Cursor::new(line.as_bytes()), &mut out, key_file).unwrap();
        let out_str = String::from_utf8(out).unwrap();
        parse_mcp_tool_reply(out_str.trim())
    }

    fn parse_mcp_tool_reply(line: &str) -> (bool, String) {
        let resp =
            json::parse(line, 2 * 1024 * 1024).unwrap_or_else(|_| panic!("bad json: {line}"));
        let result = resp
            .get("result")
            .unwrap_or_else(|| panic!("expected result, got: {line}"));
        let is_error = result.get("isError").and_then(Value::as_bool).unwrap();
        let text = result
            .get("content")
            .and_then(|c| match c {
                Value::Array(items) => items.first(),
                _ => None,
            })
            .and_then(|i| i.get("text"))
            .and_then(Value::as_str)
            .unwrap()
            .to_owned();
        (is_error, text)
    }

    fn read_key_file(path: &Path) -> (u16, String) {
        let raw = fs::read_to_string(path).unwrap();
        let v = json::parse(&raw, 4096).unwrap();
        assert_eq!(v.get("v").and_then(Value::as_u64), Some(1));
        let port = u16::try_from(v.get("port").and_then(Value::as_u64).unwrap()).unwrap();
        let key = v.get("key").and_then(Value::as_str).unwrap().to_owned();
        assert_eq!(key.len(), 64);
        assert!(key.bytes().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')));
        (port, key)
    }

    fn raw_tcp_call(port: u16, line: &str) -> io::Result<String> {
        let addr = SocketAddr::from(([127, 0, 0, 1], port));
        let mut stream = TcpStream::connect_timeout(&addr, Duration::from_secs(1))?;
        stream.set_read_timeout(Some(Duration::from_secs(2)))?;
        stream.set_write_timeout(Some(Duration::from_secs(2)))?;
        stream.write_all(line.as_bytes())?;
        stream.flush()?;
        let mut resp = String::new();
        let mut reader = BufReader::new(stream);
        reader.read_line(&mut resp)?;
        Ok(resp)
    }

    /// Unused local TCP port (bound then immediately dropped).
    fn closed_port() -> u16 {
        let listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        listener.local_addr().unwrap().port()
    }

    /// Simple in-memory byte stream so a single `miny_room::serve` loop stays open across calls.
    struct Pipe {
        state: Mutex<(VecDeque<u8>, bool)>,
        cv: Condvar,
    }

    impl Pipe {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new((VecDeque::new(), false)),
                cv: Condvar::new(),
            })
        }

        fn push(&self, data: &[u8]) {
            let mut guard = self.state.lock().unwrap();
            guard.0.extend(data);
            self.cv.notify_all();
        }

        fn close(&self) {
            let mut guard = self.state.lock().unwrap();
            guard.1 = true;
            self.cv.notify_all();
        }
    }

    struct PipeReader(Arc<Pipe>);
    impl Read for PipeReader {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            let mut guard = self.0.state.lock().unwrap();
            while guard.0.is_empty() && !guard.1 {
                guard = self.0.cv.wait(guard).unwrap();
            }
            if guard.0.is_empty() {
                return Ok(0);
            }
            let n = buf.len().min(guard.0.len());
            for slot in &mut buf[..n] {
                *slot = guard.0.pop_front().unwrap();
            }
            Ok(n)
        }
    }

    struct LineWriter(mpsc::Sender<String>, Vec<u8>);
    impl Write for LineWriter {
        fn write(&mut self, buf: &[u8]) -> io::Result<usize> {
            self.1.extend_from_slice(buf);
            while let Some(pos) = self.1.iter().position(|&b| b == b'\n') {
                let line = String::from_utf8(self.1.drain(..=pos).collect()).unwrap();
                let _ = self.0.send(line);
            }
            Ok(buf.len())
        }
        fn flush(&mut self) -> io::Result<()> {
            Ok(())
        }
    }

    #[test]
    fn default_dir_points_to_room_under_state_folder() {
        let dir = default_dir().expect("default_dir");
        assert_eq!(dir.file_name().and_then(|n| n.to_str()), Some("room"));
        assert_eq!(dir.parent(), ade_state::default_state_path().parent());
    }

    #[test]
    fn a_call_reaches_the_host_and_returns() {
        let dir = GuardDir::new("echo");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = calls.clone();
        let captured_plan = Arc::new(Mutex::new(None));
        let captured_plan_cb = captured_plan.clone();

        let link = RoomLink::start(
            dir.path().to_path_buf(),
            Arc::new(move |call| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                let reply = match call.tool {
                    RoomTool::Say { text } => Ok(format!("Alındı ({}):\n{text}", call.session.0)),
                    RoomTool::PlanPropose { body, tasks } => {
                        let count = tasks.len();
                        let len = body.len();
                        *captured_plan_cb.lock().unwrap() = Some((body, tasks));
                        Ok(format!("Plan kabul: {len} bayt, {count} görev"))
                    }
                    RoomTool::Pass => Err("Önce room_read çağır.".to_owned()),
                    other => Ok(format!("{other:?}")),
                };
                let _ = call.reply.send(reply);
            }),
        )
        .unwrap();

        let key_file = link.register(SessionId(7)).unwrap();

        // 1. Turkish + multiline round-trip in both directions.
        let turkish = "ÇĞİÖŞÜçğıöşü\nİkinci satır: \"tırnak\" \\ ters eğik\nÜçüncü satır";
        let (is_err, text) = mcp_call(
            &key_file,
            "room_say",
            Value::object(vec![("text", Value::str(turkish))]),
        );
        assert!(!is_err, "unexpected error: {text}");
        assert_eq!(text, format!("Alındı (7):\n{turkish}"));

        // 2. Room rejection returns isError: true with exact Turkish message.
        let (is_err, text) = mcp_call(&key_file, "room_pass", Value::object(vec![]));
        assert!(is_err);
        assert_eq!(text, "Önce room_read çağır.");

        // 3. Valid key + invalid arguments -> RoomTool::parse error, never reaches host.
        let before = calls.load(Ordering::SeqCst);
        let (is_err, text) = mcp_call(
            &key_file,
            "room_say",
            Value::object(vec![("text", Value::str("   "))]),
        );
        assert!(is_err);
        assert_ne!(text, room_text::NOT_IN_ROOM);
        assert!(text.contains("text"), "expected parse error, got: {text}");
        assert_eq!(calls.load(Ordering::SeqCst), before);

        // 4. Largest plan: MAX_PLAN_BODY_BYTES where half are newlines + 100 tasks.
        let mut body = String::with_capacity(MAX_PLAN_BODY_BYTES);
        for i in 0..MAX_PLAN_BODY_BYTES {
            body.push(if i % 2 == 0 { '\n' } else { 'a' });
        }
        assert_eq!(body.len(), MAX_PLAN_BODY_BYTES);
        assert_eq!(
            body.bytes().filter(|&b| b == b'\n').count(),
            MAX_PLAN_BODY_BYTES / 2
        );

        let tasks: Vec<Value> = (0..MAX_PLAN_TASKS)
            .map(|i| {
                Value::object(vec![
                    ("title", Value::str(format!("Görev {i} çğıöşü"))),
                    ("writer", Value::str("Bıdık")),
                    ("reviewer", Value::str("Zilli")),
                    ("area", Value::str(format!("crates/mod_{i}/src/lib.rs"))),
                ])
            })
            .collect();

        let (is_err, text) = mcp_call(
            &key_file,
            "plan_propose",
            Value::object(vec![
                ("body", Value::str(body.clone())),
                ("tasks", Value::Array(tasks)),
            ]),
        );
        assert!(!is_err, "largest plan failed: {text}");
        assert_eq!(
            text,
            format!("Plan kabul: {MAX_PLAN_BODY_BYTES} bayt, {MAX_PLAN_TASKS} görev")
        );

        let (got_body, got_tasks) = captured_plan.lock().unwrap().take().unwrap();
        assert_eq!(got_body, body);
        assert_eq!(got_tasks.len(), MAX_PLAN_TASKS);
        assert_eq!(got_tasks[99].title, "Görev 99 çğıöşü");
    }

    #[test]
    fn wrong_or_revoked_keys_are_refused_without_reaching_the_host() {
        let dir = GuardDir::new("auth");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = calls.clone();

        let link = RoomLink::start(
            dir.path().to_path_buf(),
            Arc::new(move |call| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                let _ = call.reply.send(Ok("ok".to_owned()));
            }),
        )
        .unwrap();

        let path1 = link.register(SessionId(1)).unwrap();
        let (port, old_key1) = read_key_file(&path1);
        // Re-register same session -> old key must become invalid.
        let path1_new = link.register(SessionId(1)).unwrap();
        assert_eq!(path1, path1_new);
        let (_, fresh_key1) = read_key_file(&path1_new);
        assert_ne!(old_key1, fresh_key1);

        let path2 = link.register(SessionId(2)).unwrap();
        let (_, revoked_key2) = read_key_file(&path2);
        link.revoke(SessionId(2));
        assert!(!path2.exists(), "revoked key file must be removed");

        let wrong_key = "0".repeat(64);
        let upper_fresh = fresh_key1.to_ascii_uppercase();
        let mut last_byte_flipped = fresh_key1.clone();
        let replacement = if last_byte_flipped.ends_with('0') { '1' } else { '0' };
        last_byte_flipped.pop();
        last_byte_flipped.push(replacement);
        let cases = [
            format!(r#"{{"key":"{wrong_key}","tool":"room_read","args":{{}}}}"#),
            format!(r#"{{"key":"{last_byte_flipped}","tool":"room_read","args":{{}}}}"#),
            format!(r#"{{"key":"{revoked_key2}","tool":"room_read","args":{{}}}}"#),
            format!(r#"{{"key":"{old_key1}","tool":"room_read","args":{{}}}}"#),
            format!(r#"{{"key":"{upper_fresh}","tool":"room_read","args":{{}}}}"#),
            r#"{"key":"abcd","tool":"room_read","args":{}}"#.to_owned(),
            r#"{"key":"","tool":"room_read","args":{}}"#.to_owned(),
            r#"{"tool":"room_read","args":{}}"#.to_owned(),
            "{not valid json".to_owned(),
        ];

        for raw in cases {
            let resp = raw_tcp_call(port, &format!("{raw}\n")).unwrap();
            let v = json::parse(resp.trim(), 4096).unwrap();
            assert_eq!(
                v.get("error").and_then(Value::as_str),
                Some(room_text::NOT_IN_ROOM),
                "unexpected reply for {raw}: {resp}"
            );
        }

        // Also test via real `miny_room::serve` with a forged key file containing the stale key.
        let forged_path = dir.path().join("forged.json");
        fs::write(
            &forged_path,
            format!(r#"{{"v":1,"port":{port},"key":"{old_key1}"}}"#),
        )
        .unwrap();
        let (is_err, text) = mcp_call(&forged_path, "room_read", Value::object(vec![]));
        assert!(is_err);
        assert_eq!(text, room_text::NOT_IN_ROOM);

        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "no bad call may reach host"
        );

        // Fresh key still works.
        let (is_err, text) = mcp_call(&path1_new, "room_read", Value::object(vec![]));
        assert!(!is_err, "{text}");
        assert_eq!(text, "ok");
        assert_eq!(calls.load(Ordering::SeqCst), 1);
    }

    #[test]
    fn a_key_speaks_only_for_its_own_session() {
        let dir = GuardDir::new("session-binding");
        let seen = Arc::new(Mutex::new(Vec::new()));
        let seen_cb = seen.clone();

        let link = RoomLink::start(
            dir.path().to_path_buf(),
            Arc::new(move |call| {
                seen_cb.lock().unwrap().push(call.session);
                let _ = call.reply.send(Ok(format!("s{}", call.session.0)));
            }),
        )
        .unwrap();

        let path_a = link.register(SessionId(11)).unwrap();
        let path_b = link.register(SessionId(22)).unwrap();
        let (port, key_a) = read_key_file(&path_a);

        // Request tries to spoof session 22 while using session 11's key.
        let spoofed = format!(
            r#"{{"key":"{key_a}","session":22,"session_id":"s22","tool":"room_read","args":{{}}}}"#
        );
        let resp = raw_tcp_call(port, &format!("{spoofed}\n")).unwrap();
        let v = json::parse(resp.trim(), 4096).unwrap();
        assert_eq!(v.get("ok").and_then(Value::as_str), Some("s11"));

        // Session 22 through miny_room::serve.
        let (is_err, text) = mcp_call(&path_b, "room_read", Value::object(vec![]));
        assert!(!is_err);
        assert_eq!(text, "s22");

        assert_eq!(*seen.lock().unwrap(), vec![SessionId(11), SessionId(22)]);
    }

    #[test]
    fn oversized_slow_and_broken_requests_do_not_block_others() {
        let dir = GuardDir::new("abuse");
        let calls = Arc::new(AtomicUsize::new(0));
        let calls_cb = calls.clone();
        let timeouts = Timeouts {
            read: Duration::from_millis(300),
            write: Duration::from_secs(2),
            reply: Duration::from_secs(2),
            probe: Duration::from_millis(100),
        };

        let link = RoomLink::start_with_timeouts(
            dir.path().to_path_buf(),
            Arc::new(move |call| {
                calls_cb.fetch_add(1, Ordering::SeqCst);
                let _ = call.reply.send(Ok("hızlı".to_owned()));
            }),
            timeouts,
        )
        .unwrap();

        let key_file = link.register(SessionId(5)).unwrap();
        let (port, key) = read_key_file(&key_file);
        let addr = SocketAddr::from(([127, 0, 0, 1], port));

        // 1. Oversized (> 512 KiB) client with otherwise valid JSON + valid key must be rejected.
        let oversized_valid_resp = {
            let mut padded = " ".repeat(512 * 1024 + 16);
            padded.push_str(&format!(
                "{{\"key\":\"{key}\",\"tool\":\"room_read\",\"args\":{{}}}}\n"
            ));
            let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).unwrap();
            let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
            let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
            let _ = s.write_all(padded.as_bytes());
            let mut resp = String::new();
            let _ = BufReader::new(s).read_line(&mut resp);
            resp
        };
        assert_eq!(
            calls.load(Ordering::SeqCst),
            0,
            "oversized valid request must never reach host"
        );
        if !oversized_valid_resp.is_empty() {
            let v = json::parse(oversized_valid_resp.trim(), 4096).unwrap();
            assert_eq!(
                v.get("error").and_then(Value::as_str),
                Some(room_text::NOT_IN_ROOM)
            );
        }

        let oversized_handle = thread::spawn(move || {
            if let Ok(mut s) = TcpStream::connect_timeout(&addr, Duration::from_secs(1)) {
                let _ = s.set_write_timeout(Some(Duration::from_secs(1)));
                let _ = s.set_read_timeout(Some(Duration::from_secs(1)));
                let big = vec![b'x'; 600 * 1024];
                let _ = s.write_all(&big);
                let _ = s.write_all(b"\n");
                let mut buf = [0u8; 256];
                let _ = s.read(&mut buf);
            }
        });

        // 2. Client that sends bytes without newline and stalls.
        let mut stalled = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).unwrap();
        let _ = stalled.write_all(b"{\"key\":\"");

        // 3. Drip-feed client: 1 byte every 25ms -> must be closed by total 300ms read deadline.
        let drip_handle = thread::spawn(move || {
            let started = Instant::now();
            let mut s = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).unwrap();
            let _ = s.set_read_timeout(Some(Duration::from_millis(100)));
            let _ = s.set_write_timeout(Some(Duration::from_millis(100)));
            loop {
                if started.elapsed() > Duration::from_secs(2) {
                    return started.elapsed();
                }
                if s.write_all(b" ").is_err() {
                    return started.elapsed();
                }
                let mut probe = [0u8; 1];
                match s.read(&mut probe) {
                    Ok(0) => return started.elapsed(),
                    Err(e)
                        if !matches!(
                            e.kind(),
                            io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut
                        ) =>
                    {
                        return started.elapsed();
                    }
                    _ => {}
                }
                thread::sleep(Duration::from_millis(25));
            }
        });

        // 4. HTTP client.
        let http_resp = raw_tcp_call(port, "GET / HTTP/1.1\r\nHost: 127.0.0.1\r\n\r\n").unwrap();
        let http_json = json::parse(http_resp.trim(), 4096).unwrap();
        assert_eq!(
            http_json.get("error").and_then(Value::as_str),
            Some(room_text::NOT_IN_ROOM)
        );

        // Legitimate call must succeed within 1 second despite all of the above.
        let started = Instant::now();
        let (is_err, text) = mcp_call(&key_file, "room_read", Value::object(vec![]));
        let elapsed = started.elapsed();
        assert!(!is_err, "{text}");
        assert_eq!(text, "hızlı");
        assert!(elapsed < Duration::from_secs(1), "legit call took {elapsed:?}");

        let drip_elapsed = drip_handle.join().unwrap();
        assert!(
            drip_elapsed < Duration::from_millis(1200),
            "drip-feed client was not closed by total read timeout: {drip_elapsed:?}"
        );
        oversized_handle.join().unwrap();
        drop(stalled);

        // 5. Concurrency cap: 16 simultaneous silent connections -> 17th closed without reading.
        let cap_timeouts = Timeouts {
            read: Duration::from_secs(2),
            ..timeouts
        };
        let cap_dir = GuardDir::new("cap");
        let cap_calls = Arc::new(AtomicUsize::new(0));
        let cap_calls_cb = cap_calls.clone();
        let cap_link = RoomLink::start_with_timeouts(
            cap_dir.path().to_path_buf(),
            Arc::new(move |call| {
                cap_calls_cb.fetch_add(1, Ordering::SeqCst);
                let _ = call.reply.send(Ok("ok".to_owned()));
            }),
            cap_timeouts,
        )
        .unwrap();
        let cap_key_file = cap_link.register(SessionId(9)).unwrap();
        let (cap_port, cap_key) = read_key_file(&cap_key_file);
        let cap_addr = SocketAddr::from(([127, 0, 0, 1], cap_port));

        let mut holders = Vec::new();
        for _ in 0..16 {
            let mut s = TcpStream::connect_timeout(&cap_addr, Duration::from_secs(1)).unwrap();
            let _ = s.write_all(b"{");
            holders.push(s);
        }
        // Give listener a moment to accept all 16.
        thread::sleep(Duration::from_millis(60));

        let seventeenth = raw_tcp_call(
            cap_port,
            &format!("{{\"key\":\"{cap_key}\",\"tool\":\"room_read\",\"args\":{{}}}}\n"),
        );
        // 17th must either error on reset or return empty EOF without reaching host.
        assert!(
            !seventeenth.as_ref().is_ok_and(|s| !s.is_empty()),
            "17th connection should be closed without reply, got: {seventeenth:?}"
        );
        assert_eq!(cap_calls.load(Ordering::SeqCst), 0);

        // Once the 16 holders drop, normal calls work again.
        drop(holders);
        thread::sleep(Duration::from_millis(60));
        let (is_err, text) = mcp_call(&cap_key_file, "room_read", Value::object(vec![]));
        assert!(!is_err, "{text}");
        assert_eq!(text, "ok");
    }

    #[test]
    fn without_a_room_the_tool_says_so() {
        let dir = GuardDir::new("no-room");
        let key_path = dir.path().join("session-key.json");

        let pipe = Pipe::new();
        let (reply_tx, reply_rx) = mpsc::channel::<String>();
        let reader = PipeReader(pipe.clone());
        let serve_path = key_path.clone();

        let server_thread = thread::spawn(move || {
            let mut writer = LineWriter(reply_tx, Vec::new());
            miny_room::serve(reader, &mut writer, &serve_path).unwrap();
        });

        let send_call = |id: u64| -> (bool, String) {
            let req = format!(
                r#"{{"jsonrpc":"2.0","id":{id},"method":"tools/call","params":{{"name":"room_read","arguments":{{}}}}}}"#
            );
            pipe.push(format!("{req}\n").as_bytes());
            let line = reply_rx.recv_timeout(Duration::from_secs(3)).unwrap();
            parse_mcp_tool_reply(line.trim())
        };

        // 1. Key file missing.
        let (is_err, text) = send_call(1);
        assert!(is_err);
        assert_eq!(text, room_text::NOT_IN_ROOM);

        // 2. Corrupt key file.
        fs::write(&key_path, "{bozuk dosya").unwrap();
        let (is_err, text) = send_call(2);
        assert!(is_err);
        assert_eq!(text, room_text::NOT_IN_ROOM);

        // 3. Valid JSON pointing to a closed port.
        let dead_port = closed_port();
        fs::write(
            &key_path,
            format!(r#"{{"v":1,"port":{dead_port},"key":"{}"}}"#, "b".repeat(64)),
        )
        .unwrap();
        let (is_err, text) = send_call(3);
        assert!(is_err);
        assert_eq!(text, room_text::NOT_IN_ROOM);

        // 4. Room opens later -> same `miny_room::serve` instance re-reads key file and succeeds!
        let link = RoomLink::start(
            dir.path().to_path_buf(),
            Arc::new(|call| {
                let _ = call.reply.send(Ok("Oda açıldı!".to_owned()));
            }),
        )
        .unwrap();
        let real_key_path = link.register(SessionId(3)).unwrap();
        fs::copy(&real_key_path, &key_path).unwrap();

        let (is_err, text) = send_call(4);
        assert!(!is_err, "{text}");
        assert_eq!(text, "Oda açıldı!");

        pipe.close();
        server_thread.join().unwrap();
    }

    #[test]
    fn dropping_the_link_closes_the_port_and_deletes_keys() {
        let dir = GuardDir::new("drop");
        let link = RoomLink::start(
            dir.path().to_path_buf(),
            Arc::new(|call| {
                let _ = call.reply.send(Ok("ok".to_owned()));
            }),
        )
        .unwrap();

        let k1 = link.register(SessionId(1)).unwrap();
        let k2 = link.register(SessionId(2)).unwrap();
        assert!(k1.is_file());
        assert!(k2.is_file());
        let expected_name = format!("{}-s1.json", std::process::id());
        assert_eq!(
            k1.file_name().unwrap().to_str(),
            Some(expected_name.as_str())
        );

        let (port, _) = read_key_file(&k1);
        let addr = SocketAddr::from(([127, 0, 0, 1], port));

        // Open a slow connection that sends 1 byte and stays open while `link` drops.
        let mut slow = TcpStream::connect_timeout(&addr, Duration::from_secs(1)).unwrap();
        let _ = slow.write_all(b"{");

        let started = Instant::now();
        drop(link);
        let elapsed = started.elapsed();

        assert!(
            elapsed < Duration::from_secs(1),
            "Drop took too long with slow connection open: {elapsed:?}"
        );
        assert!(!k1.exists(), "key file 1 must be deleted on Drop");
        assert!(!k2.exists(), "key file 2 must be deleted on Drop");
        assert!(
            TcpStream::connect_timeout(&addr, Duration::from_millis(300)).is_err(),
            "port must be closed after Drop"
        );
        drop(slow);
    }

    #[test]
    fn only_dead_key_files_of_other_processes_are_removed() {
        let dir = GuardDir::new("dead-sweep");
        let dead_port = closed_port();
        let live_listener = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let live_port = live_listener.local_addr().unwrap().port();

        let own_pid = std::process::id();
        // Other programs that run as long as this test.
        let (program, args): (_, &[&str]) =
            if cfg!(windows) { ("ping", &["-n", "60", "127.0.0.1"]) } else { ("sleep", &["60"]) };
        let start = || Command::new(program).args(args).stdout(Stdio::null()).spawn().unwrap();
        let mut others = [start(), start()];
        let [other_pid_1, other_pid_2] = [others[0].id(), others[1].id()];

        let own_file = dir.path().join(format!("{own_pid}-s99.json"));
        let foreign_dead = dir.path().join(format!("{other_pid_1}-s1.json"));
        let foreign_corrupt = dir.path().join(format!("{other_pid_1}-s2.json"));
        let foreign_live = dir.path().join(format!("{other_pid_2}-s3.json"));
        let unrelated_1 = dir.path().join("notes.json");
        let unrelated_2 = dir.path().join("abc-s1.json");
        let unrelated_3 = dir.path().join(format!("{other_pid_1}-x1.json"));

        let dead_json = format!(r#"{{"v":1,"port":{dead_port},"key":"{}"}}"#, "c".repeat(64));
        let live_json = format!(r#"{{"v":1,"port":{live_port},"key":"{}"}}"#, "d".repeat(64));

        fs::write(&own_file, &dead_json).unwrap();
        fs::write(&foreign_dead, &dead_json).unwrap();
        fs::write(&foreign_corrupt, "{broken").unwrap();
        fs::write(&foreign_live, &live_json).unwrap();
        fs::write(&unrelated_1, "{}").unwrap();
        fs::write(&unrelated_2, &dead_json).unwrap();
        fs::write(&unrelated_3, &dead_json).unwrap();

        let _link = RoomLink::start(
            dir.path().to_path_buf(),
            Arc::new(|call| {
                let _ = call.reply.send(Ok("ok".to_owned()));
            }),
        )
        .unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        while (foreign_dead.exists() || foreign_corrupt.exists()) && Instant::now() < deadline {
            thread::sleep(Duration::from_millis(15));
        }

        assert!(
            !foreign_dead.exists(),
            "foreign dead key file must be removed"
        );
        assert!(
            !foreign_corrupt.exists(),
            "foreign corrupt key file must be removed"
        );
        assert!(own_file.exists(), "own process file must stay");
        assert!(foreign_live.exists(), "foreign live key file must stay");
        assert!(unrelated_1.exists(), "unrelated file must stay");
        assert!(unrelated_2.exists(), "non-matching pid file must stay");
        assert!(unrelated_3.exists(), "non-matching session file must stay");
        drop(live_listener);
        for other in &mut others {
            let _ = other.kill();
            let _ = other.wait();
        }
    }

    #[cfg(windows)]
    #[test]
    fn keys_of_a_crash_are_gone_before_the_first_new_key() {
        let dir = GuardDir::new("crash");
        let mut ended = Command::new("cmd").args(["/C", "exit"]).spawn().unwrap();
        ended.wait().unwrap();
        // Even if another program listens on that port now.
        let other = TcpListener::bind(SocketAddr::from(([127, 0, 0, 1], 0))).unwrap();
        let port = other.local_addr().unwrap().port();
        let file = dir.path().join(format!("{}-s1.json", ended.id()));
        fs::write(&file, format!(r#"{{"v":1,"port":{port},"key":"{}"}}"#, "e".repeat(64))).unwrap();
        drop(ended);
        let _link = RoomLink::start(dir.path().to_path_buf(), Arc::new(|_| {})).unwrap();
        assert!(!file.exists());
    }

    #[test]
    fn an_answer_that_is_too_long_is_replaced() {
        let dir = GuardDir::new("long");
        let on_call = |call: RoomCall| {
            let _ = call.reply.send(Ok("a".repeat(MAX_RESPONSE_BYTES)));
        };
        let link = RoomLink::start(dir.path().to_path_buf(), Arc::new(on_call)).unwrap();
        let key = link.register(SessionId(1)).unwrap();
        assert_eq!(mcp_call(&key, "room_read", Value::object(vec![])), (true, REPLY_TOO_LONG.to_owned()));
    }

    #[test]
    fn an_unanswered_call_times_out() {
        let dir = GuardDir::new("timeout");
        type ReplyTx = SyncSender<Result<String, String>>;
        let held_senders: Arc<Mutex<Vec<ReplyTx>>> = Arc::new(Mutex::new(Vec::new()));
        let held_cb = held_senders.clone();

        let timeouts = Timeouts {
            read: Duration::from_secs(2),
            write: Duration::from_secs(2),
            reply: Duration::from_millis(150),
            probe: Duration::from_millis(100),
        };

        let link = RoomLink::start_with_timeouts(
            dir.path().to_path_buf(),
            Arc::new(move |call| match call.tool {
                // Hold the sender without replying -> server times out after 150ms.
                RoomTool::Read => held_cb.lock().unwrap().push(call.reply),
                // Drop the sender immediately -> disconnected.
                RoomTool::Status => drop(call.reply),
                _ => {
                    let _ = call.reply.send(Ok("ok".to_owned()));
                }
            }),
            timeouts,
        )
        .unwrap();

        let key_file = link.register(SessionId(4)).unwrap();

        let started = Instant::now();
        let (is_err, text) = mcp_call(&key_file, "room_read", Value::object(vec![]));
        assert!(is_err);
        assert_eq!(text, NO_REPLY);
        assert!(started.elapsed() < Duration::from_secs(1));

        let started = Instant::now();
        let (is_err, text) = mcp_call(&key_file, "room_status", Value::object(vec![]));
        assert!(is_err);
        assert_eq!(text, NO_REPLY);
        assert!(started.elapsed() < Duration::from_secs(1));

        held_senders.lock().unwrap().clear();
    }
}
