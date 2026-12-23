//! The stateful brain of remote management: one entry point that takes a request from a paired
//! device and returns the encoded response, applying permissions, rate limits and the privacy
//! rules on the way. It is independent of the transport and of the app model: the data it serves
//! comes from a [`Backend`], so everything here is testable with a fake one.
//!
//! Privacy rules enforced here:
//! - Chat content (`snapshot`) is only served to a device that subscribed to that session.
//! - Events carry session ids and short hints only, never chat content.
//! - The activity log records who did what and when, never content.

use std::collections::{HashMap, HashSet, VecDeque};

use crate::access::{DeviceBook, DeviceId};
use crate::guard::RateLimiter;
use crate::json::{self, Value};
use crate::protocol::{
    Agent, Decision, ErrorCode, EventKind, RemoteError, Request, Response, decode_request, encode_response,
    event_value,
};
use crate::queue::EventQueue;

/// Largest snapshot a phone is sent (the last blocks of a conversation).
pub const SNAPSHOT_MAX_BYTES: usize = 200 * 1024;
const LOG_CAPACITY: usize = 200;
/// Requests a device may burst, and its sustained rate per second.
const RATE_BURST: u32 = 20;
const RATE_PER_SECOND: u32 = 10;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SessionStatus {
    Working,
    Idle,
    WaitingApproval,
    Finished,
    Error,
}

impl SessionStatus {
    pub fn as_str(self) -> &'static str {
        match self {
            SessionStatus::Working => "working",
            SessionStatus::Idle => "idle",
            SessionStatus::WaitingApproval => "waiting-approval",
            SessionStatus::Finished => "finished",
            SessionStatus::Error => "error",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SessionInfo {
    pub id: String,
    pub agent: Agent,
    pub title: String,
    /// Short project label (folder name), not a full path.
    pub project: String,
    pub status: SessionStatus,
    pub ram_bytes: Option<u64>,
}

/// Where the data comes from (the app model in Miny, a fake in tests).
pub trait Backend {
    fn sessions(&self) -> Vec<SessionInfo>;
    /// The latest blocks of one session, serialised to at most `max_bytes`; `None` if unknown.
    fn snapshot(&mut self, session: &str, max_bytes: usize) -> Option<Value>;
    /// Load more of a session's conversation history before the next snapshot (best effort).
    fn load_older(&mut self, _session: &str) {}
    /// Type `text` into the session as if the user had sent it. Only called for devices allowed
    /// to send, with a validated session id and text.
    fn send_message(&mut self, _session: &str, _text: &str) -> Result<(), RemoteError> {
        Err(RemoteError::new(ErrorCode::Unsupported, "not available in this version"))
    }
    /// Answer the permission card the session is waiting on.
    fn decide(&mut self, _session: &str, _decision: Decision) -> Result<(), RemoteError> {
        Err(RemoteError::new(ErrorCode::Unsupported, "not available in this version"))
    }
    /// Pick option `number` of the menu the session shows, typing `text` for a free-text option.
    fn choose(&mut self, _session: &str, _number: u8, _text: Option<&str>) -> Result<(), RemoteError> {
        Err(RemoteError::new(ErrorCode::Unsupported, "not available in this version"))
    }
}

/// One line of the activity log shown in Settings.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct LogEntry {
    pub at_ms: u64,
    pub device: DeviceId,
    pub action: &'static str,
    pub session: Option<String>,
}

pub struct Service {
    devices: DeviceBook,
    queues: HashMap<DeviceId, EventQueue>,
    limiters: HashMap<DeviceId, RateLimiter>,
    subscriptions: HashMap<DeviceId, HashSet<String>>,
    log: VecDeque<LogEntry>,
}

impl Default for Service {
    fn default() -> Self {
        Self::new()
    }
}

impl Service {
    pub fn new() -> Self {
        Self {
            devices: DeviceBook::new(),
            queues: HashMap::new(),
            limiters: HashMap::new(),
            subscriptions: HashMap::new(),
            log: VecDeque::new(),
        }
    }

    /// A service that starts with previously paired devices.
    pub fn with_devices(devices: DeviceBook) -> Self {
        Self { devices, ..Self::new() }
    }

    pub fn devices(&self) -> &DeviceBook {
        &self.devices
    }

    /// Pairing UI: request / approve go through the book directly.
    pub fn devices_mut(&mut self) -> &mut DeviceBook {
        &mut self.devices
    }

    /// Revoke a device and forget everything that belonged to it.
    pub fn revoke(&mut self, id: DeviceId) -> bool {
        let known = self.devices.revoke(id);
        self.queues.remove(&id);
        self.limiters.remove(&id);
        self.subscriptions.remove(&id);
        known
    }

    pub fn log(&self) -> impl Iterator<Item = &LogEntry> {
        self.log.iter()
    }

    fn record(&mut self, now_ms: u64, device: DeviceId, action: &'static str, session: Option<&str>) {
        self.log.push_back(LogEntry {
            at_ms: now_ms,
            device,
            action,
            session: session.map(str::to_owned),
        });
        while self.log.len() > LOG_CAPACITY {
            self.log.pop_front();
        }
    }

    /// Announce something that happened to a session. Finished / approval / error events go to
    /// every paired device; plain updates only to devices subscribed to that session.
    pub fn publish(&mut self, kind: EventKind, session: &str, detail: Option<&str>) {
        let targets: Vec<DeviceId> = self
            .devices
            .devices()
            .iter()
            .filter(|d| self.devices.level_of(d.id).is_some())
            .map(|d| d.id)
            .collect();
        for id in targets {
            let wanted = match kind {
                EventKind::SessionUpdated => self
                    .subscriptions
                    .get(&id)
                    .is_some_and(|subs| subs.contains(session)),
                _ => true,
            };
            if wanted {
                self.queues
                    .entry(id)
                    .or_default()
                    .push(kind, session, detail);
            }
        }
    }

    /// Handle one request message from `device` and return the encoded response.
    pub fn handle(
        &mut self,
        device: DeviceId,
        text: &str,
        backend: &mut dyn Backend,
        now_ms: u64,
    ) -> String {
        encode_response(&self.respond(device, text, backend, now_ms))
    }

    fn respond(&mut self, device: DeviceId, text: &str, backend: &mut dyn Backend, now_ms: u64) -> Response {
        let frame = match decode_request(text) {
            Ok(frame) => frame,
            Err(e) => return e.into_response(),
        };
        let id = frame.id;
        if let Err(e) = self.devices.check(device, &frame.request) {
            return Response::err(id, e);
        }
        let limiter = self
            .limiters
            .entry(device)
            .or_insert_with(|| RateLimiter::new(RATE_BURST, RATE_PER_SECOND));
        if !limiter.allow(now_ms) {
            return Response::err(
                id,
                RemoteError::new(ErrorCode::RateLimited, "too many requests"),
            );
        }
        match self.execute(device, &frame.request, backend, now_ms) {
            Ok(data) => Response::ok(id, data),
            Err(e) => Response::err(id, e),
        }
    }

    fn execute(
        &mut self,
        device: DeviceId,
        request: &Request,
        backend: &mut dyn Backend,
        now_ms: u64,
    ) -> Result<Value, RemoteError> {
        match request {
            Request::List => {
                self.record(now_ms, device, "list", None);
                let sessions: Vec<Value> = backend.sessions().iter().map(session_value).collect();
                let last_seq = self.queues.get(&device).map_or(0, EventQueue::last_seq);
                Ok(Value::object(vec![
                    ("sessions", Value::Array(sessions)),
                    ("last_seq", Value::uint(last_seq)),
                ]))
            }
            Request::Subscribe { session } => {
                if !backend.sessions().iter().any(|s| s.id == *session) {
                    return Err(not_found());
                }
                self.subscriptions
                    .entry(device)
                    .or_default()
                    .insert(session.clone());
                self.record(now_ms, device, "subscribe", Some(session));
                Ok(Value::object(vec![("subscribed", Value::Bool(true))]))
            }
            Request::Unsubscribe { session } => {
                if let Some(subs) = self.subscriptions.get_mut(&device) {
                    subs.remove(session);
                }
                self.record(now_ms, device, "unsubscribe", Some(session));
                Ok(Value::object(vec![("subscribed", Value::Bool(false))]))
            }
            Request::Snapshot { session, older } => {
                let subscribed = self
                    .subscriptions
                    .get(&device)
                    .is_some_and(|subs| subs.contains(session));
                if !subscribed {
                    return Err(RemoteError::new(
                        ErrorCode::Forbidden,
                        "subscribe to the session first",
                    ));
                }
                if *older {
                    backend.load_older(session);
                }
                let snapshot = backend
                    .snapshot(session, SNAPSHOT_MAX_BYTES)
                    .ok_or_else(not_found)?;
                if json::to_string(&snapshot).len() > SNAPSHOT_MAX_BYTES {
                    return Err(RemoteError::new(ErrorCode::TooLarge, "snapshot too large"));
                }
                self.record(now_ms, device, "snapshot", Some(session));
                Ok(snapshot)
            }
            Request::Events { after } => {
                let queue = self.queues.entry(device).or_default();
                let replay = queue.since(*after);
                let last = queue.last_seq();
                Ok(Value::object(vec![
                    (
                        "events",
                        Value::Array(replay.events.iter().map(event_value).collect()),
                    ),
                    ("gap", Value::Bool(replay.gap)),
                    ("last", Value::uint(last)),
                ]))
            }
            Request::Ack { seq } => {
                self.queues.entry(device).or_default().ack(*seq);
                Ok(Value::object(vec![("acked", Value::uint(*seq))]))
            }
            Request::SendMessage { session, text } => {
                if !backend.sessions().iter().any(|s| s.id == *session) {
                    return Err(not_found());
                }
                backend.send_message(session, text)?;
                self.record(now_ms, device, "send", Some(session));
                Ok(Value::object(vec![("sent", Value::Bool(true))]))
            }
            Request::Decide { session, decision, .. } => {
                let waiting = backend
                    .sessions()
                    .iter()
                    .find(|s| s.id == *session)
                    .map(|s| s.status == SessionStatus::WaitingApproval)
                    .ok_or_else(not_found)?;
                if !waiting {
                    return Err(RemoteError::new(ErrorCode::BadRequest, "no approval is waiting"));
                }
                backend.decide(session, *decision)?;
                self.record(now_ms, device, "decide", Some(session));
                Ok(Value::object(vec![("decided", Value::Bool(true))]))
            }
            Request::Choose { session, number, text } => {
                if !backend.sessions().iter().any(|s| s.id == *session) {
                    return Err(not_found());
                }
                backend.choose(session, *number, text.as_deref())?;
                self.record(now_ms, device, "choose", Some(session));
                Ok(Value::object(vec![("chosen", Value::Bool(true))]))
            }
            // Allowed for this device's level, but not implemented in this version yet.
            Request::Start { .. } | Request::Stop { .. } => Err(RemoteError::new(
                ErrorCode::Unsupported,
                "not available in this version",
            )),
        }
    }
}

fn not_found() -> RemoteError {
    RemoteError::new(ErrorCode::NotFound, "no such session")
}

fn session_value(s: &SessionInfo) -> Value {
    let mut fields = vec![
        ("id", Value::str(s.id.clone())),
        ("agent", Value::str(s.agent.as_str())),
        ("title", Value::str(s.title.clone())),
        ("project", Value::str(s.project.clone())),
        ("status", Value::str(s.status.as_str())),
    ];
    if let Some(ram) = s.ram_bytes {
        fields.push(("ram", Value::uint(ram)));
    }
    Value::object(fields)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::access::Level;

    struct Fake {
        snapshot_len: usize,
    }

    impl Backend for Fake {
        fn sessions(&self) -> Vec<SessionInfo> {
            vec![
                SessionInfo {
                    id: "s1".into(),
                    agent: Agent::Claude,
                    title: "Ilk".into(),
                    project: "Miny".into(),
                    status: SessionStatus::Working,
                    ram_bytes: Some(250_000_000),
                },
                SessionInfo {
                    id: "s2".into(),
                    agent: Agent::Codex,
                    title: "Ikinci".into(),
                    project: "Viola".into(),
                    status: SessionStatus::Idle,
                    ram_bytes: None,
                },
            ]
        }

        fn snapshot(&mut self, session: &str, _max: usize) -> Option<Value> {
            self.sessions().iter().find(|s| s.id == session).map(|s| {
                Value::object(vec![
                    ("id", Value::str(s.id.clone())),
                    ("blocks", Value::str("x".repeat(self.snapshot_len))),
                ])
            })
        }
    }

    fn paired(service: &mut Service, level: Level) -> DeviceId {
        let id = service.devices_mut().request_pairing("Telefon").unwrap();
        assert!(service.devices_mut().approve(id, level));
        id
    }

    fn call(service: &mut Service, device: DeviceId, text: &str, now: u64) -> Value {
        let mut backend = Fake { snapshot_len: 10 };
        json::parse(&service.handle(device, text, &mut backend, now), 1 << 20).unwrap()
    }

    fn ok(v: &Value) -> bool {
        v.get("ok").and_then(Value::as_bool) == Some(true)
    }

    fn error_code(v: &Value) -> &str {
        v.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("")
    }

    #[test]
    fn unpaired_and_pending_devices_get_nothing() {
        let mut s = Service::new();
        let r = call(&mut s, 42, r#"{"v":1,"id":1,"op":"list"}"#, 0);
        assert_eq!(error_code(&r), "forbidden");
        let pending = s.devices_mut().request_pairing("Telefon").unwrap();
        let r = call(&mut s, pending, r#"{"v":1,"id":2,"op":"list"}"#, 0);
        assert_eq!(error_code(&r), "forbidden");
    }

    #[test]
    fn an_observer_lists_sessions_without_chat_content() {
        let mut s = Service::new();
        let d = paired(&mut s, Level::Observe);
        let r = call(&mut s, d, r#"{"v":1,"id":3,"op":"list"}"#, 0);
        assert!(ok(&r));
        let sessions = match r.get("data").unwrap().get("sessions").unwrap() {
            Value::Array(a) => a.clone(),
            _ => panic!("sessions must be an array"),
        };
        assert_eq!(sessions.len(), 2);
        assert_eq!(sessions[0].get("agent").and_then(Value::as_str), Some("claude"));
        assert_eq!(sessions[0].get("status").and_then(Value::as_str), Some("working"));
        assert_eq!(sessions[0].get("ram").and_then(Value::as_u64), Some(250_000_000));
        assert!(sessions[1].get("ram").is_none());
        assert_eq!(r.get("id").and_then(Value::as_u64), Some(3));
    }

    #[test]
    fn snapshots_need_a_subscription_and_are_per_device() {
        let mut s = Service::new();
        let a = paired(&mut s, Level::Observe);
        let b = paired(&mut s, Level::Observe);
        let snap = r#"{"v":1,"id":1,"op":"snapshot","session":"s1"}"#;
        assert_eq!(error_code(&call(&mut s, a, snap, 0)), "forbidden", "not subscribed yet");
        assert!(ok(&call(&mut s, a, r#"{"v":1,"id":2,"op":"subscribe","session":"s1"}"#, 0)));
        assert!(ok(&call(&mut s, a, snap, 0)));
        assert_eq!(
            error_code(&call(&mut s, b, snap, 0)),
            "forbidden",
            "another device's subscription does not count"
        );
        assert!(ok(&call(&mut s, a, r#"{"v":1,"id":3,"op":"unsubscribe","session":"s1"}"#, 0)));
        assert_eq!(error_code(&call(&mut s, a, snap, 0)), "forbidden");
        assert_eq!(
            error_code(&call(&mut s, a, r#"{"v":1,"id":4,"op":"subscribe","session":"nope"}"#, 0)),
            "not-found"
        );
    }

    #[test]
    fn oversized_snapshots_are_refused() {
        let mut s = Service::new();
        let d = paired(&mut s, Level::Observe);
        call(&mut s, d, r#"{"v":1,"id":1,"op":"subscribe","session":"s1"}"#, 0);
        let mut big = Fake { snapshot_len: SNAPSHOT_MAX_BYTES + 10 };
        let text = s.handle(d, r#"{"v":1,"id":2,"op":"snapshot","session":"s1"}"#, &mut big, 0);
        let r = json::parse(&text, 1 << 20).unwrap();
        assert_eq!(error_code(&r), "too-large");
    }

    #[test]
    fn events_reach_the_right_devices_and_replay_after_a_reconnect() {
        let mut s = Service::new();
        let a = paired(&mut s, Level::Observe);
        let b = paired(&mut s, Level::Observe);
        call(&mut s, a, r#"{"v":1,"id":1,"op":"subscribe","session":"s1"}"#, 0);
        s.publish(EventKind::SessionFinished, "s2", None); // everyone
        s.publish(EventKind::SessionUpdated, "s1", None); // only A (subscribed)
        s.publish(EventKind::ApprovalNeeded, "s1", Some("Bash")); // everyone

        let kinds = |v: &Value| -> Vec<String> {
            match v.get("data").unwrap().get("events").unwrap() {
                Value::Array(a) => a
                    .iter()
                    .map(|e| e.get("event").and_then(Value::as_str).unwrap().to_owned())
                    .collect(),
                _ => panic!(),
            }
        };
        let ra = call(&mut s, a, r#"{"v":1,"id":2,"op":"events"}"#, 0);
        assert_eq!(kinds(&ra), ["session-finished", "session-updated", "approval-needed"]);
        let rb = call(&mut s, b, r#"{"v":1,"id":3,"op":"events"}"#, 0);
        assert_eq!(kinds(&rb), ["session-finished", "approval-needed"]);

        // A saw up to 2; after reconnecting it only gets the rest, and B is unaffected by A's ack.
        assert!(ok(&call(&mut s, a, r#"{"v":1,"id":4,"op":"ack","seq":2}"#, 0)));
        let ra = call(&mut s, a, r#"{"v":1,"id":5,"op":"events","after":2}"#, 0);
        assert_eq!(kinds(&ra), ["approval-needed"]);
        let rb = call(&mut s, b, r#"{"v":1,"id":6,"op":"events"}"#, 0);
        assert_eq!(kinds(&rb).len(), 2);
        assert_eq!(ra.get("data").unwrap().get("gap").and_then(Value::as_bool), Some(false));
    }

    /// Records what the service asked the app to do.
    struct Recorder {
        sent: Vec<(String, String)>,
        decided: Vec<(String, Decision)>,
        chosen: Vec<(String, u8, Option<String>)>,
        waiting: bool,
    }

    impl Backend for Recorder {
        fn sessions(&self) -> Vec<SessionInfo> {
            vec![SessionInfo {
                id: "s1".into(),
                agent: Agent::Claude,
                title: "Ilk".into(),
                project: "Miny".into(),
                status: if self.waiting { SessionStatus::WaitingApproval } else { SessionStatus::Working },
                ram_bytes: None,
            }]
        }
        fn snapshot(&mut self, _s: &str, _m: usize) -> Option<Value> {
            None
        }
        fn send_message(&mut self, session: &str, text: &str) -> Result<(), RemoteError> {
            self.sent.push((session.into(), text.into()));
            Ok(())
        }
        fn decide(&mut self, session: &str, decision: Decision) -> Result<(), RemoteError> {
            self.decided.push((session.into(), decision));
            Ok(())
        }
        fn choose(&mut self, session: &str, number: u8, text: Option<&str>) -> Result<(), RemoteError> {
            self.chosen.push((session.into(), number, text.map(str::to_owned)));
            Ok(())
        }
    }

    fn call_with(service: &mut Service, device: DeviceId, text: &str, backend: &mut Recorder) -> Value {
        json::parse(&service.handle(device, text, backend, 0), 1 << 20).unwrap()
    }

    #[test]
    fn options_are_picked_by_approvers_but_typing_an_answer_needs_full_access() {
        let mut s = Service::new();
        let obs = paired(&mut s, Level::Observe);
        let approve = paired(&mut s, Level::Approve);
        let full = paired(&mut s, Level::Full);
        let mut b = Recorder { sent: vec![], decided: vec![], chosen: vec![], waiting: false };
        let pick = r#"{"v":1,"id":1,"op":"choose","session":"s1","number":2}"#;
        let typed = r#"{"v":1,"id":2,"op":"choose","session":"s1","number":3,"text":"mor"}"#;
        assert_eq!(error_code(&call_with(&mut s, obs, pick, &mut b)), "forbidden");
        assert!(ok(&call_with(&mut s, approve, pick, &mut b)));
        assert_eq!(error_code(&call_with(&mut s, approve, typed, &mut b)), "forbidden");
        assert!(ok(&call_with(&mut s, full, typed, &mut b)));
        assert_eq!(
            b.chosen,
            [("s1".to_owned(), 2, None), ("s1".to_owned(), 3, Some("mor".to_owned()))]
        );
        for bad in [
            r#"{"v":1,"id":3,"op":"choose","session":"s1","number":0}"#,
            r#"{"v":1,"id":3,"op":"choose","session":"s1","number":10}"#,
            r#"{"v":1,"id":3,"op":"choose","session":"s1"}"#,
        ] {
            assert_eq!(error_code(&call_with(&mut s, full, bad, &mut b)), "bad-request");
        }
        let unknown = r#"{"v":1,"id":4,"op":"choose","session":"zz","number":1}"#;
        assert_eq!(error_code(&call_with(&mut s, full, unknown, &mut b)), "not-found");
        assert!(s.log().any(|l| l.action == "choose"));
    }

    #[test]
    fn full_devices_send_messages_and_answer_approvals_and_it_is_logged_without_content() {
        let mut s = Service::new();
        let obs = paired(&mut s, Level::Observe);
        let approve = paired(&mut s, Level::Approve);
        let full = paired(&mut s, Level::Full);
        let mut b = Recorder { sent: vec![], decided: vec![], chosen: vec![], waiting: false };
        let send = r#"{"v":1,"id":1,"op":"send","session":"s1","text":"merhaba"}"#;
        assert_eq!(error_code(&call_with(&mut s, obs, send, &mut b)), "forbidden");
        assert_eq!(error_code(&call_with(&mut s, approve, send, &mut b)), "forbidden");
        assert!(b.sent.is_empty());
        assert!(ok(&call_with(&mut s, full, send, &mut b)));
        assert_eq!(b.sent, [("s1".to_owned(), "merhaba".to_owned())]);
        let unknown = r#"{"v":1,"id":2,"op":"send","session":"zz","text":"x"}"#;
        assert_eq!(error_code(&call_with(&mut s, full, unknown, &mut b)), "not-found");

        // An approval can only be answered while the session is waiting on one.
        let decide = r#"{"v":1,"id":3,"op":"decide","session":"s1","approval":"a1","decision":"allow-always"}"#;
        assert_eq!(error_code(&call_with(&mut s, approve, decide, &mut b)), "bad-request");
        b.waiting = true;
        assert!(ok(&call_with(&mut s, approve, decide, &mut b)));
        assert_eq!(b.decided, [("s1".to_owned(), Decision::AllowAlways)]);
        assert_eq!(error_code(&call_with(&mut s, obs, decide, &mut b)), "forbidden");

        let actions: Vec<&str> = s.log().map(|l| l.action).collect();
        assert!(actions.contains(&"send") && actions.contains(&"decide"));
    }

    #[test]
    fn higher_operations_are_gated_then_not_yet_available() {
        let mut s = Service::new();
        let obs = paired(&mut s, Level::Observe);
        let full = paired(&mut s, Level::Full);
        let send = r#"{"v":1,"id":1,"op":"send","session":"s1","text":"merhaba"}"#;
        assert_eq!(error_code(&call(&mut s, obs, send, 0)), "forbidden");
        assert_eq!(error_code(&call(&mut s, full, send, 0)), "unsupported");
        let decide = r#"{"v":1,"id":2,"op":"decide","session":"s1","approval":"a","decision":"allow"}"#;
        assert_eq!(error_code(&call(&mut s, obs, decide, 0)), "forbidden");
    }

    #[test]
    fn bad_requests_get_an_error_response_not_a_panic() {
        let mut s = Service::new();
        let d = paired(&mut s, Level::Full);
        assert_eq!(error_code(&call(&mut s, d, "garbage", 0)), "bad-request");
        assert_eq!(error_code(&call(&mut s, d, r#"{"v":1,"id":9,"op":"explode"}"#, 0)), "unsupported");
        let r = call(&mut s, d, r#"{"v":1,"id":9,"op":"snapshot","session":"../x"}"#, 0);
        assert_eq!((error_code(&r), r.get("id").and_then(Value::as_u64)), ("bad-request", Some(9)));
    }

    #[test]
    fn requests_are_rate_limited_per_device() {
        let mut s = Service::new();
        let a = paired(&mut s, Level::Observe);
        let b = paired(&mut s, Level::Observe);
        let list = r#"{"v":1,"id":1,"op":"list"}"#;
        for _ in 0..RATE_BURST {
            assert!(ok(&call(&mut s, a, list, 0)));
        }
        assert_eq!(error_code(&call(&mut s, a, list, 0)), "rate-limited");
        assert!(ok(&call(&mut s, b, list, 0)), "another device has its own budget");
        assert!(ok(&call(&mut s, a, list, 1_000)), "budget refills over time");
    }

    #[test]
    fn revoking_takes_effect_at_once_and_drops_the_device_state() {
        let mut s = Service::new();
        let d = paired(&mut s, Level::Observe);
        call(&mut s, d, r#"{"v":1,"id":1,"op":"subscribe","session":"s1"}"#, 0);
        s.publish(EventKind::SessionFinished, "s1", None);
        assert!(s.revoke(d));
        assert_eq!(error_code(&call(&mut s, d, r#"{"v":1,"id":2,"op":"list"}"#, 0)), "forbidden");
        s.publish(EventKind::SessionFinished, "s1", None);
        assert!(s.queues.is_empty() && s.subscriptions.is_empty() && s.limiters.is_empty());
    }

    #[test]
    fn the_activity_log_records_actions_but_never_content_and_stays_bounded() {
        let mut s = Service::new();
        let d = paired(&mut s, Level::Observe);
        call(&mut s, d, r#"{"v":1,"id":1,"op":"subscribe","session":"s1"}"#, 5);
        call(&mut s, d, r#"{"v":1,"id":2,"op":"snapshot","session":"s1"}"#, 6);
        let entries: Vec<&LogEntry> = s.log().collect();
        assert_eq!(entries.len(), 2);
        assert_eq!((entries[0].action, entries[0].at_ms), ("subscribe", 5));
        assert_eq!(entries[1].session.as_deref(), Some("s1"));
        for i in 0..(LOG_CAPACITY * 2) {
            s.record(i as u64, d, "list", None);
        }
        assert_eq!(s.log().count(), LOG_CAPACITY);
    }
}
