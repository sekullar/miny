//! What a paired phone sees of a session: the last messages as small JSON blocks.
//!
//! ```text
//! {"id":"s3","mode":"transcript","seq":120,"blocks":[{"k":"user","t":"..."},{"k":"assistant","t":"..."},
//!  {"k":"tool","n":"Read","t":"src/lib.rs"}],"approval":{"tool":"Bash","target":"cargo test"}|null}
//! ```
//!
//! Claude sessions use the transcript; other agents (and Claude before its transcript exists)
//! fall back to the visible terminal text as one `terminal` block. Everything is capped so a
//! snapshot stays small enough for the phone link.

use std::collections::{HashSet, VecDeque};

use ade_remote::json::Value;
use ade_transcript::{Item, ItemKind};

/// Longest text of a single block.
const MAX_BLOCK_CHARS: usize = 6_000;
/// Longest tool target shown.
const MAX_TARGET_CHARS: usize = 200;
/// Terminal lines kept in the fallback view.
const TERMINAL_LINES: usize = 60;

fn clip(text: &str, max_chars: usize) -> String {
    if text.chars().count() <= max_chars {
        return text.to_owned();
    }
    let mut out: String = text.chars().take(max_chars).collect();
    out.push('…');
    out
}

fn block(kind: &str, text: &str) -> Value {
    Value::object(vec![("k", Value::str(kind)), ("t", Value::str(clip(text, MAX_BLOCK_CHARS)))])
}

/// The tool call the session is waiting on: the newest tool call that has no result yet.
pub fn pending_tool(items: &VecDeque<Item>) -> Option<(String, String)> {
    let answered: HashSet<&str> = items
        .iter()
        .filter_map(|i| match &i.kind {
            ItemKind::ToolResult { tool_use_id, .. } => Some(tool_use_id.as_str()),
            _ => None,
        })
        .collect();
    items.iter().rev().find_map(|i| match &i.kind {
        ItemKind::ToolUse { tool_use_id, name, info } if !answered.contains(tool_use_id.as_str()) => {
            Some((name.clone(), clip(&info.target, MAX_TARGET_CHARS)))
        }
        _ => None,
    })
}

/// Newest-first selection of blocks that fit in `budget` bytes, returned oldest-first.
fn fit(blocks: Vec<Value>, budget: usize) -> Vec<Value> {
    let mut used = 0usize;
    let mut kept: Vec<Value> = Vec::new();
    for b in blocks.into_iter().rev() {
        let size = ade_remote::json::to_string(&b).len() + 1;
        if used + size > budget {
            break;
        }
        used += size;
        kept.push(b);
    }
    kept.reverse();
    kept
}

fn finish(id: &str, mode: &str, seq: u64, blocks: Vec<Value>, approval: Option<(String, String)>, budget: usize) -> Value {
    let approval = match approval {
        Some((tool, target)) => Value::object(vec![("tool", Value::str(tool)), ("target", Value::str(target))]),
        None => Value::Null,
    };
    Value::object(vec![
        ("id", Value::str(id)),
        ("mode", Value::str(mode)),
        ("seq", Value::uint(seq)),
        ("blocks", Value::Array(fit(blocks, budget))),
        ("approval", approval),
    ])
}

/// Live state for the phone: what the agent is doing right now (`working`, Claude's own spinner
/// text), the mascot `mood` (`working` / `waiting` / `idle`), the current todo list and whether
/// older history can still be loaded.
/// `"working":str|null, "mood":str, "todos":[{"t","s"}], "older":bool`
pub fn with_live(
    mut snapshot: Value,
    working: Option<String>,
    mood: &str,
    todos: &[(String, String)],
    older: bool,
) -> Value {
    if let Value::Object(entries) = &mut snapshot {
        entries.push(("working".to_owned(), working.map_or(Value::Null, |w| Value::str(clip(&w, 160)))));
        entries.push(("mood".to_owned(), Value::str(mood)));
        let todos = todos
            .iter()
            .take(20)
            .map(|(t, s)| Value::object(vec![("t", Value::str(clip(t, 160))), ("s", Value::str(s.clone()))]))
            .collect();
        entries.push(("todos".to_owned(), Value::Array(todos)));
        entries.push(("older".to_owned(), Value::Bool(older)));
    }
    snapshot
}

/// The newest todo list written by the agent (`TodoWrite`).
pub fn latest_todos(items: &VecDeque<Item>) -> Vec<(String, String)> {
    items
        .iter()
        .rev()
        .find_map(|i| match &i.kind {
            ItemKind::ToolUse { info, .. } if !info.todos.is_empty() => Some(info.todos.clone()),
            _ => None,
        })
        .unwrap_or_default()
}

/// Add the session's model/effort label (`Opus 4.6 · high`) to a snapshot.
pub fn with_model(mut snapshot: Value, label: Option<String>) -> Value {
    if let (Value::Object(entries), Some(label)) = (&mut snapshot, label) {
        entries.push(("model".to_owned(), Value::str(clip(&label, 60))));
    }
    snapshot
}

/// Add the numbered menu the session shows (an agent question, plan or permission prompt) as
/// `"prompt":{"header","question","options":[{"n","label","desc","other"}]}`. While a menu is up
/// it replaces the generic approval card (its digits are the only reliable way to answer).
pub fn with_prompt(mut snapshot: Value, prompt: Option<&crate::prompt_screen::ChoicePrompt>) -> Value {
    let Value::Object(entries) = &mut snapshot else {
        return snapshot;
    };
    let Some(p) = prompt else {
        entries.push(("prompt".to_owned(), Value::Null));
        return snapshot;
    };
    let options = p
        .options
        .iter()
        .map(|o| {
            Value::object(vec![
                ("n", Value::uint(u64::from(o.number))),
                ("label", Value::str(clip(&o.label, 200))),
                ("desc", Value::str(clip(&o.description, 300))),
                ("other", Value::Bool(o.other)),
            ])
        })
        .collect();
    let prompt = Value::object(vec![
        ("header", p.header.as_deref().map_or(Value::Null, |h| Value::str(clip(h, 80)))),
        ("question", Value::str(clip(&p.question, 600))),
        ("options", Value::Array(options)),
    ]);
    for (key, value) in entries.iter_mut() {
        if key == "approval" {
            *value = Value::Null;
        }
    }
    entries.push(("prompt".to_owned(), prompt));
    snapshot
}

/// Snapshot from a Claude transcript.
pub fn from_transcript(id: &str, items: &VecDeque<Item>, waiting: bool, budget: usize) -> Value {
    let mut blocks = Vec::new();
    let mut seq = 0;
    for item in items {
        seq = seq.max(item.seq);
        match &item.kind {
            ItemKind::User(text) if !text.trim().is_empty() => blocks.push(block("user", text)),
            ItemKind::Assistant(text) if !text.trim().is_empty() => blocks.push(block("assistant", text)),
            ItemKind::ToolUse { name, info, .. } => blocks.push(Value::object(vec![
                ("k", Value::str("tool")),
                ("n", Value::str(clip(name, 60))),
                ("t", Value::str(clip(&info.target, MAX_TARGET_CHARS))),
            ])),
            _ => {}
        }
    }
    let approval = if waiting { pending_tool(items) } else { None };
    finish(id, "transcript", seq, blocks, approval, budget)
}

/// Snapshot from the visible terminal text (Codex, agy, or Claude without a transcript yet).
pub fn from_terminal(id: &str, text: &str, waiting: bool, budget: usize) -> Value {
    let lines: Vec<&str> = text.lines().collect();
    let start = lines.len().saturating_sub(TERMINAL_LINES);
    let tail = lines[start..].join("\n");
    let tail = tail.trim_end();
    // A changing hash lets the phone skip redrawing an unchanged screen.
    let seq = tail.bytes().fold(5381u64, |h, b| h.wrapping_mul(33) ^ u64::from(b)) & ((1 << 52) - 1);
    let blocks = if tail.is_empty() { Vec::new() } else { vec![block("terminal", tail)] };
    let approval = waiting.then(|| (String::from("Onay"), String::new()));
    finish(id, "terminal", seq, blocks, approval, budget)
}

#[cfg(test)]
mod tests {
    use super::*;
    use ade_transcript::ToolInfo;

    fn item(seq: u64, kind: ItemKind) -> Item {
        Item { seq, kind }
    }

    fn tool(id: &str, name: &str, target: &str) -> ItemKind {
        ItemKind::ToolUse {
            tool_use_id: id.into(),
            name: name.into(),
            info: ToolInfo { target: target.into(), ..ToolInfo::default() },
        }
    }

    #[test]
    fn live_state_carries_the_spinner_mood_todos_and_older_flag() {
        let todos = vec![("Fix it".to_owned(), "in_progress".to_owned()), ("Test".to_owned(), "pending".to_owned())];
        let v = with_live(from_terminal("s1", "x", false, 10_000), Some("Bamboozling… · 3 sn".into()), "working", &todos, true);
        assert_eq!(v.get("working").and_then(Value::as_str), Some("Bamboozling… · 3 sn"));
        assert_eq!(v.get("mood").and_then(Value::as_str), Some("working"));
        assert_eq!(v.get("older").and_then(Value::as_bool), Some(true));
        let Some(Value::Array(t)) = v.get("todos") else { panic!() };
        assert_eq!(t.len(), 2);
        assert_eq!(t[0].get("s").and_then(Value::as_str), Some("in_progress"));
        let idle = with_live(from_terminal("s1", "x", false, 10_000), None, "idle", &[], false);
        assert_eq!(idle.get("working"), Some(&Value::Null));
    }

    #[test]
    fn a_menu_becomes_a_prompt_and_replaces_the_approval_card() {
        let screen = "Ask · Renk\n  Hangi renk?\n  ❯ 1. Red\n       Kırmızı\n    2. Blue\n    3. Type something else\n  ↑/↓ to navigate · enter to select · esc to cancel";
        let prompt = crate::prompt_screen::parse_choice_prompt(screen).unwrap();
        let base = from_terminal("s1", screen, true, 10_000);
        assert!(base.get("approval").is_some_and(|a| *a != Value::Null));
        let v = with_prompt(base, Some(&prompt));
        assert_eq!(v.get("approval"), Some(&Value::Null));
        let p = v.get("prompt").unwrap();
        assert_eq!(p.get("question").and_then(Value::as_str), Some("Hangi renk?"));
        let Some(Value::Array(options)) = p.get("options") else { panic!() };
        assert_eq!(options.len(), 3);
        assert_eq!(options[2].get("other").and_then(Value::as_bool), Some(true));
        assert_eq!(options[0].get("n").and_then(Value::as_u64), Some(1));
        let none = with_prompt(from_terminal("s1", "x", false, 10_000), None);
        assert_eq!(none.get("prompt"), Some(&Value::Null));
    }

    #[test]
    fn transcript_becomes_small_blocks_and_finds_the_pending_tool() {
        let mut items = VecDeque::new();
        items.push_back(item(1, ItemKind::User("merhaba".into())));
        items.push_back(item(2, ItemKind::Thinking("gizli düşünce".into())));
        items.push_back(item(3, ItemKind::Assistant("selam".into())));
        items.push_back(item(4, tool("a", "Read", "src/lib.rs")));
        items.push_back(item(5, ItemKind::ToolResult { tool_use_id: "a".into(), is_error: false, preview: "x".into(), lines: 1 }));
        items.push_back(item(6, tool("b", "Bash", "cargo test")));
        let v = from_transcript("s1", &items, true, 100_000);
        let text = ade_remote::json::to_string(&v);
        assert!(!text.contains("gizli"), "reasoning is never sent");
        assert!(text.contains("\"k\":\"user\"") && text.contains("selam") && text.contains("src/lib.rs"));
        assert!(text.contains("\"tool\":\"Bash\"") && text.contains("cargo test"), "the unanswered call is the pending approval");
        let idle = ade_remote::json::to_string(&from_transcript("s1", &items, false, 100_000));
        assert!(idle.contains("\"approval\":null"));
    }

    #[test]
    fn the_newest_blocks_win_when_space_is_short() {
        let mut items = VecDeque::new();
        for i in 0..200u64 {
            items.push_back(item(i + 1, ItemKind::Assistant(format!("mesaj numarası {i} {}", "x".repeat(200)))));
        }
        let v = from_transcript("s1", &items, false, 2_000);
        let text = ade_remote::json::to_string(&v);
        assert!(text.len() < 2_500);
        assert!(text.contains("numarası 199") && !text.contains("numarası 0 "));
    }

    #[test]
    fn terminal_fallback_keeps_only_the_tail_and_changes_seq_with_the_screen() {
        let screen: String = (0..100).map(|i| format!("satır {i}\n")).collect();
        let a = from_terminal("s2", &screen, false, 100_000);
        let text = ade_remote::json::to_string(&a);
        assert!(text.contains("satır 99") && !text.contains("satır 10\\n"));
        let b = from_terminal("s2", &format!("{screen}daha\n"), false, 100_000);
        assert_ne!(a.get("seq").and_then(Value::as_u64), b.get("seq").and_then(Value::as_u64));
    }
}
