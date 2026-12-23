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
