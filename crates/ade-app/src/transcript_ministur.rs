//! Converts session transcript items ([`ade_transcript::Item`]) into Ministür blocks.
//!
//! Content exists only in memory for rendering. Thinking text is never kept (only a quiet marker
//! is possible); tool outputs are shown as short previews.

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

    let mut blocks: Vec<MinisturBlock> = Vec::new();
    for item in items {
        match &item.kind {
            ItemKind::User(text) => blocks.push(MinisturBlock::UserBubble(text.clone())),
            ItemKind::Assistant(text) => blocks.extend(markdown_blocks(text)),
            ItemKind::Thinking | ItemKind::ToolResult { .. } => {}
            ItemKind::ToolUse {
                tool_use_id,
                name,
                info,
            } => {
                let result = results.get(tool_use_id.as_str());
                if matches!(name.as_str(), "Edit" | "MultiEdit" | "Write")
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
    blocks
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
        "Read" | "NotebookRead" | "NotebookEdit" | "LS" => short_path(&info.target),
        _ if !info.target.is_empty() => short(&info.target, 90),
        _ => info.description.clone().unwrap_or_default(),
    };
    let summary = match result {
        Some(r) if r.is_error => "hata".to_owned(),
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

fn inline_spans(text: &str) -> Vec<StyledSpan> {
    crate::ministur_parse::parse_inline_spans_pub(&text.replace("**", ""))
}

/// Light Markdown: fenced code blocks, headings, paragraphs, bullet normalisation.
pub fn markdown_blocks(text: &str) -> Vec<MinisturBlock> {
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

    for raw in text.lines() {
        let line = raw.trim_end();
        if let Some((lang, lines)) = code.as_mut() {
            if line.trim_start().starts_with("```") {
                let (lang, lines) = (lang.take(), std::mem::take(lines));
                blocks.push(MinisturBlock::CodeBlock {
                    language: lang,
                    lines,
                });
                code = None;
            } else if lines.len() < MAX_CODE_LINES {
                lines.push(line.to_owned());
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
        if trimmed.starts_with('#') {
            let level = trimmed.chars().take_while(|&c| c == '#').count();
            if (1..=6).contains(&level) && trimmed[level..].starts_with(' ') {
                flush(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::Paragraph(vec![StyledSpan {
                    text: trimmed[level..].trim().replace("**", ""),
                    kind: SpanKind::Heading,
                }]));
                continue;
            }
        }
        let normalised = if let Some(item) = trimmed
            .strip_prefix("- ")
            .or_else(|| trimmed.strip_prefix("* "))
        {
            format!("• {item}")
        } else {
            line.to_owned()
        };
        pending.push(normalised);
    }
    if let Some((lang, lines)) = code.take() {
        blocks.push(MinisturBlock::CodeBlock {
            language: lang,
            lines,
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
}
