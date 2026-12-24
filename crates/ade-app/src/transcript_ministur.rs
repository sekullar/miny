//! Converts session transcript items ([`ade_transcript::Item`]) into Ministür blocks.
//!
//! Content exists only in memory for rendering. Reasoning text is shown as a collapsed row (and
//! only when Claude did not redact it); tool outputs are shown as short previews.

use std::collections::{HashMap, HashSet, VecDeque};

use ade_transcript::{Item, ItemKind, ToolInfo};
use ade_ui::sample::{
    MinisturBlock, MinisturToolRow, SpanKind, StyledSpan, TermLineBg, ToolIconKind,
};

const MAX_CODE_LINES: usize = 120;
const MAX_DIFF_VISIBLE: usize = 18;

struct ResultInfo<'a> {
    is_error: bool,
    preview: &'a str,
    lines: usize,
}

/// Build the block list for a transcript snapshot.
pub fn blocks_from_items(items: &VecDeque<Item>, expanded: &HashSet<usize>) -> Vec<MinisturBlock> {
    let mut results: HashMap<&str, ResultInfo<'_>> = HashMap::new();
    for item in items {
        if let ItemKind::ToolResult {
            tool_use_id,
            is_error,
            preview,
            lines,
        } = &item.kind
        {
            results.insert(
                tool_use_id.as_str(),
                ResultInfo {
                    is_error: *is_error,
                    preview: preview.as_str(),
                    lines: *lines,
                },
            );
        }
    }

    // Only the newest TodoWrite is shown (every call carries the whole list).
    let last_todo_seq = items.iter().rev().find_map(|i| match &i.kind {
        ItemKind::ToolUse { name, info, .. } if name == "TodoWrite" && !info.todos.is_empty() => {
            Some(i.seq)
        }
        _ => None,
    });
    let mut blocks: Vec<MinisturBlock> = Vec::new();
    // Output tokens per assistant message of the current turn (flushed as a quiet footer).
    let mut turn_tokens: HashMap<&str, u64> = HashMap::new();
    for item in items {
        match &item.kind {
            ItemKind::User(text) => {
                flush_turn_footer(&mut blocks, &mut turn_tokens);
                blocks.push(MinisturBlock::UserBubble(text.clone()));
            }
            ItemKind::Assistant(text) => blocks.extend(markdown_blocks(text)),
            ItemKind::Usage {
                message_id,
                output_tokens,
            } => {
                let e = turn_tokens.entry(message_id.as_str()).or_insert(0);
                *e = (*e).max(*output_tokens);
            }
            ItemKind::ToolResult { .. } => {}
            ItemKind::Thinking(text) => {
                let text = text.trim();
                if text.is_empty() {
                    continue; // redacted: nothing to show
                }
                let row = MinisturToolRow {
                    id: item.seq as usize,
                    icon: ToolIconKind::Search,
                    verb: "Düşündü".into(),
                    target: short(text.lines().next().unwrap_or(""), 90),
                    summary: String::new(),
                    detail: Some(text.to_owned()),
                    expanded: expanded.contains(&(item.seq as usize)),
                };
                if let Some(MinisturBlock::ToolGroup(rows)) = blocks.last_mut() {
                    rows.push(row);
                } else {
                    blocks.push(MinisturBlock::ToolGroup(vec![row]));
                }
            }
            ItemKind::ToolUse {
                tool_use_id,
                name,
                info,
            } => {
                let result = results.get(tool_use_id.as_str());
                if name == "TodoWrite" {
                    if Some(item.seq) == last_todo_seq {
                        blocks.push(todo_block(&info.todos));
                    }
                    continue;
                }
                if matches!(name.as_str(), "Edit" | "MultiEdit")
                    && let Some(diff) = diff_block(info)
                {
                    blocks.push(diff);
                    continue;
                }
                let Some(row) = tool_row(item.seq, name, info, result, expanded) else {
                    continue;
                };
                if let Some(MinisturBlock::ToolGroup(rows)) = blocks.last_mut() {
                    rows.push(row);
                } else {
                    blocks.push(MinisturBlock::ToolGroup(vec![row]));
                }
            }
        }
    }
    flush_turn_footer(&mut blocks, &mut turn_tokens);
    blocks
}

/// `1234` -> `1,2k`, `87` -> `87`.
fn format_tokens(n: u64) -> String {
    if n < 1000 {
        n.to_string()
    } else {
        let s = format!("{:.1}", n as f64 / 1000.0);
        format!("{}k", s.trim_end_matches(".0").replace('.', ","))
    }
}

/// Quiet per-turn footer: total output tokens of the assistant's messages since the last prompt.
fn flush_turn_footer(blocks: &mut Vec<MinisturBlock>, turn_tokens: &mut HashMap<&str, u64>) {
    let total: u64 = turn_tokens.values().sum();
    turn_tokens.clear();
    if total > 0 && !blocks.is_empty() {
        blocks.push(MinisturBlock::Paragraph(vec![StyledSpan {
            text: format!("↓ {} token", format_tokens(total)),
            kind: SpanKind::Dim,
        }]));
    }
}

fn todo_block(todos: &[(String, String)]) -> MinisturBlock {
    let done = todos.iter().filter(|(_, s)| s == "completed").count();
    let mut spans = vec![StyledSpan {
        text: format!("Görevler · {done}/{}", todos.len()),
        kind: SpanKind::Dim,
    }];
    for (content, status) in todos {
        let (glyph, kind) = match status.as_str() {
            "completed" => ("✓", SpanKind::Dim),
            "in_progress" => ("◐", SpanKind::Mint),
            _ => ("○", SpanKind::Normal),
        };
        spans.push(StyledSpan {
            text: format!("\n{glyph} {content}"),
            kind,
        });
    }
    MinisturBlock::Paragraph(spans)
}

fn tool_row(
    seq: u64,
    name: &str,
    info: &ToolInfo,
    result: Option<&ResultInfo<'_>>,
    expanded: &HashSet<usize>,
) -> Option<MinisturToolRow> {
    let (icon, verb): (ToolIconKind, String) = match name {
        "Read" | "NotebookRead" => (ToolIconKind::FileRead, "Dosya okudu".into()),
        "Grep" | "Glob" | "LS" | "WebSearch" => (ToolIconKind::Search, "Aradı".into()),
        "Bash" => (ToolIconKind::Search, "Komut".into()),
        "WebFetch" => (ToolIconKind::FileRead, "Sayfa okudu".into()),
        "Task" | "Agent" => (ToolIconKind::Search, "Alt ajan".into()),
        "NotebookEdit" => (ToolIconKind::Edit, "Düzenledi".into()),
        "Write" => (ToolIconKind::Edit, "Dosya yazdı".into()),
        _ if mcp_parts(name).is_some() => (ToolIconKind::Search, "MCP".into()),
        "TodoWrite" => return None,
        other => (ToolIconKind::Search, other.to_owned()),
    };
    let target = match name {
        // A human description ("Run tests") reads better than the raw command line.
        "Bash" | "Task" | "Agent" => info
            .description
            .clone()
            .filter(|d| !d.trim().is_empty())
            .unwrap_or_else(|| short(info.target.lines().next().unwrap_or(""), 90)),
        "Read" | "NotebookRead" | "NotebookEdit" | "LS" | "Write" => short_path(&info.target),
        _ if mcp_parts(name).is_some() => {
            let (server, tool) = mcp_parts(name).unwrap_or(("", ""));
            format!("{server} · {tool}")
        }
        _ if !info.target.is_empty() => short(&info.target, 90),
        _ => info.description.clone().unwrap_or_default(),
    };
    let summary = match result {
        Some(r) if r.is_error => match r.preview.lines().find(|l| !l.trim().is_empty()) {
            Some(first) => format!("hata · {}", short(first, 60)),
            None => "hata".to_owned(),
        },
        Some(_) if name == "Write" => match info.new_text.as_deref() {
            Some(t) if !t.ends_with('…') => format!("{} satır yazıldı", t.lines().count()),
            _ => "yazıldı".to_owned(),
        },
        Some(r) if name == "Read" && r.lines > 0 => format!("{} satır okundu", r.lines),
        Some(r) if matches!(name, "Grep" | "Glob") && r.lines > 0 => {
            format!("{} sonuç", r.lines)
        }
        Some(r) if name == "Bash" => {
            if r.lines == 0 {
                "tamam".to_owned()
            } else {
                format!("{} satır çıktı", r.lines)
            }
        }
        Some(r) => short(r.preview.lines().next().unwrap_or(""), 70),
        None => "çalışıyor…".to_owned(),
    };
    let detail = result
        .map(|r| r.preview.trim().to_owned())
        .filter(|s| !s.is_empty());
    Some(MinisturToolRow {
        id: seq as usize,
        icon,
        verb,
        target,
        summary,
        detail,
        expanded: expanded.contains(&(seq as usize)),
    })
}

/// `mcp__server__tool` -> `("server", "tool")`.
fn mcp_parts(name: &str) -> Option<(&str, &str)> {
    let rest = name.strip_prefix("mcp__")?;
    let (server, tool) = rest.split_once("__")?;
    (!server.is_empty() && !tool.is_empty()).then_some((server, tool))
}

/// Last three path components only (`…/proj/src/main.rs`), with `/` separators.
fn short_path(path: &str) -> String {
    let normalized = path.replace('\\', "/");
    let parts: Vec<&str> = normalized.split('/').filter(|p| !p.is_empty()).collect();
    if parts.len() <= 3 {
        return normalized;
    }
    format!("…/{}", parts[parts.len() - 3..].join("/"))
}

fn short(s: &str, max: usize) -> String {
    let s = s.trim();
    if s.chars().count() <= max {
        s.to_owned()
    } else {
        let mut o: String = s.chars().take(max).collect();
        o.push('…');
        o
    }
}

fn diff_block(info: &ToolInfo) -> Option<MinisturBlock> {
    let old = info.old_text.as_deref().unwrap_or("");
    let new = info.new_text.as_deref().unwrap_or("");
    if old.is_empty() && new.is_empty() {
        return None;
    }
    let mut lines: Vec<(TermLineBg, String)> = Vec::new();
    let (mut added, mut removed) = (0u32, 0u32);
    for l in old.lines() {
        lines.push((TermLineBg::DiffDel, format!("- {l}")));
        removed += 1;
    }
    for l in new.lines() {
        lines.push((TermLineBg::DiffAdd, format!("+ {l}")));
        added += 1;
    }
    let total = lines.len();
    let more_label = if total > MAX_DIFF_VISIBLE {
        format!("… {} satır daha", total - MAX_DIFF_VISIBLE)
    } else {
        String::new()
    };
    lines.truncate(MAX_DIFF_VISIBLE);
    let file = if info.target.is_empty() {
        "değişiklikler".to_owned()
    } else {
        short_path(&info.target)
    };
    Some(MinisturBlock::EditWithDiff {
        file,
        added,
        removed,
        lines,
        more_label,
    })
}

/// `[label](https://x)` -> `label` (links cannot be clicked here, the label is what matters).
fn strip_links(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(open) = rest.find('[') {
        let after = &rest[open + 1..];
        if let Some(close) = after.find("](")
            && !after[..close].contains('\n')
            && let Some(end) = after[close + 2..].find(')')
        {
            out.push_str(&rest[..open]);
            out.push_str(&after[..close]);
            rest = &after[close + 2 + end + 1..];
            continue;
        }
        out.push_str(&rest[..=open]);
        rest = after;
    }
    out.push_str(rest);
    out
}

/// Inline Markdown: `code`, **bold** and links.
fn inline_spans(text: &str) -> Vec<StyledSpan> {
    let text = strip_links(text);
    let mut out: Vec<StyledSpan> = Vec::new();
    for (i, segment) in text.split("**").enumerate() {
        if segment.is_empty() {
            continue;
        }
        for mut span in crate::ministur_parse::parse_inline_spans_pub(segment) {
            if i % 2 == 1 && span.kind == SpanKind::Normal {
                span.kind = SpanKind::Bold;
            }
            out.push(span);
        }
    }
    out
}

/// Plain text of a table cell (no Markdown markers).
fn plain_cell(raw: &str) -> String {
    strip_links(raw.trim())
        .replace("**", "")
        .replace('`', "")
        .replace("\\|", "|")
        .trim()
        .to_owned()
}

/// Split `| a | b |` into cells (outer pipes optional, `\|` stays inside a cell).
fn table_cells(line: &str) -> Vec<String> {
    let t = line.trim();
    let t = t.strip_prefix('|').unwrap_or(t);
    let t = t.strip_suffix('|').filter(|_| !t.ends_with("\\|")).unwrap_or(t);
    let mut cells = Vec::new();
    let mut cur = String::new();
    let mut prev_backslash = false;
    for ch in t.chars() {
        if ch == '|' && !prev_backslash {
            cells.push(plain_cell(&cur));
            cur.clear();
        } else {
            cur.push(ch);
        }
        prev_backslash = ch == '\\';
    }
    cells.push(plain_cell(&cur));
    cells
}

/// `|---|:---:|` style separator row.
fn is_table_separator(line: &str) -> bool {
    let t = line.trim();
    if !t.contains('-') || !t.contains('|') {
        return false;
    }
    let cells = table_cells(t);
    !cells.is_empty()
        && cells.iter().all(|c| {
            let c = c.trim();
            !c.is_empty()
                && c.chars().all(|ch| matches!(ch, '-' | ':'))
                && c.contains('-')
        })
}

fn is_table_row(line: &str) -> bool {
    let t = line.trim();
    t.starts_with('|') || (t.contains('|') && t.matches('|').count() >= 2)
}

fn is_horizontal_rule(line: &str) -> bool {
    let t = line.trim();
    t.len() >= 3
        && ['-', '*', '_']
            .iter()
            .any(|&c| t.chars().all(|x| x == c || x == ' ') && t.chars().filter(|&x| x == c).count() >= 3)
}

/// Markdown for chat: fenced code, tables, headings, quotes, nested / task / numbered lists,
/// **bold**, `code` and links.
pub fn markdown_blocks(text: &str) -> Vec<MinisturBlock> {
    let lines: Vec<&str> = text.lines().collect();
    let mut blocks = Vec::new();
    let mut pending: Vec<String> = Vec::new();
    let mut code: Option<(Option<String>, Vec<String>)> = None;

    fn flush(blocks: &mut Vec<MinisturBlock>, pending: &mut Vec<String>) {
        if pending.is_empty() {
            return;
        }
        let joined = pending.join("\n");
        pending.clear();
        if !joined.trim().is_empty() {
            blocks.push(MinisturBlock::Paragraph(inline_spans(joined.trim())));
        }
    }

    let mut i = 0;
    while i < lines.len() {
        let raw = lines[i];
        let line = raw.trim_end();
        i += 1;
        if let Some((lang, code_lines)) = code.as_mut() {
            if line.trim_start().starts_with("```") {
                let (lang, code_lines) = (lang.take(), std::mem::take(code_lines));
                blocks.push(MinisturBlock::CodeBlock {
                    language: lang,
                    lines: code_lines,
                });
                code = None;
            } else if code_lines.len() < MAX_CODE_LINES {
                code_lines.push(line.to_owned());
            }
            continue;
        }
        let trimmed = line.trim_start();
        if let Some(rest) = trimmed.strip_prefix("```") {
            flush(&mut blocks, &mut pending);
            let lang = rest.trim();
            code = Some(((!lang.is_empty()).then(|| lang.to_owned()), Vec::new()));
            continue;
        }
        if trimmed.is_empty() {
            flush(&mut blocks, &mut pending);
            continue;
        }
        // Table: a row followed by a `|---|---|` separator.
        if is_table_row(trimmed) && i < lines.len() && is_table_separator(lines[i]) {
            flush(&mut blocks, &mut pending);
            let header = table_cells(trimmed);
            i += 1; // separator
            let mut rows: Vec<Vec<String>> = Vec::new();
            while i < lines.len() && is_table_row(lines[i]) && !lines[i].trim().is_empty() {
                rows.push(table_cells(lines[i]));
                i += 1;
                if rows.len() >= 60 {
                    break;
                }
            }
            blocks.push(MinisturBlock::Table { header, rows });
            continue;
        }
        if is_horizontal_rule(trimmed) {
            flush(&mut blocks, &mut pending);
            continue;
        }
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|&c| c == '#').count();
            if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
                flush(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::Paragraph(vec![StyledSpan {
                    text: strip_links(trimmed[level..].trim()).replace("**", ""),
                    kind: SpanKind::Heading,
                }]));
                continue;
            }
        }
        if trimmed.starts_with('>') {
            flush(&mut blocks, &mut pending);
            let mut quoted: Vec<String> = Vec::new();
            let mut j = i - 1;
            while j < lines.len() && lines[j].trim_start().starts_with('>') {
                quoted.push(lines[j].trim_start().trim_start_matches('>').trim().to_owned());
                j += 1;
            }
            i = j;
            let mut spans: Vec<StyledSpan> = Vec::new();
            for (n, q) in quoted.iter().enumerate() {
                let prefix = if n == 0 { "▎ " } else { "\n▎ " };
                spans.push(StyledSpan {
                    text: prefix.to_owned(),
                    kind: SpanKind::Mint,
                });
                for mut sp in inline_spans(q) {
                    if sp.kind == SpanKind::Normal {
                        sp.kind = SpanKind::Muted;
                    }
                    spans.push(sp);
                }
            }
            blocks.push(MinisturBlock::Paragraph(spans));
            continue;
        }
        // Lists: keep the nesting indentation, normalise markers, show task boxes.
        let indent = line.len() - trimmed.len();
        let pad = " ".repeat((indent / 2).min(4) * 2);
        let normalised = if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
            .or_else(|| trimmed.strip_prefix("+ "))
        {
            let (marker, item) = if let Some(r) = item.strip_prefix("[ ] ") {
                ("☐", r)
            } else if let Some(r) = item.strip_prefix("[x] ").or_else(|| item.strip_prefix("[X] ")) {
                ("☑", r)
            } else if indent >= 2 {
                ("◦", item)
            } else {
                ("•", item)
            };
            format!("{pad}{marker} {item}")
        } else if trimmed.chars().next().is_some_and(|c| c.is_ascii_digit()) && indent > 0 {
            format!("{pad}{trimmed}")
        } else {
            line.to_owned()
        };
        pending.push(normalised);
    }
    if let Some((lang, code_lines)) = code.take() {
        blocks.push(MinisturBlock::CodeBlock {
            language: lang,
            lines: code_lines,
        });
    }
    flush(&mut blocks, &mut pending);
    blocks
}

#[cfg(test)]
mod tests {
    use super::*;
    use ade_transcript::parse_claude_line;

    fn items(lines: &[&str]) -> VecDeque<Item> {
        let mut out = VecDeque::new();
        let mut seq = 1;
        for l in lines {
            for kind in parse_claude_line(l) {
                out.push_back(Item { seq, kind });
                seq += 1;
            }
        }
        out
    }

    #[test]
    fn mcp_calls_are_named_and_new_files_are_one_row_not_a_diff() {
        let it = items(&[
            r#"{"type":"user","message":{"content":"go"}}"#,
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"m1","name":"mcp__chrome-devtools__evaluate_script","input":{}},{"type":"tool_use","id":"w1","name":"Write","input":{"file_path":"C:/p/plan.md","content":"a\nb\nc"}}]}}"#,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"m1","is_error":true,"content":"Page closed\nmore"},{"type":"tool_result","tool_use_id":"w1","content":"ok"}]}}"#,
        ]);
        let blocks = blocks_from_items(&it, &HashSet::new());
        assert!(!blocks.iter().any(|b| matches!(b, MinisturBlock::EditWithDiff { .. })));
        let rows = blocks
            .iter()
            .find_map(|b| match b {
                MinisturBlock::ToolGroup(r) => Some(r),
                _ => None,
            })
            .expect("group");
        assert_eq!(rows[0].verb, "MCP");
        assert_eq!(rows[0].target, "chrome-devtools · evaluate_script");
        assert_eq!(rows[0].summary, "hata · Page closed");
        assert_eq!(rows[1].verb, "Dosya yazdı");
        assert_eq!(rows[1].summary, "3 satır yazıldı");
    }

    #[test]
    fn builds_bubbles_tool_groups_diff_and_markdown() {
        let it = items(&[
            r#"{"type":"user","message":{"content":"fix it"}}"#,
            r###"{"type":"assistant","message":{"content":[{"type":"text","text":"## Plan\n\nUse `cache`.\n\n```rust\nfn a() {}\n```"},{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"src/a.rs"}},{"type":"tool_use","id":"t2","name":"Grep","input":{"pattern":"foo"}},{"type":"tool_use","id":"t3","name":"Edit","input":{"file_path":"src/a.rs","old_string":"x","new_string":"y\nz"}}]}}"###,
            r#"{"type":"user","message":{"content":[{"type":"tool_result","tool_use_id":"t1","content":"l1\nl2"}]}}"#,
        ]);
        let blocks = blocks_from_items(&it, &HashSet::new());
        assert!(matches!(blocks[0], MinisturBlock::UserBubble(_)));
        assert!(matches!(&blocks[1], MinisturBlock::Paragraph(s) if s[0].kind == SpanKind::Heading));
        assert!(blocks.iter().any(|b| matches!(b, MinisturBlock::CodeBlock { language: Some(l), .. } if l == "rust")));
        let group = blocks
            .iter()
            .find_map(|b| match b {
                MinisturBlock::ToolGroup(r) => Some(r),
                _ => None,
            })
            .expect("tool group");
        assert_eq!(group.len(), 2);
        assert_eq!(group[0].summary, "2 satır okundu");
        assert_eq!(short_path(r"C:\Users\a\proj\src\main.rs"), "…/proj/src/main.rs");
        assert_eq!(short_path("src/a.rs"), "src/a.rs");
        assert_eq!(group[1].summary, "çalışıyor…");
        let diff = blocks.iter().find_map(|b| match b {
            MinisturBlock::EditWithDiff { added, removed, .. } => Some((*added, *removed)),
            _ => None,
        });
        assert_eq!(diff, Some((2, 1)));
    }

    #[test]
    fn tool_row_ids_are_stable_sequence_numbers() {
        let it = items(&[
            r#"{"type":"assistant","message":{"content":[{"type":"tool_use","id":"t1","name":"Read","input":{"file_path":"a"}}]}}"#,
        ]);
        let mut exp = HashSet::new();
        exp.insert(1usize);
        let blocks = blocks_from_items(&it, &exp);
        match &blocks[0] {
            MinisturBlock::ToolGroup(rows) => {
                assert_eq!(rows[0].id, 1);
                assert!(rows[0].expanded);
            }
            _ => panic!(),
        }
    }

    /// Manual preview (no window): `MINY_PREVIEW_JSONL=<transcript.jsonl> MINY_PREVIEW_OUT=<png>
    /// cargo test -p ade-app real_transcript_preview -- --ignored`.
    #[test]
    #[ignore]
    fn real_transcript_preview() {
        let (Some(jsonl), Some(out)) = (
            std::env::var_os("MINY_PREVIEW_JSONL"),
            std::env::var_os("MINY_PREVIEW_OUT"),
        ) else {
            return;
        };
        let mut tail = ade_transcript::TranscriptTail::open(std::path::PathBuf::from(jsonl));
        tail.refresh();
        let blocks = blocks_from_items(tail.items(), &HashSet::new());
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let (w, h) = (1280.0_f32, 720.0_f32);
        let mut state = ade_ui::sample::ui_state_code();
        state.view_mode = ade_ui::sample::ViewMode::Ministur;
        let mut d = ade_ui::sample::ministur_main();
        d.session_meta = None;
        d.notices.clear();
        d.blocks = blocks;
        state.content = ade_ui::MainContent::Ministur(d);
        let theme = ade_ui::Theme::for_color_theme(ade_ui::ColorTheme::Nane);
        let mut painter = ade_core::CpuPainter::new(w as u32, h as u32, 1.0, &root);
        painter.warm_up();
        let mut dl = ade_core::DisplayList::default();
        let _ = ade_ui::render_main_with_terminal(&mut dl, &mut painter, &theme, &state, w, h, 1.0, |_, _, _| {});
        painter.render(&dl, &ade_core::Damage::full(w, h));
        painter.save_png(std::path::Path::new(&out)).expect("png");
    }

    #[test]
    fn token_counts_are_compact_and_turkish_formatted() {
        assert_eq!(format_tokens(87), "87");
        assert_eq!(format_tokens(1234), "1,2k");
        assert_eq!(format_tokens(53_000), "53k");
    }

    #[test]
    fn thinking_todo_and_turn_footer_blocks() {
        let it = items(&[
            r#"{"type":"user","message":{"content":"yap"}}"#,
            r#"{"type":"assistant","message":{"id":"m1","content":[{"type":"thinking","thinking":"Once dosyayi okumaliyim"},{"type":"tool_use","id":"t1","name":"TodoWrite","input":{"todos":[{"content":"Oku","status":"completed"},{"content":"Yaz","status":"in_progress"}]}}],"usage":{"output_tokens":1500}}}"#,
            r#"{"type":"assistant","message":{"id":"m2","content":[{"type":"text","text":"Bitti."}],"usage":{"output_tokens":700}}}"#,
            r#"{"type":"user","message":{"content":"tesekkurler"}}"#,
        ]);
        let blocks = blocks_from_items(&it, &HashSet::new());
        // thinking row with expandable detail
        let row = blocks
            .iter()
            .find_map(|b| match b {
                MinisturBlock::ToolGroup(r) if r[0].verb == "Düşündü" => Some(&r[0]),
                _ => None,
            })
            .expect("thinking row");
        assert_eq!(row.detail.as_deref(), Some("Once dosyayi okumaliyim"));
        // todo list shows progress
        assert!(blocks.iter().any(|b| matches!(b, MinisturBlock::Paragraph(sp) if sp[0].text == "Görevler · 1/2")));
        // footer: both messages summed, placed before the next user bubble
        let idx = blocks
            .iter()
            .position(|b| matches!(b, MinisturBlock::Paragraph(sp) if sp[0].text == "↓ 2,2k token"))
            .expect("token footer");
        assert!(matches!(blocks[idx + 1], MinisturBlock::UserBubble(_)));
    }

    #[test]
    fn markdown_tables_bold_quotes_links_and_nested_lists() {
        let md = "Seçenekler:\n\n| | A: Sıcak Yuva | B: Gece Modu |\n|---|---|---|\n| His | Samimi, huzurlu | Premium **teknolojik** |\n| Ana renk | Terakota `#C8553D` | Derin lacivert |\n\n> Not: [dokümantasyon](https://example.com) bak\n\n- ana madde\n  - alt madde\n- [ ] yapılacak\n- [x] yapıldı\n\n---\nSon **kalın** söz.";
        let blocks = markdown_blocks(md);
        let table = blocks
            .iter()
            .find_map(|b| match b {
                MinisturBlock::Table { header, rows } => Some((header, rows)),
                _ => None,
            })
            .expect("table block");
        assert_eq!(table.0, &vec!["".to_owned(), "A: Sıcak Yuva".to_owned(), "B: Gece Modu".to_owned()]);
        assert_eq!(table.1.len(), 2);
        assert_eq!(table.1[0][2], "Premium teknolojik");
        assert_eq!(table.1[1][1], "Terakota #C8553D", "inline code markers are stripped in cells");
        // no raw pipe text may leak into any paragraph
        let leaked = blocks.iter().any(|b| match b {
            MinisturBlock::Paragraph(sp) => sp.iter().any(|s| s.text.contains("|---") || s.text.contains("| His")),
            _ => false,
        });
        assert!(!leaked, "table source must not be shown as text");
        // quote keeps its label text, drops the link target
        let quote = blocks
            .iter()
            .find_map(|b| match b {
                MinisturBlock::Paragraph(sp) if sp[0].text.starts_with('▎') => {
                    Some(sp.iter().map(|s| s.text.clone()).collect::<String>())
                }
                _ => None,
            })
            .expect("quote");
        assert!(quote.contains("dokümantasyon bak") && !quote.contains("example.com"), "{quote}");
        // lists keep nesting and task boxes
        let list = blocks
            .iter()
            .find_map(|b| match b {
                MinisturBlock::Paragraph(sp) if sp.iter().any(|s| s.text.contains("ana madde")) => {
                    Some(sp.iter().map(|s| s.text.clone()).collect::<String>())
                }
                _ => None,
            })
            .expect("list");
        assert!(list.contains("• ana madde") && list.contains("  ◦ alt madde"), "{list}");
        assert!(list.contains("☐ yapılacak") && list.contains("☑ yapıldı"), "{list}");
        // bold becomes a bold span
        let last = blocks.last().unwrap();
        match last {
            MinisturBlock::Paragraph(sp) => assert!(sp.iter().any(|s| s.kind == SpanKind::Bold && s.text == "kalın")),
            other => panic!("unexpected {other:?}"),
        }
    }

    #[test]
    fn pipes_in_prose_without_a_separator_row_stay_text() {
        let blocks = markdown_blocks("a | b | c\nsonra devam");
        assert!(blocks.iter().all(|b| !matches!(b, MinisturBlock::Table { .. })));
    }

    /// Manual preview: `MINY_PREVIEW_MD=<file.md> MINY_PREVIEW_OUT=<png> cargo test -p ade-app
    /// markdown_preview -- --ignored` renders one Markdown message as a Ministür stream.
    #[test]
    #[ignore]
    fn markdown_preview() {
        let (Some(md), Some(out)) = (
            std::env::var_os("MINY_PREVIEW_MD"),
            std::env::var_os("MINY_PREVIEW_OUT"),
        ) else {
            return;
        };
        let text = std::fs::read_to_string(md).unwrap();
        let mut blocks = vec![MinisturBlock::UserBubble("Tasarım yönü için seçenekler sun".into())];
        blocks.extend(markdown_blocks(&text));
        let root = std::path::PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
        let h_env = std::env::var("MINY_PREVIEW_H").ok().and_then(|v| v.parse::<f32>().ok()).unwrap_or(720.0);
        let (w, h) = (1280.0_f32, h_env);
        let mut state = ade_ui::sample::ui_state_code();
        state.view_mode = ade_ui::sample::ViewMode::Ministur;
        let mut d = ade_ui::sample::ministur_main();
        d.session_meta = None;
        d.notices.clear();
        d.blocks = blocks;
        state.content = ade_ui::MainContent::Ministur(d);
        let theme = ade_ui::Theme::for_color_theme(ade_ui::ColorTheme::Nane);
        let mut painter = ade_core::CpuPainter::new(w as u32, h as u32, 1.0, &root);
        painter.warm_up();
        let mut dl = ade_core::DisplayList::default();
        let _ = ade_ui::render_main_with_terminal(&mut dl, &mut painter, &theme, &state, w, h, 1.0, |_, _, _| {});
        painter.render(&dl, &ade_core::Damage::full(w, h));
        painter.save_png(std::path::Path::new(&out)).expect("png");
    }
}
