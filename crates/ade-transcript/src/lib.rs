//! Local, read-only access to an agent session's own transcript file so the Ministür view can be
//! rendered from real events instead of scraping the terminal.
//!
//! # Privacy contract
//! * Only the transcript of the *active* Miny session is opened (resolved through the Claude
//!   process id), never any other session or project.
//! * Content lives **only in memory**: it is never written to disk, logged, sent over a network or
//!   put into error messages. Memory is bounded (a ring buffer of the last [`MAX_ITEMS`] items,
//!   truncated strings, a byte budget per refresh).
//! * Reading is incremental (byte offset + partial-line buffer) and the caller decides when to
//!   refresh (Ministür visible only).
//! * Credentials / token files are never touched.

use std::collections::VecDeque;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};

pub mod json;
use json::{JsonValue, parse};

/// Ring buffer size (items kept in memory per session).
pub const MAX_ITEMS: usize = 400;
/// Maximum bytes read from the file per refresh call.
pub const MAX_CHUNK_BYTES: u64 = 2 * 1024 * 1024;
/// Initial look-back when a large transcript is opened for the first time.
pub const INITIAL_TAIL_BYTES: u64 = 1024 * 1024;
/// How far the history can be extended when the user scrolls to the top: each step doubles
/// the look-back and the item limit, up to these caps (memory stays bounded).
pub const MAX_ITEMS_EXTENDED: usize = 3_200;
pub const MAX_TAIL_BYTES_EXTENDED: u64 = 16 * 1024 * 1024;
/// Lines longer than this are skipped (image payloads, giant tool outputs).
pub const MAX_LINE_BYTES: usize = 512 * 1024;
/// Per-text truncation limits.
pub const MAX_TEXT_CHARS: usize = 12_000;
pub const MAX_PREVIEW_CHARS: usize = 600;
pub const MAX_DIFF_CHARS: usize = 4_000;
pub const MAX_THINKING_CHARS: usize = 4_000;
const MAX_SESSION_FILE_BYTES: u64 = 256 * 1024;

/// Identity of a Claude session. Held in memory only; never persisted or logged.
#[derive(Clone, PartialEq, Eq)]
pub struct ClaudeSessionRef {
    session_id: String,
    cwd: Option<String>,
}

impl std::fmt::Debug for ClaudeSessionRef {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // Never print the identifier.
        f.write_str("ClaudeSessionRef { .. }")
    }
}

impl ClaudeSessionRef {
    pub fn new(session_id: impl Into<String>, cwd: Option<String>) -> Self {
        Self {
            session_id: session_id.into(),
            cwd,
        }
    }
}

/// `%USERPROFILE%\.claude` (override with `MINY_CLAUDE_HOME` for tests).
pub fn claude_home() -> Option<PathBuf> {
    if let Some(p) = std::env::var_os("MINY_CLAUDE_HOME") {
        return Some(PathBuf::from(p));
    }
    let base = std::env::var_os("USERPROFILE").or_else(|| std::env::var_os("HOME"))?;
    Some(PathBuf::from(base).join(".claude"))
}

/// Encode a working directory the way Claude names its per-project folders: every character
/// that is not an ASCII letter or digit becomes `-`.
pub fn encode_project_dir(cwd: &str) -> String {
    cwd.chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .collect()
}

fn is_safe_component(s: &str) -> bool {
    !s.is_empty()
        && s.len() <= 128
        && s.chars()
            .all(|c| c.is_ascii_alphanumeric() || c == '-' || c == '_')
}

fn obj_get<'a>(v: &'a JsonValue, key: &str) -> Option<&'a JsonValue> {
    match v {
        JsonValue::Object(items) => items.iter().find(|(k, _)| k == key).map(|(_, v)| v),
        _ => None,
    }
}

fn as_str(v: &JsonValue) -> Option<&str> {
    match v {
        JsonValue::String(s) => Some(s.as_str()),
        _ => None,
    }
}

fn as_bool(v: &JsonValue) -> Option<bool> {
    match v {
        JsonValue::Bool(b) => Some(*b),
        _ => None,
    }
}

fn as_array(v: &JsonValue) -> Option<&[JsonValue]> {
    match v {
        JsonValue::Array(a) => Some(a.as_slice()),
        _ => None,
    }
}

/// Find the live Claude session among candidate process ids (the session's process tree):
/// `<home>\sessions\<pid>.json` exists only for a running Claude process. Reads exactly two
/// fields (`sessionId`, `cwd`); everything else is dropped.
pub fn find_claude_session(home: &Path, candidate_pids: &[u32]) -> Option<ClaudeSessionRef> {
    for pid in candidate_pids {
        let path = home.join("sessions").join(format!("{pid}.json"));
        let Ok(meta) = std::fs::metadata(&path) else {
            continue;
        };
        if meta.len() == 0 || meta.len() > MAX_SESSION_FILE_BYTES {
            continue;
        }
        let Ok(text) = std::fs::read_to_string(&path) else {
            continue;
        };
        let Ok(value) = parse(&text) else {
            continue;
        };
        let Some(id) = obj_get(&value, "sessionId").and_then(as_str) else {
            continue;
        };
        if !is_safe_component(id) {
            continue;
        }
        let cwd = obj_get(&value, "cwd").and_then(as_str).map(str::to_owned);
        return Some(ClaudeSessionRef::new(id, cwd));
    }
    None
}

/// Resolve the transcript path of a Claude session. Tries the encoded project folder first and
/// falls back to scanning the project folders for `<sessionId>.jsonl`.
pub fn find_claude_transcript(home: &Path, session: &ClaudeSessionRef) -> Option<PathBuf> {
    let projects = home.join("projects");
    let file = format!("{}.jsonl", session.session_id);
    if let Some(cwd) = &session.cwd {
        let direct = projects.join(encode_project_dir(cwd)).join(&file);
        if direct.is_file() {
            return Some(direct);
        }
    }
    let entries = std::fs::read_dir(&projects).ok()?;
    for entry in entries.flatten() {
        let candidate = entry.path().join(&file);
        if candidate.is_file() {
            return Some(candidate);
        }
    }
    None
}

/// Bytes of a transcript's start that are searched for its `derived-from` record.
const DERIVED_HEAD_BYTES: usize = 16 * 1024;
/// A conversation can be compacted several times; stop following after this many hops.
const MAX_COMPACTION_HOPS: usize = 6;
/// How long after a successor appears its parent may still be written and count as "left behind".
const COMPACTION_SLACK: std::time::Duration = std::time::Duration::from_secs(300);

/// Conversation ids a transcript was compacted from, read from the `derived-from` record near its
/// start. Plain forks (a deliberate branch of the conversation) and resumes do not count: only a
/// record that lists `via: "compact"` makes the parent's conversation continue in this file.
fn compacted_from(path: &Path) -> Vec<String> {
    let mut head = vec![0u8; DERIVED_HEAD_BYTES];
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(read) = file.read(&mut head) else {
        return Vec::new();
    };
    head.truncate(read);
    let text = String::from_utf8_lossy(&head);
    for line in text.lines().take(40) {
        if !line.contains("\"derived-from\"") {
            continue;
        }
        let Ok(value) = parse(line) else {
            continue;
        };
        let Some(JsonValue::Array(items)) = obj_get(&value, "sessions") else {
            continue;
        };
        return items
            .iter()
            .filter(|i| obj_get(i, "via").and_then(as_str) == Some("compact"))
            .filter_map(|i| obj_get(i, "id").and_then(as_str))
            .filter(|id| is_safe_component(id))
            .map(str::to_owned)
            .collect();
    }
    Vec::new()
}

/// The conversation that continues `session_id` after Claude Code compacted it into a new
/// transcript (a new session id), following the chain to its newest link. `None` when the
/// conversation was not moved. Only the first 16 KB of each transcript in the project folder
/// is read, so call it when a session is restored, not on a timer.
pub fn follow_compaction(home: &Path, session: &ClaudeSessionRef) -> Option<String> {
    let current_file = find_claude_transcript(home, session)?;
    let dir = current_file.parent()?.to_owned();
    let mut current = session.session_id.clone();
    let mut moved = false;
    for _ in 0..MAX_COMPACTION_HOPS {
        let mut newest: Option<(std::time::SystemTime, String)> = None;
        // A conversation that kept being written after its successor was created was resumed
        // again (the user went back to it): it is a live branch, not a stale link.
        let parent_modified = std::fs::metadata(dir.join(format!("{current}.jsonl")))
            .and_then(|m| m.modified())
            .unwrap_or(std::time::UNIX_EPOCH);
        for entry in std::fs::read_dir(&dir).ok()?.flatten() {
            let path = entry.path();
            if path.extension().and_then(|e| e.to_str()) != Some("jsonl") {
                continue;
            }
            let Some(id) = path.file_stem().and_then(|n| n.to_str()) else {
                continue;
            };
            if id == current || !is_safe_component(id) || !compacted_from(&path).contains(&current) {
                continue;
            }
            let meta = entry.metadata();
            let modified = meta.as_ref().ok().and_then(|m| m.modified().ok()).unwrap_or(std::time::UNIX_EPOCH);
            let created = meta.as_ref().ok().and_then(|m| m.created().ok()).unwrap_or(modified);
            if parent_modified > created + COMPACTION_SLACK {
                continue;
            }
            if newest.as_ref().is_none_or(|(t, _)| modified > *t) {
                newest = Some((modified, id.to_owned()));
            }
        }
        match newest {
            Some((_, id)) => {
                current = id;
                moved = true;
            }
            None => break,
        }
    }
    moved.then_some(current)
}

/// Short, display-ready information about a tool call (no raw input is kept).
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct ToolInfo {
    /// File path / pattern / command first line / url host / query (truncated).
    pub target: String,
    /// `Edit`: removed text; `Write`: empty.
    pub old_text: Option<String>,
    /// `Edit`/`Write`: added text.
    pub new_text: Option<String>,
    /// Optional human description (Bash description, sub-agent task).
    pub description: Option<String>,
    /// `TodoWrite`: `(content, status)` pairs, `status` is `pending` / `in_progress` / `completed`.
    pub todos: Vec<(String, String)>,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ItemKind {
    User(String),
    Assistant(String),
    /// Reasoning text Claude wrote (empty when it was redacted). Kept in memory only, bounded.
    Thinking(String),
    /// Output tokens reported for one assistant message (summed per turn by the UI).
    Usage {
        message_id: String,
        output_tokens: u64,
    },
    ToolUse {
        tool_use_id: String,
        name: String,
        info: ToolInfo,
    },
    ToolResult {
        tool_use_id: String,
        is_error: bool,
        preview: String,
        lines: usize,
    },
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Item {
    /// Monotonic sequence number (stable across ring-buffer eviction; used for stable UI ids).
    pub seq: u64,
    pub kind: ItemKind,
}

fn truncate(s: &str, max_chars: usize) -> String {
    if s.chars().count() <= max_chars {
        return s.to_owned();
    }
    let mut out: String = s.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn first_line(s: &str) -> &str {
    s.lines().find(|l| !l.trim().is_empty()).unwrap_or("").trim()
}

fn url_host(url: &str) -> String {
    let rest = url.split_once("://").map(|(_, r)| r).unwrap_or(url);
    rest.split(['/', '?', '#']).next().unwrap_or("").to_owned()
}

fn tool_info(name: &str, input: Option<&JsonValue>) -> ToolInfo {
    let get = |k: &str| input.and_then(|i| obj_get(i, k)).and_then(as_str);
    let mut info = ToolInfo::default();
    match name {
        "Read" | "Edit" | "MultiEdit" | "Write" | "NotebookEdit" => {
            info.target = get("file_path")
                .or_else(|| get("notebook_path"))
                .unwrap_or("")
                .to_owned();
            if name == "Edit" {
                info.old_text = get("old_string").map(|s| truncate(s, MAX_DIFF_CHARS));
                info.new_text = get("new_string").map(|s| truncate(s, MAX_DIFF_CHARS));
            } else if name == "Write" {
                info.new_text = get("content").map(|s| truncate(s, MAX_DIFF_CHARS));
            } else if name == "MultiEdit" {
                let mut olds = String::new();
                let mut news = String::new();
                if let Some(edits) = input.and_then(|i| obj_get(i, "edits")).and_then(as_array) {
                    for e in edits.iter().take(8) {
                        if let Some(o) = obj_get(e, "old_string").and_then(as_str) {
                            olds.push_str(o);
                            olds.push('\n');
                        }
                        if let Some(n) = obj_get(e, "new_string").and_then(as_str) {
                            news.push_str(n);
                            news.push('\n');
                        }
                    }
                }
                info.old_text = Some(truncate(&olds, MAX_DIFF_CHARS));
                info.new_text = Some(truncate(&news, MAX_DIFF_CHARS));
            }
        }
        "Grep" => {
            let pattern = get("pattern").unwrap_or("");
            let path = get("path").unwrap_or("");
            info.target = if path.is_empty() {
                pattern.to_owned()
            } else {
                format!("{pattern} · {path}")
            };
        }
        "Glob" => info.target = get("pattern").unwrap_or("").to_owned(),
        "LS" => info.target = get("path").unwrap_or("").to_owned(),
        "Bash" => {
            info.target = first_line(get("command").unwrap_or("")).to_owned();
            info.description = get("description").map(|d| truncate(d, 160));
        }
        "Task" | "Agent" => {
            info.target = get("subagent_type").unwrap_or("").to_owned();
            info.description = get("description")
                .or_else(|| get("prompt").map(first_line))
                .map(|d| truncate(d, 200));
        }
        "TodoWrite" => {
            if let Some(todos) = input.and_then(|i| obj_get(i, "todos")).and_then(as_array) {
                for t in todos.iter().take(40) {
                    let content = obj_get(t, "content").and_then(as_str).unwrap_or("");
                    let status = obj_get(t, "status").and_then(as_str).unwrap_or("pending");
                    if !content.is_empty() {
                        info.todos.push((truncate(content, 160), status.to_owned()));
                    }
                }
            }
        }
        "WebFetch" => info.target = url_host(get("url").unwrap_or("")),
        "WebSearch" => info.target = get("query").unwrap_or("").to_owned(),
        _ => {}
    }
    info.target = truncate(&info.target, 200);
    info
}

fn is_system_noise(text: &str) -> bool {
    let t = text.trim_start();
    t.starts_with("<system-reminder>")
        || t.starts_with("<local-command")
        || t.starts_with("<command-message>")
        || t.starts_with("Caveat: The messages below were generated")
        || t.starts_with("[Request interrupted")
        || t.starts_with("<ide_")
        || t.starts_with("<task-notification>")
        || t.starts_with("<bash-stdout>")
        || t.starts_with("<bash-stderr>")
        || t.starts_with("<artifact-content-authored-by-others")
        || t.starts_with("<user-prompt-submit-hook>")
        || t.starts_with("This session is being continued from a previous conversation")
}

/// `<bash-input>ls</bash-input>` (a `!` command typed in Claude) -> `! ls`.
fn bash_input_text(text: &str) -> Option<String> {
    let t = text.trim();
    let inner = t.strip_prefix("<bash-input>")?.strip_suffix("</bash-input>")?;
    Some(format!("! {}", inner.trim()))
}

/// Pasted blocks arrive as `<pasted_content id="..">text</pasted_content>`: keep only the text.
fn strip_paste_wrappers(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find("<pasted_content") {
        let Some(gt) = rest[open..].find('>') else { break };
        out.push_str(&rest[..open]);
        let body_start = open + gt + 1;
        match rest[body_start..].find("</pasted_content>") {
            Some(end) => {
                out.push_str(rest[body_start..body_start + end].trim_matches('\n'));
                rest = &rest[body_start + end + "</pasted_content>".len()..];
            }
            None => {
                out.push_str(&rest[body_start..]);
                rest = "";
            }
        }
    }
    out.push_str(rest);
    out
}

/// `<command-name>/usage</command-name> ... <command-args>x</command-args>` -> `/usage x`.
fn slash_command_text(text: &str) -> Option<String> {
    let inner = |tag: &str| -> Option<String> {
        let open = format!("<{tag}>");
        let close = format!("</{tag}>");
        let start = text.find(&open)? + open.len();
        let end = text[start..].find(&close)? + start;
        Some(text[start..end].trim().to_owned())
    };
    let name = inner("command-name")?;
    let args = inner("command-args").unwrap_or_default();
    Some(if args.is_empty() {
        name
    } else {
        format!("{name} {args}")
    })
}

fn result_text(content: Option<&JsonValue>) -> String {
    match content {
        Some(JsonValue::String(s)) => s.clone(),
        Some(JsonValue::Array(blocks)) => {
            let mut out = String::new();
            for b in blocks {
                if let Some(t) = obj_get(b, "text").and_then(as_str) {
                    out.push_str(t);
                    out.push('\n');
                }
                if out.len() > 8_000 {
                    break;
                }
            }
            out
        }
        _ => String::new(),
    }
}

/// Parse one transcript JSONL line into zero or more items (without sequence numbers).
pub fn parse_claude_line(line: &str) -> Vec<ItemKind> {
    let mut out = Vec::new();
    let Ok(v) = parse(line) else {
        return out;
    };
    if obj_get(&v, "isSidechain").and_then(as_bool) == Some(true) {
        return out;
    }
    if obj_get(&v, "isMeta").and_then(as_bool) == Some(true) {
        return out;
    }
    // The summary Claude writes after a compaction is context for the model, not a message.
    if obj_get(&v, "isCompactSummary").and_then(as_bool) == Some(true) {
        return out;
    }
    let ty = obj_get(&v, "type").and_then(as_str).unwrap_or("");
    let Some(message) = obj_get(&v, "message") else {
        return out;
    };
    let content = obj_get(message, "content");
    match ty {
        "user" => match content {
            Some(JsonValue::String(text)) => push_user_text(&mut out, text),
            Some(JsonValue::Array(blocks)) => {
                for b in blocks {
                    match obj_get(b, "type").and_then(as_str) {
                        Some("text") => {
                            if let Some(t) = obj_get(b, "text").and_then(as_str) {
                                push_user_text(&mut out, t);
                            }
                        }
                        Some("image") => out.push(ItemKind::User("[görüntü]".into())),
                        Some("tool_result") => {
                            let id = obj_get(b, "tool_use_id")
                                .and_then(as_str)
                                .unwrap_or("")
                                .to_owned();
                            let is_error =
                                obj_get(b, "is_error").and_then(as_bool).unwrap_or(false);
                            let text = result_text(obj_get(b, "content"));
                            let lines = text.lines().count();
                            out.push(ItemKind::ToolResult {
                                tool_use_id: id,
                                is_error,
                                preview: truncate(text.trim(), MAX_PREVIEW_CHARS),
                                lines,
                            });
                        }
                        _ => {}
                    }
                }
            }
            _ => {}
        },
        "assistant" => {
            if let Some(blocks) = content.and_then(as_array) {
                let mut thinking_pushed = false;
                for b in blocks {
                    match obj_get(b, "type").and_then(as_str) {
                        Some("text") => {
                            if let Some(t) = obj_get(b, "text").and_then(as_str)
                                && !t.trim().is_empty()
                            {
                                out.push(ItemKind::Assistant(truncate(t, MAX_TEXT_CHARS)));
                            }
                        }
                        Some("thinking") | Some("redacted_thinking") => {
                            if !thinking_pushed {
                                let text = obj_get(b, "thinking").and_then(as_str).unwrap_or("");
                                out.push(ItemKind::Thinking(truncate(text.trim(), MAX_THINKING_CHARS)));
                                thinking_pushed = true;
                            }
                        }
                        Some("tool_use") => {
                            let name = obj_get(b, "name").and_then(as_str).unwrap_or("").to_owned();
                            let id = obj_get(b, "id").and_then(as_str).unwrap_or("").to_owned();
                            let info = tool_info(&name, obj_get(b, "input"));
                            out.push(ItemKind::ToolUse {
                                tool_use_id: id,
                                name,
                                info,
                            });
                        }
                        _ => {}
                    }
                }
            }
            let tokens = obj_get(message, "usage")
                .and_then(|u| obj_get(u, "output_tokens"))
                .and_then(|n| match n {
                    JsonValue::Number(x) if *x >= 0.0 => Some(*x as u64),
                    _ => None,
                })
                .unwrap_or(0);
            if tokens > 0 {
                let id = obj_get(message, "id").and_then(as_str).unwrap_or("").to_owned();
                out.push(ItemKind::Usage {
                    message_id: id,
                    output_tokens: tokens,
                });
            }
        }
        _ => {}
    }
    out
}

fn push_user_text(out: &mut Vec<ItemKind>, text: &str) {
    if let Some(cmd) = slash_command_text(text) {
        out.push(ItemKind::User(truncate(&cmd, MAX_TEXT_CHARS)));
        return;
    }
    if let Some(cmd) = bash_input_text(text) {
        out.push(ItemKind::User(truncate(&cmd, MAX_TEXT_CHARS)));
        return;
    }
    if text.trim().is_empty() || is_system_noise(text) {
        return;
    }
    let cleaned = strip_paste_wrappers(text);
    out.push(ItemKind::User(truncate(cleaned.trim(), MAX_TEXT_CHARS)));
}

/// Incremental reader over one transcript file.
pub struct TranscriptTail {
    path: PathBuf,
    offset: u64,
    started: bool,
    partial: Vec<u8>,
    items: VecDeque<Item>,
    next_seq: u64,
    last_len: u64,
    /// Item limit and file look-back; both grow when the user asks for older history.
    max_items: usize,
    lookback: u64,
    /// File offset the first read started at (`0` = the whole file is covered).
    head_offset: u64,
    /// Older items were dropped because the item limit was reached.
    evicted: bool,
}

impl std::fmt::Debug for TranscriptTail {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        // No path (it contains the session id) and no content.
        f.debug_struct("TranscriptTail")
            .field("items", &self.items.len())
            .field("offset", &self.offset)
            .finish()
    }
}

impl TranscriptTail {
    pub fn open(path: PathBuf) -> Self {
        Self {
            path,
            offset: 0,
            started: false,
            partial: Vec::new(),
            items: VecDeque::new(),
            next_seq: 1,
            last_len: 0,
            max_items: MAX_ITEMS,
            lookback: INITIAL_TAIL_BYTES,
            head_offset: 0,
            evicted: false,
        }
    }

    /// Older history exists (before the loaded part of the file, or dropped by the item limit)
    /// and the caps have not been reached yet.
    pub fn can_extend_history(&self) -> bool {
        let more = self.head_offset > 0 || self.evicted;
        more && (self.max_items < MAX_ITEMS_EXTENDED || self.lookback < MAX_TAIL_BYTES_EXTENDED)
    }

    /// Load roughly twice as much history. Reads synchronously up to the end of the file so the
    /// items are complete when it returns. Returns `false` when there is nothing more to load.
    pub fn extend_history(&mut self) -> bool {
        if !self.can_extend_history() {
            return false;
        }
        self.max_items = (self.max_items * 2).min(MAX_ITEMS_EXTENDED);
        self.lookback = (self.lookback * 2).min(MAX_TAIL_BYTES_EXTENDED);
        self.offset = 0;
        self.started = false;
        self.partial.clear();
        self.items.clear();
        self.next_seq = 1;
        self.last_len = 0;
        self.evicted = false;
        // One refresh reads at most MAX_CHUNK_BYTES; keep going until the end of the file.
        for _ in 0..=(MAX_TAIL_BYTES_EXTENDED / MAX_CHUNK_BYTES + 1) {
            self.refresh();
            if self.last_len != 0 || self.offset == 0 {
                break;
            }
        }
        true
    }

    pub fn items(&self) -> &VecDeque<Item> {
        &self.items
    }

    pub fn path_matches(&self, other: &Path) -> bool {
        self.path == other
    }

    /// Read newly appended bytes. Returns `true` when the item list changed.
    pub fn refresh(&mut self) -> bool {
        let Ok(meta) = std::fs::metadata(&self.path) else {
            return false;
        };
        let len = meta.len();
        if self.started && len == self.last_len {
            return false;
        }
        if self.started && len < self.offset {
            // File was truncated/replaced: start over.
            self.offset = 0;
            self.started = false;
            self.partial.clear();
            self.items.clear();
        }
        let Ok(mut file) = File::open(&self.path) else {
            return false;
        };
        let mut skip_first_partial_line = false;
        if !self.started {
            self.started = true;
            self.offset = len.saturating_sub(self.lookback);
            self.head_offset = self.offset;
            skip_first_partial_line = self.offset > 0;
        }
        let to_read = (len - self.offset).min(MAX_CHUNK_BYTES);
        if file.seek(SeekFrom::Start(self.offset)).is_err() {
            return false;
        }
        let mut buf = Vec::with_capacity(to_read as usize);
        if file.take(to_read).read_to_end(&mut buf).is_err() {
            return false;
        }
        self.offset += buf.len() as u64;
        self.last_len = if self.offset >= len { len } else { 0 };
        let mut changed = false;
        let mut data = std::mem::take(&mut self.partial);
        data.extend_from_slice(&buf);
        let mut start = 0usize;
        if skip_first_partial_line {
            match data.iter().position(|&b| b == b'\n') {
                Some(nl) => start = nl + 1,
                None => {
                    // Whole chunk is inside one huge line: drop it.
                    return false;
                }
            }
        }
        while let Some(rel) = data[start..].iter().position(|&b| b == b'\n') {
            let end = start + rel;
            let line = &data[start..end];
            start = end + 1;
            if line.is_empty() || line.len() > MAX_LINE_BYTES {
                continue;
            }
            let Ok(text) = std::str::from_utf8(line) else {
                continue;
            };
            for kind in parse_claude_line(text) {
                // Every content block of one message repeats its usage: keep a single item.
                if let ItemKind::Usage {
                    message_id,
                    output_tokens,
                } = &kind
                    && let Some(existing) = self.items.iter_mut().rev().take(8).find_map(|i| match &mut i.kind {
                        ItemKind::Usage {
                            message_id: id,
                            output_tokens: t,
                        } if id == message_id => Some(t),
                        _ => None,
                    })
                {
                    *existing = (*existing).max(*output_tokens);
                    changed = true;
                    continue;
                }
                self.items.push_back(Item {
                    seq: self.next_seq,
                    kind,
                });
                self.next_seq += 1;
                changed = true;
                while self.items.len() > self.max_items {
                    self.items.pop_front();
                    self.evicted = true;
                }
            }
        }
        // Keep the unfinished trailing line for the next refresh (bounded).
        let rest = &data[start..];
        if rest.len() <= MAX_LINE_BYTES {
            self.partial = rest.to_vec();
        } else {
            self.partial.clear();
        }
        changed
    }
}

/// A sub-agent Claude started (the `Agent` / `Task` tool) that has not reported back yet.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PendingAgent {
    /// Model the sub-agent was asked to use (`opus`, `sonnet`, ...), when Claude named one.
    pub model: Option<String>,
    /// Short task description.
    pub description: String,
}

/// Sub-agents that are still running, judged from the last `tail_bytes` of a transcript: an
/// `Agent`/`Task` call without a result, or one that was launched in the background and has not
/// sent its `<task-notification>` completion message yet. Only the call's model and description are
/// kept.
pub fn pending_subagents(path: &Path, tail_bytes: u64) -> Vec<PendingAgent> {
    let Ok(mut file) = File::open(path) else {
        return Vec::new();
    };
    let Ok(len) = file.metadata().map(|m| m.len()) else {
        return Vec::new();
    };
    let start = len.saturating_sub(tail_bytes);
    if file.seek(SeekFrom::Start(start)).is_err() {
        return Vec::new();
    }
    let mut buf = Vec::with_capacity((len - start) as usize);
    if file.take(tail_bytes).read_to_end(&mut buf).is_err() {
        return Vec::new();
    }
    let text = String::from_utf8_lossy(&buf);
    let mut lines = text.lines();
    if start > 0 {
        lines.next(); // starts mid-line
    }
    // tool_use id -> agent, in launch order; background agents are re-keyed by their agent id.
    let mut pending: Vec<(String, PendingAgent)> = Vec::new();
    for line in lines {
        if line.len() > MAX_LINE_BYTES || !(line.contains("\"tool_use") || line.contains("task-notification")) {
            continue;
        }
        let Ok(v) = parse(line) else { continue };
        if obj_get(&v, "isSidechain").and_then(as_bool) == Some(true) {
            continue;
        }
        let Some(content) = obj_get(&v, "message").and_then(|m| obj_get(m, "content")) else {
            continue;
        };
        match obj_get(&v, "type").and_then(as_str) {
            Some("assistant") => {
                for b in as_array(content).unwrap_or(&[]) {
                    if obj_get(b, "type").and_then(as_str) != Some("tool_use") {
                        continue;
                    }
                    if !matches!(obj_get(b, "name").and_then(as_str), Some("Agent" | "Task")) {
                        continue;
                    }
                    let id = obj_get(b, "id").and_then(as_str).unwrap_or("").to_owned();
                    let input = obj_get(b, "input");
                    let get = |k: &str| input.and_then(|i| obj_get(i, k)).and_then(as_str);
                    let description = get("description")
                        .or_else(|| get("prompt").map(first_line))
                        .or_else(|| get("subagent_type"))
                        .unwrap_or("")
                        .to_owned();
                    pending.push((
                        id,
                        PendingAgent {
                            model: get("model").map(str::to_owned).filter(|m| !m.is_empty()),
                            description: truncate(&description, 80),
                        },
                    ));
                }
            }
            Some("user") => {
                for b in as_array(content).unwrap_or(&[]) {
                    match obj_get(b, "type").and_then(as_str) {
                        Some("tool_result") => {
                            let id = obj_get(b, "tool_use_id").and_then(as_str).unwrap_or("");
                            let body = result_text(obj_get(b, "content"));
                            if let Some(agent_id) = body
                                .contains("Async agent launched")
                                .then(|| body.split("agentId:").nth(1))
                                .flatten()
                                .and_then(|r| r.split_whitespace().next())
                            {
                                // Still running: wait for its completion message instead.
                                if let Some(entry) = pending.iter_mut().find(|(k, _)| k == id) {
                                    entry.0 = format!("agent:{agent_id}");
                                }
                            } else {
                                pending.retain(|(k, _)| k != id);
                            }
                        }
                        Some("text") => {
                            let t = obj_get(b, "text").and_then(as_str).unwrap_or("");
                            drop_notified(&mut pending, t);
                        }
                        _ => {}
                    }
                }
                if let JsonValue::String(t) = content {
                    drop_notified(&mut pending, t);
                }
            }
            _ => {}
        }
    }
    pending.into_iter().map(|(_, a)| a).collect()
}

/// A `<task-notification>` names the finished background task: `<task-id>...</task-id>`.
fn drop_notified(pending: &mut Vec<(String, PendingAgent)>, text: &str) {
    if !text.contains("<task-notification>") {
        return;
    }
    if let Some(id) = text
        .split("<task-id>")
        .nth(1)
        .and_then(|r| r.split("</task-id>").next())
    {
        let key = format!("agent:{}", id.trim());
        pending.retain(|(k, _)| *k != key);
    }
}

/// Bytes read from the end of a transcript when looking for the session title.
const TITLE_TAIL_BYTES: u64 = 256 * 1024;
const MAX_TITLE_CHARS: usize = 60;

/// Latest Claude-generated session title (`{"type":"ai-title","aiTitle":"..."}`), read from the
/// tail of the transcript. Only that single field is parsed; nothing else is kept.
pub fn read_ai_title(path: &Path) -> Option<String> {
    let mut file = File::open(path).ok()?;
    let len = file.metadata().ok()?.len();
    let start = len.saturating_sub(TITLE_TAIL_BYTES);
    file.seek(SeekFrom::Start(start)).ok()?;
    let mut buf = Vec::with_capacity((len - start) as usize);
    file.take(TITLE_TAIL_BYTES).read_to_end(&mut buf).ok()?;
    let text = String::from_utf8_lossy(&buf);
    for line in text.lines().rev() {
        if !line.contains("\"ai-title\"") || line.len() > MAX_LINE_BYTES {
            continue;
        }
        let Ok(JsonValue::Object(fields)) = parse(line) else {
            continue;
        };
        let is_title = fields
            .iter()
            .any(|(k, v)| k == "type" && matches!(v, JsonValue::String(t) if t == "ai-title"));
        if !is_title {
            continue;
        }
        if let Some((_, JsonValue::String(title))) = fields.iter().find(|(k, _)| k == "aiTitle") {
            return sanitize_title(title);
        }
    }
    None
}

fn sanitize_title(raw: &str) -> Option<String> {
    let cleaned: String = raw
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    let trimmed = cleaned.split_whitespace().collect::<Vec<_>>().join(" ");
    if trimmed.is_empty() {
        return None;
    }
    let mut out: String = trimmed.chars().take(MAX_TITLE_CHARS).collect();
    if trimmed.chars().count() > MAX_TITLE_CHARS {
        out.push('…');
    }
    Some(out)
}

#[cfg(test)]
mod tests {
    use super::*;

    const USER_LINE: &str = r#"{"type":"user","isSidechain":false,"message":{"role":"user","content":"fix the cache bug"}}"#;
    const ASSISTANT_LINE: &str = r#"{"type":"assistant","message":{"role":"assistant","content":[{"type":"thinking","thinking":"CANARY_THINKING"},{"type":"text","text":"Reading the file first."},{"type":"tool_use","id":"toolu_1","name":"Read","input":{"file_path":"src/cache.rs"}},{"type":"tool_use","id":"toolu_2","name":"Edit","input":{"file_path":"src/cache.rs","old_string":"a\nb","new_string":"a\nc\nd"}}]}}"#;
    const RESULT_LINE: &str = r#"{"type":"user","message":{"role":"user","content":[{"type":"tool_result","tool_use_id":"toolu_1","content":"line1\nline2\nline3"}]}}"#;

    #[test]
    fn parses_user_assistant_tool_events() {
        let u = parse_claude_line(USER_LINE);
        assert_eq!(u, vec![ItemKind::User("fix the cache bug".into())]);
        let a = parse_claude_line(ASSISTANT_LINE);
        assert_eq!(a.len(), 4);
        assert_eq!(a[0], ItemKind::Thinking("CANARY_THINKING".into()));
        assert_eq!(a[1], ItemKind::Assistant("Reading the file first.".into()));
        match &a[2] {
            ItemKind::ToolUse { name, info, .. } => {
                assert_eq!(name, "Read");
                assert_eq!(info.target, "src/cache.rs");
            }
            other => panic!("unexpected {other:?}"),
        }
        match &a[3] {
            ItemKind::ToolUse { info, .. } => {
                assert_eq!(info.old_text.as_deref(), Some("a\nb"));
                assert_eq!(info.new_text.as_deref(), Some("a\nc\nd"));
            }
            other => panic!("unexpected {other:?}"),
        }
        let r = parse_claude_line(RESULT_LINE);
        assert!(matches!(&r[0], ItemKind::ToolResult { lines: 3, is_error: false, .. }));
    }

    #[test]
    fn thinking_text_is_kept_in_memory_bounded_and_redacted_is_empty() {
        let a = parse_claude_line(ASSISTANT_LINE);
        assert!(matches!(&a[0], ItemKind::Thinking(t) if t == "CANARY_THINKING"));
        let long = format!(
            r#"{{"type":"assistant","message":{{"content":[{{"type":"thinking","thinking":"{}"}}]}}}}"#,
            "x".repeat(MAX_THINKING_CHARS + 500)
        );
        match &parse_claude_line(&long)[0] {
            ItemKind::Thinking(t) => assert_eq!(t.chars().count(), MAX_THINKING_CHARS + 1),
            other => panic!("unexpected {other:?}"),
        }
        let redacted = r#"{"type":"assistant","message":{"content":[{"type":"redacted_thinking","data":"abc"}]}}"#;
        assert_eq!(parse_claude_line(redacted), vec![ItemKind::Thinking(String::new())]);
    }

    #[test]
    fn usage_is_reported_once_per_message_and_todos_are_parsed() {
        let one = r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"text","text":"a"}],"usage":{"input_tokens":5,"output_tokens":120}}}"#;
        let two = r#"{"type":"assistant","message":{"id":"msg_1","content":[{"type":"tool_use","id":"t","name":"TodoWrite","input":{"todos":[{"content":"Fix it","status":"in_progress","activeForm":"Fixing"},{"content":"Test","status":"pending"}]}}],"usage":{"output_tokens":300}}}"#;
        let dir = temp_dir("usage");
        let path = dir.join("t.jsonl");
        std::fs::write(&path, format!("{one}\n{two}\n")).unwrap();
        let mut tail = TranscriptTail::open(path);
        assert!(tail.refresh());
        let usage: Vec<_> = tail
            .items()
            .iter()
            .filter_map(|i| match &i.kind {
                ItemKind::Usage { output_tokens, .. } => Some(*output_tokens),
                _ => None,
            })
            .collect();
        assert_eq!(usage, vec![300], "merged to the largest reading");
        let todo = tail
            .items()
            .iter()
            .find_map(|i| match &i.kind {
                ItemKind::ToolUse { info, .. } if !info.todos.is_empty() => Some(info.todos.clone()),
                _ => None,
            })
            .expect("todo list");
        assert_eq!(todo[0], ("Fix it".to_owned(), "in_progress".to_owned()));
        assert_eq!(todo.len(), 2);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn skips_sidechain_meta_noise_and_bad_lines() {
        assert!(parse_claude_line(r#"{"type":"user","isSidechain":true,"message":{"content":"x"}}"#).is_empty());
        assert!(parse_claude_line(r#"{"type":"user","isMeta":true,"message":{"content":"x"}}"#).is_empty());
        assert!(
            parse_claude_line(r#"{"type":"user","message":{"content":"<system-reminder>hi</system-reminder>"}}"#)
                .is_empty()
        );
        assert!(parse_claude_line("not json").is_empty());
        assert!(parse_claude_line(r#"{"type":"summary","summary":"x"}"#).is_empty());
    }

    #[test]
    fn machine_messages_never_become_user_bubbles() {
        let user = |c: &str| format!(r#"{{"type":"user","message":{{"content":{c}}}}}"#);
        for noisy in [
            r#""<task-notification>\n<task-id>a1</task-id>\n</task-notification>""#,
            r#""<bash-stdout>out</bash-stdout><bash-stderr></bash-stderr>""#,
            r#""This session is being continued from a previous conversation that ran out of context.""#,
            r#""<artifact-content-authored-by-others/>\nsummary""#,
        ] {
            assert!(parse_claude_line(&user(noisy)).is_empty(), "{noisy}");
        }
        let compact = r#"{"type":"user","isCompactSummary":true,"message":{"content":"Summary of the work"}}"#;
        assert!(parse_claude_line(compact).is_empty());
        assert_eq!(
            parse_claude_line(&user(r#""<bash-input> cd src </bash-input>""#)),
            vec![ItemKind::User("! cd src".into())]
        );
        assert_eq!(
            parse_claude_line(&user(r#""look: <pasted_content id=\"x\">\nline one\n</pasted_content> ok""#)),
            vec![ItemKind::User("look: line one ok".into())]
        );
    }

    #[test]
    fn running_subagents_are_found_until_they_report_back() {
        let dir = std::env::temp_dir().join(format!("miny-sub-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("t.jsonl");
        let call = |id: &str, model: &str, desc: &str| {
            format!(r#"{{"type":"assistant","message":{{"content":[{{"type":"tool_use","id":"{id}","name":"Agent","input":{{"description":"{desc}","model":"{model}","prompt":"p"}}}}]}}}}"#)
        };
        let result = |id: &str, text: &str| {
            format!(r#"{{"type":"user","message":{{"content":[{{"type":"tool_result","tool_use_id":"{id}","content":"{text}"}}]}}}}"#)
        };
        let notify = r#"{"type":"user","message":{"content":"<task-notification>\n<task-id>abc123</task-id>\n<status>completed</status>\n</task-notification>"}}"#;
        let lines = [
            call("t1", "opus", "Review client fixes"),
            result("t1", "done"),
            call("t2", "opus", "Second review"),
            call("t3", "sonnet", "Background scan"),
            result("t3", "Async agent launched successfully.\\nagentId: abc123 (internal)"),
        ];
        std::fs::write(&path, lines.join("\n") + "\n").unwrap();
        let found = pending_subagents(&path, 1 << 20);
        assert_eq!(found.len(), 2, "{found:?}");
        assert_eq!(found[0].model.as_deref(), Some("opus"));
        assert_eq!(found[0].description, "Second review");
        assert_eq!(found[1].description, "Background scan");
        std::fs::write(&path, lines.join("\n") + "\n" + notify + "\n" + &result("t2", "ok") + "\n").unwrap();
        assert!(pending_subagents(&path, 1 << 20).is_empty());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn slash_commands_become_plain_text() {
        let line = r#"{"type":"user","message":{"content":"<command-name>/usage</command-name><command-args>x</command-args>"}}"#;
        assert_eq!(parse_claude_line(line), vec![ItemKind::User("/usage x".into())]);
    }

    #[test]
    fn web_fetch_keeps_only_the_host() {
        let line = r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t","name":"WebFetch","input":{"url":"https://example.com/a?token=SECRET123"}}]}}"#;
        let items = parse_claude_line(line);
        let dump = format!("{items:?}");
        assert!(dump.contains("example.com"));
        assert!(!dump.contains("SECRET123"));
    }

    #[test]
    fn project_dir_encoding_matches_claude_layout() {
        assert_eq!(
            encode_project_dir(r"C:\Users\dev\OneDrive\projeler"),
            "C--Users-dev-OneDrive-projeler"
        );
    }

    #[test]
    fn session_ref_debug_does_not_leak_identifier() {
        let r = ClaudeSessionRef::new("abc-123-secret", Some("C:\\x".into()));
        assert!(!format!("{r:?}").contains("secret"));
    }

    fn temp_dir(name: &str) -> PathBuf {
        let d = std::env::temp_dir().join(format!("ade-transcript-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        std::fs::create_dir_all(&d).unwrap();
        d
    }

    #[test]
    fn resolves_session_by_pid_and_finds_transcript() {
        let home = temp_dir("resolve");
        std::fs::create_dir_all(home.join("sessions")).unwrap();
        std::fs::write(
            home.join("sessions").join("4242.json"),
            r#"{"pid":4242,"sessionId":"sess-1","cwd":"C:\\proj\\demo","name":"CANARY_NAME","status":"idle"}"#,
        )
        .unwrap();
        let sref = find_claude_session(&home, &[1, 4242]).expect("session");
        let proj = home.join("projects").join(encode_project_dir("C:\\proj\\demo"));
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join("sess-1.jsonl"), format!("{USER_LINE}\n")).unwrap();
        let path = find_claude_transcript(&home, &sref).expect("transcript");
        let mut tail = TranscriptTail::open(path);
        assert!(tail.refresh());
        assert_eq!(tail.items().len(), 1);
        assert!(find_claude_session(&home, &[7]).is_none());
        // Unsafe ids are refused (no path traversal through the session id).
        std::fs::write(
            home.join("sessions").join("9.json"),
            r#"{"sessionId":"..\\..\\evil","cwd":"x"}"#,
        )
        .unwrap();
        assert!(find_claude_session(&home, &[9]).is_none());
        let _ = std::fs::remove_dir_all(&home);
    }

    #[test]
    fn incremental_refresh_handles_partial_lines_and_ring_buffer() {
        let dir = temp_dir("tail");
        let path = dir.join("t.jsonl");
        std::fs::write(&path, format!("{USER_LINE}\n{}", &ASSISTANT_LINE[..40])).unwrap();
        let mut tail = TranscriptTail::open(path.clone());
        assert!(tail.refresh());
        assert_eq!(tail.items().len(), 1, "partial trailing line must wait");
        assert!(!tail.refresh(), "unchanged file -> no work");
        let mut f = std::fs::OpenOptions::new().append(true).open(&path).unwrap();
        use std::io::Write;
        writeln!(f, "{}", &ASSISTANT_LINE[40..]).unwrap();
        assert!(tail.refresh());
        assert_eq!(tail.items().len(), 5);
        // Ring buffer bound.
        let mut big = String::new();
        for _ in 0..(MAX_ITEMS + 50) {
            big.push_str(USER_LINE);
            big.push('\n');
        }
        write!(f, "{big}").unwrap();
        assert!(tail.refresh());
        assert_eq!(tail.items().len(), MAX_ITEMS);
        let seqs: Vec<u64> = tail.items().iter().map(|i| i.seq).collect();
        assert!(seqs.windows(2).all(|w| w[1] == w[0] + 1), "sequence stays monotonic");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn huge_line_is_skipped_without_blocking() {
        let dir = temp_dir("huge");
        let path = dir.join("t.jsonl");
        let huge = "x".repeat(MAX_LINE_BYTES + 10);
        std::fs::write(&path, format!("{huge}\n{USER_LINE}\n")).unwrap();
        let mut tail = TranscriptTail::open(path);
        assert!(tail.refresh());
        assert_eq!(tail.items().len(), 1);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn reads_the_latest_ai_title_from_the_tail_only() {
        let dir = temp_dir("title");
        let path = dir.join("t.jsonl");
        let body = format!(
            "{{\"type\":\"ai-title\",\"aiTitle\":\"Eski ad\"}}\n{USER_LINE}\n{{\"type\":\"ai-title\",\"aiTitle\":\"Windows  performans\\taraci\"}}\n{USER_LINE}\n"
        );
        std::fs::write(&path, body).unwrap();
        assert_eq!(read_ai_title(&path).as_deref(), Some("Windows performans araci"));
        std::fs::write(&path, format!("{USER_LINE}\n")).unwrap();
        assert_eq!(read_ai_title(&path), None);
        std::fs::write(&path, "{\"type\":\"ai-title\",\"aiTitle\":\"   \"}\n").unwrap();
        assert_eq!(read_ai_title(&path), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn older_history_loads_in_steps_up_to_a_cap() {
        let dir = temp_dir("extend");
        let path = dir.join("s.jsonl");
        let mut text = String::new();
        let total = MAX_ITEMS * 5;
        for i in 0..total {
            text.push_str(&format!(
                r#"{{"type":"user","message":{{"role":"user","content":"mesaj {i}"}}}}"#
            ));
            text.push('\n');
        }
        std::fs::write(&path, text).unwrap();
        let mut tail = TranscriptTail::open(path);
        assert!(tail.refresh());
        assert_eq!(tail.items().len(), MAX_ITEMS);
        assert!(tail.can_extend_history());

        assert!(tail.extend_history());
        assert_eq!(tail.items().len(), MAX_ITEMS * 2, "one step doubles the history");
        assert!(tail.extend_history());
        assert_eq!(tail.items().len(), MAX_ITEMS * 4);
        let last = match &tail.items().back().unwrap().kind {
            ItemKind::User(t) => t.clone(),
            _ => panic!(),
        };
        assert_eq!(last, format!("mesaj {}", total - 1), "the newest message stays last");
        // The cap stops further growth even though the file has more.
        while tail.extend_history() {}
        assert_eq!(tail.items().len(), total.min(MAX_ITEMS_EXTENDED));
        assert!(!tail.extend_history() || tail.items().len() == total);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_compacted_conversation_is_followed_to_its_newest_link_but_plain_forks_and_resumes_are_not() {
        let dir = std::env::temp_dir().join(format!("miny-compact-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let project = dir.join("projects").join("proj");
        std::fs::create_dir_all(&project).unwrap();
        let write = |id: &str, sessions: &str| {
            let head = format!("{{\"type\":\"ai-title\",\"sessionId\":\"{id}\"}}\n{{\"type\":\"derived-from\",\"v\":1,\"sessionId\":\"{id}\",\"sessions\":[{sessions}]}}\n");
            std::fs::write(project.join(format!("{id}.jsonl")), head).unwrap();
        };
        write("aaaa", r#"{"type":"claude_code_session","id":"aaaa","via":"resume"}"#);
        // compacted and forked from aaaa (what happened to the game session)
        write("bbbb", r#"{"type":"claude_code_session","id":"aaaa","via":"compact"},{"type":"claude_code_session","id":"aaaa","via":"fork"}"#);
        write("cccc", r#"{"type":"claude_code_session","id":"bbbb","via":"compact"}"#);
        // a deliberate branch of aaaa and an unrelated resume must be left alone
        write("dddd", r#"{"type":"claude_code_session","id":"aaaa","via":"fork"}"#);
        write("eeee", r#"{"type":"claude_code_session","id":"aaaa","via":"resume"}"#);
        let session = ClaudeSessionRef::new("aaaa", None);
        assert_eq!(follow_compaction(&dir, &session).as_deref(), Some("cccc"));
        assert_eq!(follow_compaction(&dir, &ClaudeSessionRef::new("cccc", None)), None);
        assert_eq!(follow_compaction(&dir, &ClaudeSessionRef::new("dddd", None)), None);
        assert_eq!(follow_compaction(&dir, &ClaudeSessionRef::new("missing", None)), None);
        // aaaa was resumed and written again long after bbbb appeared: it is a live branch, so
        // it must not be replaced by the older fork.
        let later = std::time::SystemTime::now() + std::time::Duration::from_secs(3 * 3600);
        std::fs::File::options()
            .write(true)
            .open(project.join("aaaa.jsonl"))
            .unwrap()
            .set_modified(later)
            .unwrap();
        assert_eq!(follow_compaction(&dir, &session), None);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
