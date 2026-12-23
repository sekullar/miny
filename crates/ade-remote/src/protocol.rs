//! Transport-independent remote protocol: typed requests, responses and events plus their JSON
//! codec. A phone is always the client; every message is a single JSON object.
//!
//! ```text
//! request : {"v":1,"id":7,"op":"send","session":"s3","text":"merhaba"}
//! response: {"v":1,"id":7,"ok":true,"data":{...}}   |   {"v":1,"id":7,"ok":false,"error":{"code":"forbidden","message":"..."}}
//! event   : {"v":1,"seq":12,"event":"approval-needed","session":"s3","detail":"Bash"}
//! ```
//!
//! Error messages are fixed strings: they never echo what the other device sent.

use crate::json::{self, Value};

pub const PROTOCOL_VERSION: u64 = 1;
/// Largest accepted message (matches the Phoneix bridge limit).
pub const MAX_MESSAGE_BYTES: usize = 512 * 1024;
/// Largest text a phone may submit to a session.
pub const MAX_TEXT_BYTES: usize = 16 * 1024;
pub const MAX_PATH_BYTES: usize = 520;
pub const MAX_ID_LEN: usize = 64;
/// Longest `detail` carried by an event (tool name or short reason, never chat content).
pub const MAX_EVENT_DETAIL_BYTES: usize = 200;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Agent {
    Claude,
    Codex,
    Agy,
}

impl Agent {
    pub fn as_str(self) -> &'static str {
        match self {
            Agent::Claude => "claude",
            Agent::Codex => "codex",
            Agent::Agy => "agy",
        }
    }

    pub fn parse(s: &str) -> Option<Agent> {
        match s {
            "claude" => Some(Agent::Claude),
            "codex" => Some(Agent::Codex),
            "agy" => Some(Agent::Agy),
            _ => None,
        }
    }
}

/// Answer to a permission card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Decision {
    Allow,
    AllowAlways,
    Deny,
}

impl Decision {
    pub fn parse(s: &str) -> Option<Decision> {
        match s {
            "allow" => Some(Decision::Allow),
            "allow-always" => Some(Decision::AllowAlways),
            "deny" => Some(Decision::Deny),
            _ => None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Request {
    List,
    /// `older`: first load more of the conversation's history (the phone's "older messages").
    Snapshot { session: String, older: bool },
    Subscribe { session: String },
    Unsubscribe { session: String },
    Ack { seq: u64 },
    /// Events after `after` (last sequence number the phone has seen; 0 = from the start).
    Events { after: u64 },
    SendMessage { session: String, text: String },
    Decide { session: String, approval: String, decision: Decision },
    /// Pick option `number` of the numbered menu the session shows (an agent question, a plan or
    /// permission prompt). `text` is the typed answer for a free-text option.
    Choose { session: String, number: u8, text: Option<String> },
    Start { agent: Agent, cwd: String },
    Stop { session: String },
}

/// A decoded request together with the id its response must carry.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Frame {
    pub id: u64,
    pub request: Request,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ErrorCode {
    BadRequest,
    Unsupported,
    Forbidden,
    RateLimited,
    NotFound,
    TooLarge,
    Internal,
}

impl ErrorCode {
    pub fn as_str(self) -> &'static str {
        match self {
            ErrorCode::BadRequest => "bad-request",
            ErrorCode::Unsupported => "unsupported",
            ErrorCode::Forbidden => "forbidden",
            ErrorCode::RateLimited => "rate-limited",
            ErrorCode::NotFound => "not-found",
            ErrorCode::TooLarge => "too-large",
            ErrorCode::Internal => "internal",
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RemoteError {
    pub code: ErrorCode,
    pub message: &'static str,
}

impl RemoteError {
    pub fn new(code: ErrorCode, message: &'static str) -> Self {
        Self { code, message }
    }
}

/// A request that could not be decoded; `id` is set when it was readable.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DecodeError {
    pub id: Option<u64>,
    pub error: RemoteError,
}

impl DecodeError {
    pub fn into_response(self) -> Response {
        Response::err(self.id.unwrap_or(0), self.error)
    }
}

fn bad(id: Option<u64>, message: &'static str) -> DecodeError {
    DecodeError {
        id,
        error: RemoteError::new(ErrorCode::BadRequest, message),
    }
}

/// Session and approval ids: short, printable, no separators or whitespace.
pub fn is_valid_id(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= MAX_ID_LEN
        && s.bytes()
            .all(|b| b.is_ascii_alphanumeric() || b == b'-' || b == b'_')
}

fn has_control(s: &str) -> bool {
    s.chars().any(|c| (c as u32) < 0x20 || c as u32 == 0x7f)
}

/// Decode one request message.
pub fn decode_request(text: &str) -> Result<Frame, DecodeError> {
    if text.len() > MAX_MESSAGE_BYTES {
        return Err(DecodeError {
            id: None,
            error: RemoteError::new(ErrorCode::TooLarge, "message too large"),
        });
    }
    let value = json::parse(text, MAX_MESSAGE_BYTES).map_err(|_| bad(None, "invalid json"))?;
    if !matches!(value, Value::Object(_)) {
        return Err(bad(None, "expected an object"));
    }
    let id = value
        .get("id")
        .and_then(Value::as_u64)
        .ok_or_else(|| bad(None, "missing id"))?;
    match value.get("v").and_then(Value::as_u64) {
        Some(PROTOCOL_VERSION) => {}
        _ => {
            return Err(DecodeError {
                id: Some(id),
                error: RemoteError::new(ErrorCode::Unsupported, "unsupported protocol version"),
            });
        }
    }
    let op = value
        .get("op")
        .and_then(Value::as_str)
        .ok_or_else(|| bad(Some(id), "missing op"))?;

    let session = || -> Result<String, DecodeError> {
        let s = value
            .get("session")
            .and_then(Value::as_str)
            .ok_or_else(|| bad(Some(id), "missing session"))?;
        if is_valid_id(s) {
            Ok(s.to_owned())
        } else {
            Err(bad(Some(id), "invalid session id"))
        }
    };

    let request = match op {
        "list" => Request::List,
        "snapshot" => Request::Snapshot {
            session: session()?,
            older: value.get("older").and_then(Value::as_bool).unwrap_or(false),
        },
        "subscribe" => Request::Subscribe { session: session()? },
        "unsubscribe" => Request::Unsubscribe { session: session()? },
        "ack" => Request::Ack {
            seq: value
                .get("seq")
                .and_then(Value::as_u64)
                .ok_or_else(|| bad(Some(id), "missing seq"))?,
        },
        "events" => Request::Events {
            after: match value.get("after") {
                None => 0,
                Some(v) => v.as_u64().ok_or_else(|| bad(Some(id), "invalid after"))?,
            },
        },
        "send" => {
            let session = session()?;
            let text = value
                .get("text")
                .and_then(Value::as_str)
                .ok_or_else(|| bad(Some(id), "missing text"))?;
            if text.trim().is_empty() {
                return Err(bad(Some(id), "empty text"));
            }
            if text.len() > MAX_TEXT_BYTES {
                return Err(DecodeError {
                    id: Some(id),
                    error: RemoteError::new(ErrorCode::TooLarge, "text too large"),
                });
            }
            if text.contains('\0') {
                return Err(bad(Some(id), "invalid text"));
            }
            Request::SendMessage {
                session,
                text: text.to_owned(),
            }
        }
        "decide" => {
            let session = session()?;
            let approval = value
                .get("approval")
                .and_then(Value::as_str)
                .filter(|s| is_valid_id(s))
                .ok_or_else(|| bad(Some(id), "invalid approval id"))?
                .to_owned();
            let decision = value
                .get("decision")
                .and_then(Value::as_str)
                .and_then(Decision::parse)
                .ok_or_else(|| bad(Some(id), "invalid decision"))?;
            Request::Decide {
                session,
                approval,
                decision,
            }
        }
        "choose" => {
            let session = session()?;
            let number = value
                .get("number")
                .and_then(Value::as_u64)
                .filter(|n| (1..=9).contains(n))
                .ok_or_else(|| bad(Some(id), "invalid option"))? as u8;
            let text = match value.get("text") {
                None | Some(Value::Null) => None,
                Some(v) => {
                    let t = v.as_str().ok_or_else(|| bad(Some(id), "invalid text"))?;
                    if t.len() > MAX_TEXT_BYTES {
                        return Err(DecodeError {
                            id: Some(id),
                            error: RemoteError::new(ErrorCode::TooLarge, "text too large"),
                        });
                    }
                    if t.contains('\0') {
                        return Err(bad(Some(id), "invalid text"));
                    }
                    (!t.trim().is_empty()).then(|| t.to_owned())
                }
            };
            Request::Choose { session, number, text }
        }
        "start" => {
            let agent = value
                .get("agent")
                .and_then(Value::as_str)
                .and_then(Agent::parse)
                .ok_or_else(|| bad(Some(id), "invalid agent"))?;
            let cwd = value
                .get("cwd")
                .and_then(Value::as_str)
                .filter(|s| !s.is_empty() && s.len() <= MAX_PATH_BYTES && !has_control(s))
                .ok_or_else(|| bad(Some(id), "invalid folder"))?
                .to_owned();
            Request::Start { agent, cwd }
        }
        "stop" => Request::Stop { session: session()? },
        _ => {
            return Err(DecodeError {
                id: Some(id),
                error: RemoteError::new(ErrorCode::Unsupported, "unknown operation"),
            });
        }
    };
    Ok(Frame { id, request })
}

/// A response to one request.
#[derive(Clone, Debug, PartialEq)]
pub struct Response {
    pub id: u64,
    pub result: Result<Value, RemoteError>,
}

impl Response {
    pub fn ok(id: u64, data: Value) -> Self {
        Self {
            id,
            result: Ok(data),
        }
    }

    pub fn err(id: u64, error: RemoteError) -> Self {
        Self {
            id,
            result: Err(error),
        }
    }
}

pub fn encode_response(response: &Response) -> String {
    let mut fields = vec![
        ("v", Value::uint(PROTOCOL_VERSION)),
        ("id", Value::uint(response.id)),
    ];
    match &response.result {
        Ok(data) => {
            fields.push(("ok", Value::Bool(true)));
            fields.push(("data", data.clone()));
        }
        Err(e) => {
            fields.push(("ok", Value::Bool(false)));
            fields.push((
                "error",
                Value::object(vec![
                    ("code", Value::str(e.code.as_str())),
                    ("message", Value::str(e.message)),
                ]),
            ));
        }
    }
    json::to_string(&Value::object(fields))
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum EventKind {
    SessionFinished,
    ApprovalNeeded,
    SessionError,
    SessionUpdated,
}

impl EventKind {
    pub fn as_str(self) -> &'static str {
        match self {
            EventKind::SessionFinished => "session-finished",
            EventKind::ApprovalNeeded => "approval-needed",
            EventKind::SessionError => "session-error",
            EventKind::SessionUpdated => "session-updated",
        }
    }
}

/// One entry of the replayable event queue.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct EventRecord {
    pub seq: u64,
    pub kind: EventKind,
    pub session: String,
    /// Short non-content hint (for example the tool waiting for approval).
    pub detail: Option<String>,
}

/// The event as a JSON object (used inside `events` replies and as a pushed message).
pub fn event_value(event: &EventRecord) -> Value {
    let mut fields = vec![
        ("v", Value::uint(PROTOCOL_VERSION)),
        ("seq", Value::uint(event.seq)),
        ("event", Value::str(event.kind.as_str())),
        ("session", Value::str(event.session.clone())),
    ];
    if let Some(detail) = &event.detail {
        fields.push(("detail", Value::str(detail.clone())));
    }
    Value::object(fields)
}

pub fn encode_event(event: &EventRecord) -> String {
    json::to_string(&event_value(event))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn decode(text: &str) -> Result<Frame, DecodeError> {
        decode_request(text)
    }

    #[test]
    fn decodes_every_operation() {
        let cases: Vec<(&str, Request)> = vec![
            (r#"{"v":1,"id":1,"op":"list"}"#, Request::List),
            (
                r#"{"v":1,"id":1,"op":"snapshot","session":"s1"}"#,
                Request::Snapshot { session: "s1".into(), older: false },
            ),
            (
                r#"{"v":1,"id":1,"op":"subscribe","session":"s-1_a"}"#,
                Request::Subscribe { session: "s-1_a".into() },
            ),
            (
                r#"{"v":1,"id":1,"op":"unsubscribe","session":"s1"}"#,
                Request::Unsubscribe { session: "s1".into() },
            ),
            (r#"{"v":1,"id":1,"op":"ack","seq":9}"#, Request::Ack { seq: 9 }),
            (r#"{"v":1,"id":1,"op":"events"}"#, Request::Events { after: 0 }),
            (r#"{"v":1,"id":1,"op":"events","after":12}"#, Request::Events { after: 12 }),
            (
                r#"{"v":1,"id":1,"op":"send","session":"s1","text":"merhaba\nd\u00fcnya"}"#,
                Request::SendMessage {
                    session: "s1".into(),
                    text: "merhaba\ndünya".into(),
                },
            ),
            (
                r#"{"v":1,"id":1,"op":"decide","session":"s1","approval":"a7","decision":"allow-always"}"#,
                Request::Decide {
                    session: "s1".into(),
                    approval: "a7".into(),
                    decision: Decision::AllowAlways,
                },
            ),
            (
                r#"{"v":1,"id":1,"op":"start","agent":"codex","cwd":"C:\\Users\\x\\proje"}"#,
                Request::Start {
                    agent: Agent::Codex,
                    cwd: "C:\\Users\\x\\proje".into(),
                },
            ),
            (
                r#"{"v":1,"id":1,"op":"stop","session":"s1"}"#,
                Request::Stop { session: "s1".into() },
            ),
        ];
        for (text, expected) in cases {
            let frame = decode(text).unwrap_or_else(|e| panic!("{text}: {e:?}"));
            assert_eq!(frame.id, 1);
            assert_eq!(frame.request, expected, "{text}");
        }
    }

    #[test]
    fn rejects_bad_input_with_the_right_code_and_id() {
        let code = |text: &str| decode(text).unwrap_err();
        assert_eq!(code("nope").error.code, ErrorCode::BadRequest);
        assert_eq!(code("nope").id, None);
        assert_eq!(code("[1]").error.code, ErrorCode::BadRequest);
        assert_eq!(code(r#"{"v":1,"op":"list"}"#).error.code, ErrorCode::BadRequest);
        let e = code(r#"{"v":2,"id":4,"op":"list"}"#);
        assert_eq!((e.id, e.error.code), (Some(4), ErrorCode::Unsupported));
        let e = code(r#"{"v":1,"id":5,"op":"format-disk"}"#);
        assert_eq!((e.id, e.error.code), (Some(5), ErrorCode::Unsupported));
        let e = code(r#"{"v":1,"id":6,"op":"snapshot","session":"a b"}"#);
        assert_eq!((e.id, e.error.code), (Some(6), ErrorCode::BadRequest));
        assert!(decode(r#"{"v":1,"id":1,"op":"snapshot","session":"../etc"}"#).is_err());
        assert!(decode(r#"{"v":1,"id":1,"op":"events","after":-1}"#).is_err());
        assert!(decode(r#"{"v":1,"id":1,"op":"events","after":"x"}"#).is_err());
        assert!(decode(r#"{"v":1,"id":1,"op":"decide","session":"s","approval":"a","decision":"maybe"}"#).is_err());
        assert!(decode(r#"{"v":1,"id":1,"op":"start","agent":"bash","cwd":"C:\\x"}"#).is_err());
        assert!(decode(r#"{"v":1,"id":1,"op":"start","agent":"claude","cwd":"C:\\x\u0007"}"#).is_err());
        assert!(decode(r#"{"v":1,"id":1,"op":"send","session":"s","text":"   "}"#).is_err());
        assert!(decode(r#"{"v":1,"id":1,"op":"send","session":"s","text":"a\u0000b"}"#).is_err());
    }

    #[test]
    fn enforces_size_limits() {
        let long_text = "x".repeat(MAX_TEXT_BYTES + 1);
        let msg = format!(r#"{{"v":1,"id":3,"op":"send","session":"s","text":"{long_text}"}}"#);
        let e = decode(&msg).unwrap_err();
        assert_eq!((e.id, e.error.code), (Some(3), ErrorCode::TooLarge));
        let huge = " ".repeat(MAX_MESSAGE_BYTES + 1);
        assert_eq!(decode(&huge).unwrap_err().error.code, ErrorCode::TooLarge);
        let long_id = "a".repeat(MAX_ID_LEN + 1);
        assert!(!is_valid_id(&long_id));
        assert!(is_valid_id(&"a".repeat(MAX_ID_LEN)));
        assert!(!is_valid_id(""));
    }

    #[test]
    fn responses_and_events_encode_to_the_documented_shape() {
        let ok = Response::ok(7, Value::object(vec![("n", Value::uint(2))]));
        assert_eq!(encode_response(&ok), r#"{"v":1,"id":7,"ok":true,"data":{"n":2}}"#);
        let err = Response::err(8, RemoteError::new(ErrorCode::Forbidden, "not allowed"));
        assert_eq!(
            encode_response(&err),
            r#"{"v":1,"id":8,"ok":false,"error":{"code":"forbidden","message":"not allowed"}}"#
        );
        let ev = EventRecord {
            seq: 12,
            kind: EventKind::ApprovalNeeded,
            session: "s3".into(),
            detail: Some("Bash".into()),
        };
        assert_eq!(
            encode_event(&ev),
            r#"{"v":1,"seq":12,"event":"approval-needed","session":"s3","detail":"Bash"}"#
        );
        let bare = EventRecord { detail: None, ..ev };
        assert!(!encode_event(&bare).contains("detail"));
    }

    #[test]
    fn decode_errors_become_responses_without_echoing_input() {
        let e = decode(r#"{"v":1,"id":9,"op":"snapshot","session":"<script>"}"#).unwrap_err();
        let text = encode_response(&e.into_response());
        assert!(text.contains(r#""id":9"#));
        assert!(!text.contains("script"), "foreign input must never be echoed");
    }
}
