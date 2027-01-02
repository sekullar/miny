//! Per-agent Ministür parsers + [`MinisturSource`] abstraction.
//!
//! Strips noisy terminal TUI chrome (pixel banners, horizontal rules, bottom composer frames,
//! placeholder suggestions like `Try "..."`, status/shortcut bars) and converts real session
//! metadata into a quiet single-line header strip + compact notice pills, while turning real
//! conversation turns into clean structured Ministür blocks.
//!
//! Architecture:
//! - [`MinisturSource`] abstracts the data source so live terminal grids ([`TerminalGridSource`])
//!   and future structured transcript log files feed the exact same parser/UI pipeline.
//! - Separate per-agent parser modules (`claude`, `codex`, `agy`) handle each CLI's output idioms
//!   and fall back losslessly to readable paragraphs for unrecognized text.

use std::collections::{HashMap, HashSet};

use ade_sessions::{AgentKind as ProcessAgent, ManagedSession};
use ade_term::alacritty_terminal::grid::Dimensions;
use ade_ui::{
    AgentKind, MascotMood,
    sample::{
        MinisturBlock, MinisturData, MinisturToolRow, SpanKind, StyledSpan, TermLineBg,
        ToolIconKind,
    },
};

/// Raw snapshot emitted by a [`MinisturSource`] implementation.
#[derive(Clone, Debug)]
pub struct MinisturSnapshot {
    pub agent: ProcessAgent,
    pub raw_text: String,
}

/// Pluggable data source for Ministür (currently ConPTY terminal grid; future: transcript logs).
pub trait MinisturSource {
    fn read_snapshot(&self) -> MinisturSnapshot;
}

/// Terminal-grid [`MinisturSource`] backed by a live [`ManagedSession`].
pub struct TerminalGridSource<'a> {
    pub session: &'a ManagedSession,
}

impl MinisturSource for TerminalGridSource<'_> {
    fn read_snapshot(&self) -> MinisturSnapshot {
        MinisturSnapshot {
            agent: self.session.info.agent,
            raw_text: read_terminal_grid_text(self.session),
        }
    }
}

/// In-memory synthetic snapshot source (used by tests and headless previews).
#[cfg(test)]
pub struct StaticSnapshotSource {
    pub agent: ProcessAgent,
    pub raw_text: String,
}

#[cfg(test)]
impl MinisturSource for StaticSnapshotSource {
    fn read_snapshot(&self) -> MinisturSnapshot {
        MinisturSnapshot {
            agent: self.agent,
            raw_text: self.raw_text.clone(),
        }
    }
}

/// Parsed Ministür view data plus inferred mascot mood and live working signals.
#[derive(Clone, Debug)]
pub struct ParsedMinistur {
    pub data: MinisturData,
    pub inferred_mood: MascotMood,
    /// True when the terminal snapshot contains an explicit live working signal
    /// (e.g., `esc to interrupt`, active braille spinner, or trailing live `Thinking…`).
    pub has_live_working_signal: bool,
    /// True when the bottom of the TUI shows an idle interactive prompt with no interrupt bar.
    pub has_idle_prompt: bool,
    /// True when at least one real conversation block (user prompt, assistant text, tool, diff,
    /// code, approval) was parsed — `false` on a freshly opened empty session.
    pub has_real_messages: bool,
    /// Optional model name extracted from quiet banner metadata (e.g. `Opus 4.6`, `gpt-5`).
    pub parsed_model: Option<String>,
}

/// Extract visible + scrollback-visible text lines from a session's ConPTY terminal grid.
pub fn read_terminal_grid_text(session: &ManagedSession) -> String {
    let Some(terminal) = session.terminal() else {
        return String::new();
    };
    let term = terminal.term.lock();
    let content = term.renderable_content();
    let mut rows: HashMap<i32, Vec<(usize, char)>> = HashMap::new();
    for item in content.display_iter {
        if item.point.line.0 >= -(term.grid().display_offset() as i32) {
            rows.entry(item.point.line.0).or_default().push((
                item.point.column.0,
                if item.c == '\0' { ' ' } else { item.c },
            ));
        }
    }
    let mut lines = Vec::new();
    let mut keys: Vec<_> = rows.keys().copied().collect();
    keys.sort_unstable();
    for key in keys {
        let mut chars = vec![' '; term.columns()];
        if let Some(items) = rows.get(&key) {
            for (col, ch) in items {
                if *col < chars.len() {
                    chars[*col] = *ch;
                }
            }
        }
        lines.push(chars.into_iter().collect::<String>().trim_end().to_owned());
    }
    lines.join("\n")
}

/// Parse any [`MinisturSource`] into structured [`ParsedMinistur`] data.
#[allow(dead_code)]
pub fn parse_from_source(
    source: &dyn MinisturSource,
    expanded_tools: &HashSet<usize>,
) -> ParsedMinistur {
    let snap = source.read_snapshot();
    parse_for_agent(snap.agent, &snap.raw_text, expanded_tools)
}

/// Backward-compatible convenience entry point for Claude terminal text.
#[allow(dead_code)]
pub fn parse_terminal(input: &str) -> MinisturData {
    parse_for_agent(ProcessAgent::Claude, input, &HashSet::new()).data
}

/// Dispatch terminal snapshot parsing to the agent-specific module.
pub fn parse_for_agent(
    agent: ProcessAgent,
    input: &str,
    expanded_tools: &HashSet<usize>,
) -> ParsedMinistur {
    let mut parsed = match agent {
        ProcessAgent::Claude => claude::parse(input, expanded_tools),
        ProcessAgent::Codex => codex::parse(input, expanded_tools),
        ProcessAgent::Agy => agy::parse(input, expanded_tools),
        ProcessAgent::Shell => agy::parse(input, expanded_tools),
    };
    let inferred_mood = infer_mood_from_blocks(&parsed.data.blocks);
    parsed.inferred_mood = inferred_mood;
    parsed.data.mascot_mood = inferred_mood;
    parsed
}

/// Reconcile parsed Ministür blocks and mascot mood against verified live session activity.
///
/// - When `live_working` is `false` (stale screen / idle timeout / idle prompt / dead process),
///   all stale `MinisturBlock::Thinking` spinners are removed and `Thinking`/`Working` mascot
///   moods settle cleanly to `MascotMood::Idle`.
/// - When `live_working` is `true`, only the latest active `Thinking` block is retained (never
///   duplicated from older scrollback turns), and an `Idle` mood promotes to `Thinking`.
pub fn reconcile_activity(parsed: &mut ParsedMinistur, live_working: bool) {
    if !live_working {
        parsed
            .data
            .blocks
            .retain(|b| !matches!(b, MinisturBlock::Thinking(_)));
        if matches!(
            parsed.inferred_mood,
            MascotMood::Thinking | MascotMood::Working
        ) {
            parsed.inferred_mood = MascotMood::Idle;
        }
        parsed.data.mascot_mood = parsed.inferred_mood;
        return;
    }

    let last_thinking_idx = parsed
        .data
        .blocks
        .iter()
        .rposition(|b| matches!(b, MinisturBlock::Thinking(_)));
    if let Some(keep_idx) = last_thinking_idx {
        let mut idx = 0usize;
        parsed.data.blocks.retain(|b| {
            let keep = !matches!(b, MinisturBlock::Thinking(_)) || idx == keep_idx;
            idx += 1;
            keep
        });
    } else if parsed.has_live_working_signal
        && !parsed
            .data
            .blocks
            .iter()
            .any(|b| matches!(b, MinisturBlock::ApprovalCard { .. }))
    {
        parsed
            .data
            .blocks
            .push(MinisturBlock::Thinking("Düşünüyor…".into()));
    }

    if parsed.inferred_mood == MascotMood::Idle {
        parsed.inferred_mood = MascotMood::Thinking;
    }
    parsed.data.mascot_mood = parsed.inferred_mood;
}

/// True when a line looks like a completed past-tense Claude turn summary
/// (e.g. `✻ Baked for 4s`, `✽ Worked for 1m 12s`, `✶ Crunched for 8s`), NOT an active spinner.
fn is_completed_turn_summary(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    if let Some(pos) = low.find(" for ") {
        let rest = low[pos + 5..].trim_start();
        if rest.chars().next().is_some_and(|c| c.is_ascii_digit()) {
            return true;
        }
    }
    low.contains("completed in ") || low.contains("finished in ")
}

fn contains_braille_spinner(line: &str) -> bool {
    line.chars().any(|c| matches!(c, '\u{2800}'..='\u{28FF}'))
}

fn has_interrupt_hint(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    low.contains("esc to interrupt")
        || low.contains("esc to cancel")
        || low.contains("ctrl+c to interrupt")
        || low.contains("ctrl+c to cancel")
}

/// Derive a calm mascot mood from the latest structured blocks in the stream.
pub fn infer_mood_from_blocks(blocks: &[MinisturBlock]) -> MascotMood {
    if blocks
        .iter()
        .any(|b| matches!(b, MinisturBlock::ApprovalCard { .. }))
    {
        return MascotMood::WaitingApproval;
    }
    if let Some(last) = blocks.last() {
        match last {
            MinisturBlock::Thinking(_) => return MascotMood::Thinking,
            MinisturBlock::ToolGroup(_) | MinisturBlock::EditWithDiff { .. } => {
                return MascotMood::Working;
            }
            MinisturBlock::DelegationError { .. } => return MascotMood::Error,
            _ => {}
        }
    }
    if blocks.iter().rev().take(2).any(|b| matches!(b, MinisturBlock::Thinking(_))) {
        return MascotMood::Thinking;
    }
    MascotMood::Idle
}

/// Readiness state of an agent TUI for receiving Ministür prompt submissions.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TuiReadiness {
    /// Interactive prompt is visible or bracketed paste is active without blocking dialogs.
    Ready,
    /// Session is still booting/loading (empty or splash screen with no prompt yet).
    Loading,
    /// Workspace trust / login / initial setup screen is blocking normal prompt entry.
    TrustPrompt,
}

/// Detect whether an agent's terminal screen is ready to accept a prompt submission from Ministür.
pub fn detect_tui_readiness(
    agent: ProcessAgent,
    raw_text: &str,
    bracketed_paste_mode: bool,
) -> TuiReadiness {
    if agent == ProcessAgent::Shell {
        return TuiReadiness::Ready;
    }
    let trimmed = raw_text.trim();
    if trimmed.is_empty() {
        return if bracketed_paste_mode {
            TuiReadiness::Ready
        } else {
            TuiReadiness::Loading
        };
    }
    let low = trimmed.to_ascii_lowercase();
    if low.contains("do you trust the files")
        || low.contains("trust this folder")
        || low.contains("yes, i trust this folder")
        || low.contains("safety check")
        || low.contains("choose the text style")
        || low.contains("select login method")
    {
        return TuiReadiness::TrustPrompt;
    }
    if bracketed_paste_mode
        || trimmed.contains('❯')
        || trimmed.contains('›')
        || trimmed.lines().any(|l| {
            let t = strip_tui_frame_decorations(l);
            let tl = t.to_ascii_lowercase();
            t == ">"
                || t.starts_with("> ")
                || t.starts_with(">>>")
                || tl.starts_with("agy>")
                || tl.starts_with("gemini>")
                || tl.starts_with("codex>")
        })
    {
        return TuiReadiness::Ready;
    }
    // Unrecognized / splash-only screen without an explicit prompt indicator or `?2004h`
    // is treated as Loading so first messages never fire prematurely into a booting TUI.
    TuiReadiness::Loading
}

/// Map a process agent into UI `AgentKind` for optional mascot rendering.
pub fn mascot_agent_for(agent: ProcessAgent) -> Option<AgentKind> {
    match agent {
        ProcessAgent::Claude => Some(AgentKind::Claude),
        ProcessAgent::Codex => Some(AgentKind::Codex),
        ProcessAgent::Agy => Some(AgentKind::Agy),
        ProcessAgent::Shell => None,
    }
}

// ---------------------------------------------------------------------------
// Shared TUI Chrome Filtering & Inline Span Helpers
// ---------------------------------------------------------------------------

fn is_block_art_char(ch: char) -> bool {
    matches!(
        ch,
        '\u{2580}'..='\u{259F}' // Block Elements (▀▄█▌▐▛▜▙▟▝▘░▒▓)
            | '\u{2500}'..='\u{257F}' // Box Drawing (─━│┃╭╮╰╯├┤┬┴┼═║)
            | '\u{2800}'..='\u{28FF}' // Braille spinners
    )
}

fn is_rule_char(ch: char) -> bool {
    matches!(
        ch,
        '─' | '━' | '═' | '⎯' | '―' | '—' | '-' | '=' | '_' | '╭' | '╮' | '╰' | '╯' | '┬' | '┴' | '├' | '┤' | '┼' | '·'
    )
}

/// True when a line is purely (or predominantly) a horizontal rule / box border.
fn is_horizontal_rule(line: &str) -> bool {
    let trimmed = line.trim();
    if trimmed.is_empty() {
        return false;
    }
    let non_ws: Vec<char> = trimmed.chars().filter(|c| !c.is_whitespace()).collect();
    if non_ws.len() < 4 {
        return false;
    }
    let rule_count = non_ws.iter().filter(|&&c| is_rule_char(c)).count();
    rule_count * 10 >= non_ws.len() * 8
}

/// True when a line is purely pixel-logo / block-drawing art (no readable text).
fn is_pure_block_art(line: &str) -> bool {
    let non_ws: Vec<char> = line.chars().filter(|c| !c.is_whitespace()).collect();
    if non_ws.is_empty() {
        return false;
    }
    let art = non_ws.iter().filter(|&&c| is_block_art_char(c)).count();
    art * 10 >= non_ws.len() * 7
}

/// Strip leading pixel-logo cells or side box-frame bars (`│`) and trailing glued rule runs
/// (such as `upgrade / Anthropic.ClaudeCode──────────`).
fn strip_tui_frame_decorations(line: &str) -> String {
    let mut s = line.trim();
    // Strip outer box borders `│ ... │`
    if let Some(inner) = s.strip_prefix('│') {
        s = inner.trim_start();
    }
    if let Some(inner) = s.strip_suffix('│') {
        s = inner.trim_end();
    }
    // Strip leading pixel-art banner prefix (e.g. `▐▛███▜▌   Claude Code v2.1.318`)
    let mut chars = s.char_indices().peekable();
    let mut art_prefix_count = 0usize;
    let mut cut_at = 0usize;
    while let Some(&(idx, ch)) = chars.peek() {
        if is_block_art_char(ch) {
            art_prefix_count += 1;
            chars.next();
            cut_at = idx + ch.len_utf8();
        } else if ch.is_whitespace() && art_prefix_count > 0 {
            chars.next();
            cut_at = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if art_prefix_count >= 2 && cut_at < s.len() {
        s = s[cut_at..].trim_start();
    }
    // Strip trailing/leading glued horizontal rules (>= 4 consecutive rule chars)
    let stripped_end = trim_glued_rule_tail(s);
    let stripped_both = trim_glued_rule_head(stripped_end);
    // Strip solitary cursor block markers at end of line
    stripped_both
        .trim_end_matches(['█', '▏', '▎', '▍', '▌', '▋', '▊', '▉'])
        .trim()
        .to_owned()
}

fn trim_glued_rule_tail(s: &str) -> &str {
    let mut run = 0usize;
    let mut cut = s.len();
    for (idx, ch) in s.char_indices().rev() {
        if matches!(ch, '─' | '━' | '═' | '⎯' | '╭' | '╮' | '╰' | '╯') {
            run += 1;
            cut = idx;
        } else if ch.is_whitespace() && run >= 4 {
            cut = idx;
            break;
        } else {
            break;
        }
    }
    if run >= 4 { s[..cut].trim_end() } else { s }
}

fn trim_glued_rule_head(s: &str) -> &str {
    let mut run = 0usize;
    let mut cut = 0usize;
    for (idx, ch) in s.char_indices() {
        if matches!(ch, '─' | '━' | '═' | '⎯' | '╭' | '╮' | '╰' | '╯') {
            run += 1;
            cut = idx + ch.len_utf8();
        } else {
            break;
        }
    }
    if run >= 4 { s[cut..].trim_start() } else { s }
}

/// Parse inline `` `code` `` spans inside a paragraph line.
pub(crate) fn parse_inline_spans_pub(text: &str) -> Vec<StyledSpan> {
    parse_inline_spans(text)
}

fn parse_inline_spans(text: &str) -> Vec<StyledSpan> {
    let mut spans = Vec::new();
    let mut buf = String::new();
    let mut in_code = false;
    for ch in text.chars() {
        if ch == '`' {
            if !buf.is_empty() {
                spans.push(StyledSpan {
                    text: std::mem::take(&mut buf),
                    kind: if in_code {
                        SpanKind::InlineCode
                    } else {
                        SpanKind::Normal
                    },
                });
            }
            in_code = !in_code;
        } else {
            buf.push(ch);
        }
    }
    if !buf.is_empty() {
        spans.push(StyledSpan {
            text: buf,
            kind: SpanKind::Normal,
        });
    }
    if spans.is_empty() {
        spans.push(StyledSpan {
            text: text.to_owned(),
            kind: SpanKind::Normal,
        });
    }
    spans
}

fn flush_paragraph(blocks: &mut Vec<MinisturBlock>, pending: &mut Vec<String>) {
    while pending.last().is_some_and(|l| l.trim().is_empty()) {
        pending.pop();
    }
    while pending.first().is_some_and(|l| l.trim().is_empty()) {
        pending.remove(0);
    }
    if pending.is_empty() {
        return;
    }
    let joined = pending.join("\n");
    pending.clear();
    blocks.push(MinisturBlock::Paragraph(parse_inline_spans(&joined)));
}

fn flush_diff(
    blocks: &mut Vec<MinisturBlock>,
    diff_lines: &mut Vec<(TermLineBg, String)>,
    diff_file: &mut Option<String>,
) {
    if diff_lines.is_empty() {
        return;
    }
    let mut added = 0u32;
    let mut removed = 0u32;
    for (bg, _) in diff_lines.iter() {
        match bg {
            TermLineBg::DiffAdd => added += 1,
            TermLineBg::DiffDel => removed += 1,
            TermLineBg::None => {}
        }
    }
    let total = diff_lines.len();
    let max_visible = 18usize;
    let more_label = if total > max_visible {
        format!("… {} satır daha", total - max_visible)
    } else {
        String::new()
    };
    let shown: Vec<(TermLineBg, String)> = diff_lines.drain(..).take(max_visible).collect();
    let file = diff_file
        .take()
        .unwrap_or_else(|| "değişiklikler".to_owned());
    blocks.push(MinisturBlock::EditWithDiff {
        file,
        added,
        removed,
        lines: shown,
        more_label,
    });
}

fn push_tool_row(blocks: &mut Vec<MinisturBlock>, row: MinisturToolRow) {
    if let Some(MinisturBlock::ToolGroup(rows)) = blocks.last_mut() {
        rows.push(row);
    } else {
        blocks.push(MinisturBlock::ToolGroup(vec![row]));
    }
}

fn attach_tool_detail(blocks: &mut [MinisturBlock], line: &str) -> bool {
    let Some(MinisturBlock::ToolGroup(rows)) = blocks.last_mut() else {
        return false;
    };
    let Some(last_row) = rows.last_mut() else {
        return false;
    };
    let cleaned = line.trim_start_matches('⎿').trim();
    if cleaned.is_empty() {
        return true;
    }
    match &mut last_row.detail {
        Some(existing) => {
            existing.push('\n');
            existing.push_str(cleaned);
        }
        None => {
            last_row.detail = Some(cleaned.to_owned());
        }
    }
    let count = last_row
        .detail
        .as_deref()
        .map_or(0, |d| d.lines().count());
    if last_row.summary.is_empty() || last_row.summary.ends_with("satır") {
        last_row.summary = if count == 1 {
            "1 satır".into()
        } else {
            format!("{count} satır")
        };
    }
    true
}

fn is_placeholder_suggestion(prompt_body: &str) -> bool {
    let trimmed = prompt_body.trim();
    if trimmed.is_empty() {
        return true;
    }
    if let Some(rest) = trimmed.strip_prefix("Try ")
        && (rest.starts_with('"') || rest.starts_with('\'') || rest.starts_with('“'))
    {
        return true;
    }
    trimmed.eq_ignore_ascii_case("ask anything...")
        || trimmed.eq_ignore_ascii_case("type a message...")
        || trimmed.eq_ignore_ascii_case("send a message...")
}

fn is_startup_welcome_boilerplate(line: &str) -> bool {
    let low = line.to_ascii_lowercase();
    low.starts_with("welcome back")
        || low.starts_with("welcome to ")
        || low.starts_with("tips for getting started")
        || low.starts_with("run /init")
        || low.starts_with("recent activity")
        || low.starts_with("no recent activity")
        || low.starts_with("what's new")
        || low.starts_with("/help for help")
        || low.starts_with("type /help")
        || low.starts_with("use /")
        || low.starts_with("cwd:")
        || low.starts_with("organization")
        || low == "tips"
}

fn extract_model_from_meta(meta_parts: &[String]) -> Option<String> {
    for part in meta_parts {
        let low = part.to_ascii_lowercase();
        if let Some(rest) = part
            .strip_prefix("model:")
            .or_else(|| part.strip_prefix("Model:"))
        {
            let m = rest.trim();
            if !m.is_empty() {
                return Some(m.to_owned());
            }
        }
        if low.contains("opus")
            || low.contains("sonnet")
            || low.contains("haiku")
            || low.contains("gpt-")
            || low.contains("o3")
            || low.contains("o4-")
            || low.contains("gemini")
            || low.contains("codex")
        {
            for seg in part.split('·') {
                let s = seg.trim();
                let sl = s.to_ascii_lowercase();
                if (sl.contains("opus")
                    || sl.contains("sonnet")
                    || sl.contains("haiku")
                    || sl.contains("gpt-")
                    || sl.contains("gemini"))
                    && !sl.starts_with("claude code")
                    && !sl.starts_with("openai codex")
                {
                    return Some(s.to_owned());
                }
            }
        }
    }
    None
}

fn push_unique_notice(notices: &mut Vec<String>, text: String) {
    let clean = text.trim();
    if clean.is_empty() || notices.iter().any(|n| n == clean) {
        return;
    }
    if notices.len() < 4 {
        notices.push(clean.to_owned());
    }
}

// ---------------------------------------------------------------------------
// 1) Claude Code Parser
// ---------------------------------------------------------------------------

mod claude {
    use super::*;

    fn is_status_bar_line(line: &str) -> bool {
        let low = line.to_ascii_lowercase();
        low.contains("shift+tab")
            || low.contains("for shortcuts")
            || low.contains("esc to interrupt")
            || low.contains("bypass permissions")
            || low.contains("accept edits on")
            || low.contains("auto mode on")
            || low.contains("plan mode on")
            || low.contains("← ") && low.contains("agent")
            || low.starts_with("▸▸ ")
            || low.starts_with("⏵⏵ ")
    }

    fn extract_status_notice(line: &str) -> Option<String> {
        let low = line.to_ascii_lowercase();
        let mut parts = Vec::new();
        if low.contains("auto mode on") {
            parts.push("auto mode".to_owned());
        } else if low.contains("plan mode on") {
            parts.push("plan mode".to_owned());
        } else if low.contains("accept edits on") {
            parts.push("accept edits".to_owned());
        }
        if let Some(idx) = line.find("← ") {
            let tail = line[idx + "← ".len()..].trim();
            let agent_part = tail
                .split('·')
                .next()
                .unwrap_or(tail)
                .split("  ")
                .next()
                .unwrap_or(tail)
                .split('?')
                .next()
                .unwrap_or(tail)
                .trim();
            if !agent_part.is_empty() && agent_part.len() <= 24 {
                parts.push(agent_part.to_owned());
            }
        }
        (!parts.is_empty()).then(|| parts.join(" · "))
    }

    fn is_system_notice_line(line: &str) -> bool {
        let low = line.to_ascii_lowercase();
        low.contains("weekly limit")
            || low.contains("session limit")
            || low.contains("update available")
            || low.contains("winget upgrade")
            || low.contains("anthropic.claudecode")
            || low.contains("npm update -g")
            || low.contains("claude update")
            || low.starts_with("tip:")
            || low.starts_with("tips:")
            || low.contains("new version available")
    }

    fn condense_system_notice(line: &str) -> Option<String> {
        let low = line.to_ascii_lowercase();
        if low.contains("weekly limit") || low.contains("session limit") {
            // Preserve percentage if present, keep concise
            if let Some(pct_pos) = line.find('%') {
                let start = line[..pct_pos]
                    .rfind(|c: char| !c.is_ascii_digit())
                    .map_or(0, |i| i + 1);
                let num = &line[start..pct_pos];
                if !num.is_empty() {
                    let kind = if low.contains("weekly") {
                        "Haftalık limit"
                    } else {
                        "Oturum limiti"
                    };
                    return Some(format!("{kind}: %{num}"));
                }
            }
            return Some("Kullanım limitine yaklaşıldı".into());
        }
        if low.contains("update available") || low.contains("new version available") {
            return Some("Claude Code güncellemesi mevcut".into());
        }
        if low.contains("winget upgrade") || low.contains("anthropic.claudecode") {
            return Some("Güncelleme: winget upgrade Anthropic.ClaudeCode".into());
        }
        None
    }

    fn looks_like_session_header_meta(line: &str) -> bool {
        let low = line.to_ascii_lowercase();
        low.starts_with("claude code v")
            || low.contains("claude max")
            || low.contains("claude pro")
            || low.contains("claude api")
            || (low.contains("opus") || low.contains("sonnet") || low.contains("haiku"))
                && (low.contains('·') || low.contains('/'))
            || (line.len() >= 3
                && line.as_bytes()[1] == b':'
                && (line.as_bytes()[2] == b'\\' || line.as_bytes()[2] == b'/'))
            || line.starts_with("~/")
            || line.starts_with("~\\")
            || line.starts_with("/Users/")
            || line.starts_with("/home/")
    }

    /// `/resume   Resume a previous conversation`: one entry of Claude's slash-command menu.
    fn is_slash_menu_entry(line: &str) -> bool {
        let t = line.trim_start();
        let Some(rest) = t.strip_prefix('/') else { return false };
        let name_len = rest
            .chars()
            .take_while(|c| c.is_alphanumeric() || matches!(c, ':' | '-' | '_'))
            .count();
        if name_len == 0 {
            return false;
        }
        let after: String = rest.chars().skip(name_len).collect();
        after.starts_with("  ") && !after.trim().is_empty()
    }

    /// While the slash menu is open Claude draws it BELOW the prompt box. Drop everything after the
    /// box's bottom rule so the menu never turns into chat text and the box is still recognised.
    fn without_slash_menu<'a>(lines: &'a [&'a str]) -> &'a [&'a str] {
        let Some(last_rule) = lines.iter().rposition(|l| is_horizontal_rule(l)) else {
            return lines;
        };
        if lines[last_rule + 1..].iter().any(|l| is_slash_menu_entry(l)) {
            &lines[..=last_rule]
        } else {
            lines
        }
    }

    /// Claude's live spinner line: `✻ Pondering…`, `· Befuddling… (12s · ↓ 4 tokens)`, `* Ruminating…`.
    fn is_spinner_line(cleaned: &str) -> bool {
        let mut chars = cleaned.chars();
        let Some(glyph) = chars.next() else { return false };
        if !matches!(glyph, '✻' | '✽' | '✶' | '✳' | '✢' | '·' | '*') {
            return false;
        }
        let rest: String = chars.collect();
        let Some(rest) = rest.strip_prefix(' ') else { return false };
        let word: String = rest.chars().take_while(|c| c.is_alphabetic()).collect();
        let after = &rest[word.len()..];
        word.chars().count() >= 3
            && word.chars().next().is_some_and(char::is_uppercase)
            && (after.starts_with('…') || after.starts_with("..."))
    }

    struct BottomChromeInfo {
        cut_from: usize,
        has_interrupt_bar: bool,
        has_idle_prompt: bool,
    }

    /// Detect trailing TUI composer + status bar line range `[cut_from..lines.len()]` so Claude's
    /// own input box is cleanly hidden (avoiding double input boxes and fake user bubbles).
    fn find_bottom_chrome_start(lines: &[&str], notices: &mut Vec<String>) -> BottomChromeInfo {
        let mut end = lines.len();
        // Skip trailing blank lines
        while end > 0 && lines[end - 1].trim().is_empty() {
            end -= 1;
        }
        if end == 0 {
            return BottomChromeInfo {
                cut_from: 0,
                has_interrupt_bar: false,
                has_idle_prompt: false,
            };
        }

        let mut cursor = end;
        let mut saw_status_or_rule = false;
        let mut has_interrupt_bar = false;

        // Peel bottom status bar lines & system upgrade tips below the composer
        while cursor > 0 {
            let clean = strip_tui_frame_decorations(lines[cursor - 1]);
            if clean.is_empty() {
                if is_horizontal_rule(lines[cursor - 1]) {
                    saw_status_or_rule = true;
                }
                cursor -= 1;
                continue;
            }
            if has_interrupt_hint(&clean) || contains_braille_spinner(lines[cursor - 1]) {
                has_interrupt_bar = true;
            }
            if is_status_bar_line(&clean) {
                if let Some(note) = extract_status_notice(&clean) {
                    push_unique_notice(notices, note);
                }
                saw_status_or_rule = true;
                cursor -= 1;
                continue;
            }
            if is_system_notice_line(&clean) {
                if let Some(note) = condense_system_notice(&clean) {
                    push_unique_notice(notices, note);
                }
                saw_status_or_rule = true;
                cursor -= 1;
                continue;
            }
            if is_horizontal_rule(lines[cursor - 1]) {
                saw_status_or_rule = true;
                cursor -= 1;
                continue;
            }
            break;
        }

        // Now check if the line(s) right above the bottom rule/status bar are Claude's own input prompt (`❯ ...`)
        let prompt_end = cursor;
        let mut saw_prompt_line = false;
        while cursor > 0 && prompt_end - cursor < 4 {
            let raw = lines[cursor - 1];
            let clean = strip_tui_frame_decorations(raw);
            if clean.is_empty() {
                cursor -= 1;
                continue;
            }
            if let Some(rest) = clean
                .strip_prefix('❯')
                .or_else(|| clean.strip_prefix('>'))
            {
                let body = rest.trim();
                if saw_status_or_rule || is_placeholder_suggestion(body) {
                    saw_prompt_line = true;
                    cursor -= 1;
                    continue;
                }
            }
            break;
        }

        let cut_from = if saw_prompt_line {
            // Also strip the top horizontal rule directly framing Claude's composer box
            while cursor > 0 {
                let raw = lines[cursor - 1];
                if raw.trim().is_empty() || is_horizontal_rule(raw) {
                    cursor -= 1;
                } else {
                    break;
                }
            }
            cursor
        } else if saw_status_or_rule {
            prompt_end
        } else {
            end
        };

        BottomChromeInfo {
            cut_from,
            has_interrupt_bar,
            has_idle_prompt: saw_prompt_line && !has_interrupt_bar,
        }
    }

    pub(super) fn parse(input: &str, expanded_tools: &HashSet<usize>) -> ParsedMinistur {
        let all_lines: Vec<&str> = input.lines().collect();
        let all_lines = without_slash_menu(&all_lines);
        let mut notices: Vec<String> = Vec::new();
        let bottom = find_bottom_chrome_start(all_lines, &mut notices);
        let active_lines = &all_lines[..bottom.cut_from];

        let mut meta_parts: Vec<String> = Vec::new();
        let mut blocks: Vec<MinisturBlock> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let mut diff_lines: Vec<(TermLineBg, String)> = Vec::new();
        let mut diff_file: Option<String> = None;
        let mut in_code_fence = false;
        let mut code_lang: Option<String> = None;
        let mut code_lines: Vec<String> = Vec::new();
        let mut tool_id_counter = 0usize;
        let mut in_tool_output = false;
        let mut seen_conversation = false;
        let mut has_live_working_signal = bottom.has_interrupt_bar;

        for (idx, raw) in active_lines.iter().enumerate() {
            if in_code_fence {
                let trimmed = raw.trim();
                if trimmed.starts_with("```") {
                    blocks.push(MinisturBlock::CodeBlock {
                        language: code_lang.take(),
                        lines: std::mem::take(&mut code_lines),
                    });
                    in_code_fence = false;
                } else {
                    code_lines.push((*raw).to_owned());
                }
                continue;
            }

            if raw.trim().is_empty() {
                in_tool_output = false;
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                if !pending.is_empty() && pending.last().is_some_and(|p| !p.is_empty()) {
                    pending.push(String::new());
                }
                continue;
            }

            if is_horizontal_rule(raw) {
                in_tool_output = false;
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                continue;
            }

            if is_pure_block_art(raw) {
                if contains_braille_spinner(raw) {
                    has_live_working_signal = true;
                }
                continue;
            }

            let cleaned = strip_tui_frame_decorations(raw);
            if cleaned.is_empty() {
                continue;
            }

            // Header banner metadata & startup boilerplate before conversation starts
            if !seen_conversation && idx < 18 {
                if looks_like_session_header_meta(&cleaned) {
                    if !meta_parts.contains(&cleaned) {
                        meta_parts.push(cleaned);
                    }
                    continue;
                }
                if is_startup_welcome_boilerplate(&cleaned) {
                    continue;
                }
            }

            // System/update/quota/status notices anywhere in TUI chrome -> quiet notice pill
            if is_status_bar_line(&cleaned) {
                if has_interrupt_hint(&cleaned) {
                    has_live_working_signal = true;
                }
                if let Some(note) = extract_status_notice(&cleaned) {
                    push_unique_notice(&mut notices, note);
                }
                continue;
            }
            if is_system_notice_line(&cleaned) {
                if let Some(note) = condense_system_notice(&cleaned) {
                    push_unique_notice(&mut notices, note);
                }
                continue;
            }

            // Fenced code block start
            if let Some(after_ticks) = cleaned.strip_prefix("```") {
                in_tool_output = false;
                seen_conversation = true;
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                in_code_fence = true;
                let lang = after_ticks.trim();
                code_lang = (!lang.is_empty()).then(|| lang.to_owned());
                code_lines.clear();
                continue;
            }

            // Tool output attachment (`⎿ ...` or indented continuation right after a `⏺` tool)
            if cleaned.starts_with('⎿')
                || (in_tool_output
                    && (raw.starts_with("  ") || raw.starts_with('\t'))
                    && !cleaned.starts_with('⏺')
                    && !cleaned.starts_with('●')
                    && !cleaned.starts_with('❯')
                    && !cleaned.starts_with('>')
                    && !cleaned.starts_with('+')
                    && !cleaned.starts_with('-'))
            {
                if attach_tool_detail(&mut blocks, &cleaned) {
                    continue;
                }
            } else {
                in_tool_output = false;
            }

            // Approval cards
            if cleaned.contains("Do you want to")
                || cleaned.starts_with("Allow ")
                || cleaned.contains("permission")
            {
                seen_conversation = true;
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::ApprovalCard {
                    command: cleaned,
                    description: "Claude onayınızı bekliyor".into(),
                    allow_btn: "İzin ver".into(),
                    always_btn: "Her zaman".into(),
                    deny_btn: "Reddet".into(),
                });
                continue;
            }

            // Thinking indicator — ignore completed past-tense summaries (`✻ Baked for 4s`)
            // and arbitrary prose containing "Thinking".
            let starts_with_star = cleaned.starts_with("✻ ")
                || cleaned.starts_with("✽ ")
                || cleaned.starts_with("✶ ")
                || cleaned.starts_with("✳ ")
                || is_spinner_line(&cleaned)
                || contains_braille_spinner(raw);
            let low_clean = cleaned.to_ascii_lowercase();
            let explicit_thinking_line = (low_clean.starts_with("thinking")
                || low_clean.starts_with("düşünüyor")
                || low_clean.starts_with("working…")
                || low_clean.starts_with("working..."))
                && cleaned.len() <= 80;
            if starts_with_star || explicit_thinking_line {
                if is_completed_turn_summary(&cleaned) {
                    continue;
                }
                seen_conversation = true;
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                let label = cleaned
                    .trim_start_matches(['✻', '✽', '✶', '✳', '✢', '·', '*', ' '])
                    .trim();
                let display = if label.is_empty()
                    || label.eq_ignore_ascii_case("thinking…")
                    || label.eq_ignore_ascii_case("thinking...")
                {
                    "Düşünüyor…".to_owned()
                } else {
                    format!("Düşünüyor… · {label}")
                };
                blocks.push(MinisturBlock::Thinking(display));
                continue;
            }

            // Tool calls (`⏺ Read/Search/Grep/Glob/Update/Edit/Write/Bash`)
            if let Some(body_raw) = cleaned.strip_prefix('⏺').or_else(|| cleaned.strip_prefix('●')) {
                let body = body_raw.trim();
                let parsed_tool = if let Some(t) = strip_tool_prefix(body, &["Read", "View"]) {
                    Some((ToolIconKind::FileRead, "Dosya okudu", t))
                } else if let Some(t) = strip_tool_prefix(body, &["Search", "Grep", "Glob", "Find"])
                {
                    Some((ToolIconKind::Search, "Aradı", t))
                } else if let Some(t) = strip_tool_prefix(body, &["Update", "Edit", "Write"]) {
                    diff_file = Some(t.clone());
                    Some((ToolIconKind::Edit, "Düzenledi", t))
                } else {
                    strip_tool_prefix(body, &["Bash", "Run", "Shell"])
                        .map(|t| (ToolIconKind::Search, "Komut", t))
                };

                if let Some((icon, verb, target)) = parsed_tool {
                    seen_conversation = true;
                    flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                    flush_paragraph(&mut blocks, &mut pending);
                    let id = tool_id_counter;
                    tool_id_counter += 1;
                    push_tool_row(
                        &mut blocks,
                        MinisturToolRow {
                            id,
                            icon,
                            verb: verb.into(),
                            target,
                            summary: String::new(),
                            detail: None,
                            expanded: expanded_tools.contains(&id),
                        },
                    );
                    in_tool_output = true;
                    continue;
                }
                // Ordinary assistant response starting with Claude's `⏺` bullet
                seen_conversation = true;
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                if !body.is_empty() {
                    pending.push(body.to_owned());
                }
                continue;
            }

            // Diff lines (`+ ...` / `- ...` / `@@ ...`)
            if (cleaned.starts_with('+') && !cleaned.starts_with("+++"))
                || (cleaned.starts_with('-') && !cleaned.starts_with("---") && cleaned.len() > 1)
                || cleaned.starts_with("@@ ")
            {
                seen_conversation = true;
                flush_paragraph(&mut blocks, &mut pending);
                let bg = if cleaned.starts_with('+') {
                    TermLineBg::DiffAdd
                } else if cleaned.starts_with('-') {
                    TermLineBg::DiffDel
                } else {
                    TermLineBg::None
                };
                diff_lines.push((bg, cleaned));
                continue;
            } else {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
            }

            // Real submitted user prompts (`❯ ...` or `> ...`, NEVER placeholder suggestions)
            if let Some(rest) = cleaned
                .strip_prefix('❯')
                .or_else(|| cleaned.strip_prefix('>'))
            {
                let prompt = rest.trim();
                if is_placeholder_suggestion(prompt) {
                    continue;
                }
                seen_conversation = true;
                flush_paragraph(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::UserBubble(prompt.to_owned()));
                continue;
            }

            seen_conversation = true;
            pending.push(cleaned);
        }

        // Handle unclosed fenced code block gracefully (streaming / half-screen stability)
        if in_code_fence && !code_lines.is_empty() {
            blocks.push(MinisturBlock::CodeBlock {
                language: code_lang.take(),
                lines: code_lines,
            });
        }
        flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
        flush_paragraph(&mut blocks, &mut pending);

        let has_real_messages = !blocks.is_empty();
        if !bottom.has_idle_prompt
            && matches!(blocks.last(), Some(MinisturBlock::Thinking(_)))
        {
            has_live_working_signal = true;
        }

        let parsed_model = extract_model_from_meta(&meta_parts);
        let session_meta = (!meta_parts.is_empty()).then(|| meta_parts.join(" · "));
        ParsedMinistur {
            data: MinisturData {
                zoom: 1.0,
                model_label: None,
                session_meta,
                notices,
                empty_state: None,
                blocks,
                placeholder: "Mesajınızı yazın…".into(),
                composer_text: None,
                composer_cursor: None,
                composer_selection: None,
                attachments: Vec::new(),
                quick_replies: Vec::new(),
                cancel_queued: false,
                chips: Vec::new(),
                send_label: "Gönder".into(),
                scroll_offset: 0.0,
                mascot_agent: None,
                mascot_mood: MascotMood::Idle,
            },
            inferred_mood: MascotMood::Idle,
            has_live_working_signal,
            has_idle_prompt: bottom.has_idle_prompt,
            has_real_messages,
            parsed_model,
        }
    }

    fn strip_tool_prefix(body: &str, prefixes: &[&str]) -> Option<String> {
        for &pref in prefixes {
            if let Some(rest) = body.strip_prefix(pref) {
                if rest.is_empty() {
                    return Some(pref.to_owned());
                }
                let first = rest.chars().next().unwrap_or(' ');
                if matches!(first, '(' | ' ' | ':') {
                    let clean = rest
                        .trim()
                        .trim_start_matches('(')
                        .trim_end_matches(')')
                        .trim();
                    return Some(if clean.is_empty() {
                        body.to_owned()
                    } else {
                        clean.to_owned()
                    });
                }
            }
        }
        None
    }
}

// ---------------------------------------------------------------------------
// 2) Codex Simple Terminal-Based Parser
// ---------------------------------------------------------------------------

mod codex {
    use super::*;

    fn is_codex_chrome(line: &str) -> bool {
        let low = line.to_ascii_lowercase();
        low.contains("shift+tab")
            || low.contains("for shortcuts")
            || low.contains("ctrl+c to")
            || low.contains("context left")
            || low.contains("openai codex") && low.contains("v0.")
    }

    pub(super) fn parse(input: &str, expanded_tools: &HashSet<usize>) -> ParsedMinistur {
        let mut meta_parts: Vec<String> = Vec::new();
        let mut notices: Vec<String> = Vec::new();
        let mut blocks: Vec<MinisturBlock> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let mut diff_lines: Vec<(TermLineBg, String)> = Vec::new();
        let mut diff_file: Option<String> = None;
        let mut in_code_fence = false;
        let mut code_lang: Option<String> = None;
        let mut code_lines: Vec<String> = Vec::new();
        let mut tool_id = 0usize;
        let mut has_live_working_signal = false;
        let mut trailing_empty_prompt = false;

        for (idx, raw) in input.lines().enumerate() {
            if in_code_fence {
                if raw.trim().starts_with("```") {
                    blocks.push(MinisturBlock::CodeBlock {
                        language: code_lang.take(),
                        lines: std::mem::take(&mut code_lines),
                    });
                    in_code_fence = false;
                } else {
                    code_lines.push(raw.to_owned());
                }
                continue;
            }
            if raw.trim().is_empty() {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                if !pending.is_empty() && pending.last().is_some_and(|p| !p.is_empty()) {
                    pending.push(String::new());
                }
                continue;
            }
            if is_horizontal_rule(raw) || is_pure_block_art(raw) {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                continue;
            }
            let cleaned = strip_tui_frame_decorations(raw);
            if cleaned.is_empty() {
                continue;
            }
            let low = cleaned.to_ascii_lowercase();
            if idx < 8
                && (low.contains("openai codex")
                    || low.starts_with("model:")
                    || low.starts_with("directory:"))
            {
                if !meta_parts.contains(&cleaned) {
                    meta_parts.push(cleaned);
                }
                continue;
            }
            if blocks.is_empty() && pending.is_empty() && idx < 12 && is_startup_welcome_boilerplate(&cleaned) {
                continue;
            }
            if is_codex_chrome(&cleaned) {
                if has_interrupt_hint(&cleaned) {
                    has_live_working_signal = true;
                }
                if low.contains("context left") {
                    push_unique_notice(&mut notices, cleaned);
                }
                continue;
            }
            if has_interrupt_hint(&cleaned) || contains_braille_spinner(raw) {
                has_live_working_signal = true;
            }
            if let Some(after) = cleaned.strip_prefix("```") {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                in_code_fence = true;
                let lang = after.trim();
                code_lang = (!lang.is_empty()).then(|| lang.to_owned());
                continue;
            }
            if low.contains("approve") || low.contains("do you want to") {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::ApprovalCard {
                    command: cleaned,
                    description: "Codex onayınızı bekliyor".into(),
                    allow_btn: "İzin ver".into(),
                    always_btn: "Her zaman".into(),
                    deny_btn: "Reddet".into(),
                });
                continue;
            }
            if low.starts_with("thinking") || low.starts_with("working") {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::Thinking(format!("Düşünüyor… · {cleaned}")));
                continue;
            }
            // Codex bullet tool summaries (`• Ran ...`, `• Edited ...`, `• Read ...`, `• Explored ...`)
            let bullet_body = cleaned
                .strip_prefix('•')
                .or_else(|| cleaned.strip_prefix('⏺'))
                .map(str::trim)
                .unwrap_or(&cleaned);
            if let Some((icon, verb, target)) = parse_simple_tool_line(bullet_body) {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                let id = tool_id;
                tool_id += 1;
                push_tool_row(
                    &mut blocks,
                    MinisturToolRow {
                        id,
                        icon,
                        verb: verb.into(),
                        target,
                        summary: String::new(),
                        detail: None,
                        expanded: expanded_tools.contains(&id),
                    },
                );
                continue;
            }
            if (cleaned.starts_with('+') && !cleaned.starts_with("+++"))
                || (cleaned.starts_with('-') && !cleaned.starts_with("---") && cleaned.len() > 1)
            {
                flush_paragraph(&mut blocks, &mut pending);
                let bg = if cleaned.starts_with('+') {
                    TermLineBg::DiffAdd
                } else {
                    TermLineBg::DiffDel
                };
                diff_lines.push((bg, cleaned));
                continue;
            } else {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
            }
            if let Some(rest) = cleaned
                .strip_prefix('›')
                .or_else(|| cleaned.strip_prefix('❯'))
                .or_else(|| cleaned.strip_prefix('>'))
            {
                let prompt = rest.trim();
                if is_placeholder_suggestion(prompt) {
                    trailing_empty_prompt = true;
                    continue;
                }
                trailing_empty_prompt = false;
                flush_paragraph(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::UserBubble(prompt.to_owned()));
                continue;
            }
            trailing_empty_prompt = false;
            pending.push(cleaned);
        }

        if in_code_fence && !code_lines.is_empty() {
            blocks.push(MinisturBlock::CodeBlock {
                language: code_lang.take(),
                lines: code_lines,
            });
        }
        flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
        flush_paragraph(&mut blocks, &mut pending);

        let has_real_messages = !blocks.is_empty();
        let has_idle_prompt = trailing_empty_prompt && !has_live_working_signal;
        if !has_idle_prompt && matches!(blocks.last(), Some(MinisturBlock::Thinking(_))) {
            has_live_working_signal = true;
        }

        let parsed_model = extract_model_from_meta(&meta_parts);
        ParsedMinistur {
            data: MinisturData {
                zoom: 1.0,
                model_label: None,
                session_meta: (!meta_parts.is_empty()).then(|| meta_parts.join(" · ")),
                notices,
                empty_state: None,
                blocks,
                placeholder: "Codex'e mesajınızı yazın…".into(),
                composer_text: None,
                composer_cursor: None,
                composer_selection: None,
                attachments: Vec::new(),
                quick_replies: Vec::new(),
                cancel_queued: false,
                chips: Vec::new(),
                send_label: "Gönder".into(),
                scroll_offset: 0.0,
                mascot_agent: None,
                mascot_mood: MascotMood::Idle,
            },
            inferred_mood: MascotMood::Idle,
            has_live_working_signal,
            has_idle_prompt,
            has_real_messages,
            parsed_model,
        }
    }
}

// ---------------------------------------------------------------------------
// 3) agy (Gemini) Simple Terminal-Based Parser
// ---------------------------------------------------------------------------

mod agy {
    use super::*;

    pub(super) fn parse(input: &str, expanded_tools: &HashSet<usize>) -> ParsedMinistur {
        let mut meta_parts: Vec<String> = Vec::new();
        let mut notices: Vec<String> = Vec::new();
        let mut blocks: Vec<MinisturBlock> = Vec::new();
        let mut pending: Vec<String> = Vec::new();
        let mut diff_lines: Vec<(TermLineBg, String)> = Vec::new();
        let mut diff_file: Option<String> = None;
        let mut in_code_fence = false;
        let mut code_lang: Option<String> = None;
        let mut code_lines: Vec<String> = Vec::new();
        let mut tool_id = 0usize;
        let mut has_live_working_signal = false;
        let mut trailing_empty_prompt = false;

        for (idx, raw) in input.lines().enumerate() {
            if in_code_fence {
                if raw.trim().starts_with("```") {
                    blocks.push(MinisturBlock::CodeBlock {
                        language: code_lang.take(),
                        lines: std::mem::take(&mut code_lines),
                    });
                    in_code_fence = false;
                } else {
                    code_lines.push(raw.to_owned());
                }
                continue;
            }
            if raw.trim().is_empty() {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                if !pending.is_empty() && pending.last().is_some_and(|p| !p.is_empty()) {
                    pending.push(String::new());
                }
                continue;
            }
            if is_horizontal_rule(raw) || is_pure_block_art(raw) {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                continue;
            }
            let cleaned = strip_tui_frame_decorations(raw);
            if cleaned.is_empty() {
                continue;
            }
            let low = cleaned.to_ascii_lowercase();
            if idx < 8
                && (low.starts_with("agy ") || low.starts_with("antigravity ") || low.starts_with("gemini "))
            {
                if !meta_parts.contains(&cleaned) {
                    meta_parts.push(cleaned);
                }
                continue;
            }
            if blocks.is_empty() && pending.is_empty() && idx < 12 && is_startup_welcome_boilerplate(&cleaned) {
                continue;
            }
            if low.contains("shift+tab") || low.contains("for shortcuts") || has_interrupt_hint(&cleaned) {
                if has_interrupt_hint(&cleaned) {
                    has_live_working_signal = true;
                }
                if low.contains("auto") {
                    push_unique_notice(&mut notices, cleaned);
                }
                continue;
            }
            if contains_braille_spinner(raw) {
                has_live_working_signal = true;
            }
            if let Some(after) = cleaned.strip_prefix("```") {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                in_code_fence = true;
                let lang = after.trim();
                code_lang = (!lang.is_empty()).then(|| lang.to_owned());
                continue;
            }
            if low.contains("do you want to") || low.contains("approve") || low.contains("permission") {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::ApprovalCard {
                    command: cleaned,
                    description: "agy onayınızı bekliyor".into(),
                    allow_btn: "İzin ver".into(),
                    always_btn: "Her zaman".into(),
                    deny_btn: "Reddet".into(),
                });
                continue;
            }
            if low.starts_with("thinking") || low.contains("düşünüyor") {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::Thinking("Düşünüyor…".into()));
                continue;
            }
            let bullet_body = cleaned
                .strip_prefix('•')
                .or_else(|| cleaned.strip_prefix('⏺'))
                .map(str::trim)
                .unwrap_or(&cleaned);
            if let Some((icon, verb, target)) = parse_simple_tool_line(bullet_body) {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
                flush_paragraph(&mut blocks, &mut pending);
                let id = tool_id;
                tool_id += 1;
                push_tool_row(
                    &mut blocks,
                    MinisturToolRow {
                        id,
                        icon,
                        verb: verb.into(),
                        target,
                        summary: String::new(),
                        detail: None,
                        expanded: expanded_tools.contains(&id),
                    },
                );
                continue;
            }
            if (cleaned.starts_with('+') && !cleaned.starts_with("+++"))
                || (cleaned.starts_with('-') && !cleaned.starts_with("---") && cleaned.len() > 1)
            {
                flush_paragraph(&mut blocks, &mut pending);
                let bg = if cleaned.starts_with('+') {
                    TermLineBg::DiffAdd
                } else {
                    TermLineBg::DiffDel
                };
                diff_lines.push((bg, cleaned));
                continue;
            } else {
                flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
            }
            if let Some(rest) = cleaned
                .strip_prefix('❯')
                .or_else(|| cleaned.strip_prefix('>'))
            {
                let prompt = rest.trim();
                if is_placeholder_suggestion(prompt) {
                    trailing_empty_prompt = true;
                    continue;
                }
                trailing_empty_prompt = false;
                flush_paragraph(&mut blocks, &mut pending);
                blocks.push(MinisturBlock::UserBubble(prompt.to_owned()));
                continue;
            }
            trailing_empty_prompt = false;
            pending.push(cleaned);
        }

        if in_code_fence && !code_lines.is_empty() {
            blocks.push(MinisturBlock::CodeBlock {
                language: code_lang.take(),
                lines: code_lines,
            });
        }
        flush_diff(&mut blocks, &mut diff_lines, &mut diff_file);
        flush_paragraph(&mut blocks, &mut pending);

        let has_real_messages = !blocks.is_empty();
        let has_idle_prompt = trailing_empty_prompt && !has_live_working_signal;
        if !has_idle_prompt && matches!(blocks.last(), Some(MinisturBlock::Thinking(_))) {
            has_live_working_signal = true;
        }

        let parsed_model = extract_model_from_meta(&meta_parts);
        ParsedMinistur {
            data: MinisturData {
                zoom: 1.0,
                model_label: None,
                session_meta: (!meta_parts.is_empty()).then(|| meta_parts.join(" · ")),
                notices,
                empty_state: None,
                blocks,
                placeholder: "agy'ye mesajınızı yazın…".into(),
                composer_text: None,
                composer_cursor: None,
                composer_selection: None,
                attachments: Vec::new(),
                quick_replies: Vec::new(),
                cancel_queued: false,
                chips: Vec::new(),
                send_label: "Gönder".into(),
                scroll_offset: 0.0,
                mascot_agent: None,
                mascot_mood: MascotMood::Idle,
            },
            inferred_mood: MascotMood::Idle,
            has_live_working_signal,
            has_idle_prompt,
            has_real_messages,
            parsed_model,
        }
    }
}

fn parse_simple_tool_line(body: &str) -> Option<(ToolIconKind, &'static str, String)> {
    for (prefixes, icon, verb) in [
        (&["Read ", "Read(", "Viewed "][..], ToolIconKind::FileRead, "Dosya okudu"),
        (
            &["Search ", "Grep ", "Explored ", "Glob "][..],
            ToolIconKind::Search,
            "Aradı",
        ),
        (
            &["Edit ", "Edited ", "Updated ", "Write "][..],
            ToolIconKind::Edit,
            "Düzenledi",
        ),
        (
            &["Ran ", "Run ", "Bash ", "Bash("][..],
            ToolIconKind::Search,
            "Komut",
        ),
    ] {
        for &pref in prefixes {
            if let Some(rest) = body.strip_prefix(pref) {
                let target = rest.trim().trim_end_matches(')').trim();
                if !target.is_empty() {
                    return Some((icon, verb, target.to_owned()));
                }
            }
        }
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Synthetic fixture reproducing every formatting pattern from a real Claude Code TUI capture
    /// (pixel banner, model/plan/dir lines, weekly limit + winget update notice, glued horizontal
    /// rules, real prompt + tool + code + diff, bottom composer `Try "..."` suggestion, and
    /// `auto mode on (shift+tab to cycle) · ← 1 agent` status line).
    const SYNTHETIC_REAL_CLAUDE_TUI: &str = "\
 ▐▛███▜▌   Claude Code v2.1.318
▝▜█████▛▘  Opus 4.6 · Claude Max
  ▘▘ ▝▝    C:\\projeler\\synthetic-app

You've used 93% of your weekly limit · resets Thu 14:00
Update available · run winget upgrade Anthropic.ClaudeCode────────────────────────
────────────────────────────────────────────────────────────────────────────────

❯ summarize the process cache bug and patch it
✻ Thinking…
⏺ Read(src/cache.rs)
  ⎿ 142 lines read from src/cache.rs
  ⎿ fn refresh_cache() -> bool
⏺ Search(\"tasklist\" in src/)
  ⎿ 2 matches in src/cache.rs

⏺ Found the cause: `refresh_cache()` was spawning a subprocess every tick.

```rust
pub fn should_refresh(hash: u64, prev: u64) -> bool {
    hash != prev
}
```

⏺ Update(src/cache.rs)
- let changed = spawn_list();
+ let changed = hash != prev_hash;

────────────────────────────────────────────────────────────────────────────────
❯ Try \"create a util logging.py that formats structured logs\"
────────────────────────────────────────────────────────────────────────────────
  auto mode on (shift+tab to cycle) · ← 1 agent                 ? for shortcuts
";

    #[test]
    fn claude_parser_hides_the_slash_menu_and_shows_the_live_spinner_as_thinking() {
        let rule = "─".repeat(80);
        let menu = format!(
            " ▐▛███▜▌   Claude Code v2.1.318\n▝▜█████▛▘  Sonnet 5.5 · Claude Pro\n  ▘▘ ▝▝    ~\\proj\n\n{rule}\n> /re\n{rule}\n  /resume                       Resume a previous conversation\n  /vercel:workflow              (vercel) Vercel Workflow SDK expert guidance. Use when building\n                                durable workflows and agents\n  /clear                        Start a new session\n"
        );
        let p = parse_for_agent(ProcessAgent::Claude, &menu, &HashSet::new());
        let text = format!("{:?}", p.data.blocks);
        for leaked in ["resume", "vercel", "/clear", "durable"] {
            assert!(!text.contains(leaked), "slash menu leaked `{leaked}`: {text}");
        }
        assert!(p.data.blocks.iter().all(|b| !matches!(b, MinisturBlock::UserBubble(_))), "{text}");

        let working = format!(
            " ▐▛███▜▌   Claude Code v2.1.318\n  ▘▘ ▝▝    ~\\proj\n\n> Reply with ok\n\n● ok\n\n· Befuddling… (2/3 · 1s · ↓ 4 tokens)\n\n{rule}\n> \n{rule}\n  auto mode on (shift+tab to cycle)\n"
        );
        let p = parse_for_agent(ProcessAgent::Claude, &working, &HashSet::new());
        let dump = format!("{:?}", p.data.blocks);
        assert!(!dump.contains('●') && !dump.contains("~\\\\proj"), "{dump}");
        assert!(matches!(p.data.blocks.last(), Some(MinisturBlock::Thinking(t)) if t.contains("Befuddling")), "{dump}");
        assert!(matches!(&p.data.blocks[1], MinisturBlock::Paragraph(s) if s[0].text == "ok"), "{dump}");
    }

    #[test]
    fn claude_parser_strips_tui_chrome_banner_rules_placeholder_and_status_line() {
        let src = StaticSnapshotSource {
            agent: ProcessAgent::Claude,
            raw_text: SYNTHETIC_REAL_CLAUDE_TUI.into(),
        };
        let parsed = parse_from_source(&src, &HashSet::new());
        let data = &parsed.data;

        // 1. Quiet session metadata strip extracted from banner (no pixel-art blocks!)
        let meta = data.session_meta.as_deref().expect("session_meta extracted");
        assert!(meta.contains("Claude Code v2.1.318"), "meta={meta}");
        assert!(meta.contains("Opus 4.6"), "meta={meta}");
        assert!(meta.contains(r"C:\projeler\synthetic-app"), "meta={meta}");
        assert!(!meta.contains('█') && !meta.contains('▛'), "pixel art leaked into meta: {meta}");

        // 2. Notices condensed cleanly into pills (limit, update, auto mode · 1 agent)
        assert!(
            data.notices.iter().any(|n| n.contains("93")),
            "expected weekly limit pill, got {:?}",
            data.notices
        );
        assert!(
            data.notices.iter().any(|n| n.contains("auto mode") && n.contains("1 agent")),
            "expected auto mode + 1 agent pill, got {:?}",
            data.notices
        );

        // 3. ONLY real submitted prompt becomes UserBubble (NOT `Try "create a util..."`!)
        let user_bubbles: Vec<&str> = data
            .blocks
            .iter()
            .filter_map(|b| match b {
                MinisturBlock::UserBubble(t) => Some(t.as_str()),
                _ => None,
            })
            .collect();
        assert_eq!(
            user_bubbles,
            vec!["summarize the process cache bug and patch it"],
            "placeholder suggestion must NEVER appear as a UserBubble"
        );

        // 4. No pixel-logo rectangles, horizontal rules, or raw status bar text in stream blocks
        let dump = format!("{:?}", data.blocks);
        for forbidden in [
            "▐▛███▜▌",
            "────",
            "Try \"create a util",
            "shift+tab to cycle",
            "? for shortcuts",
            "Anthropic.ClaudeCode",
        ] {
            assert!(
                !dump.contains(forbidden),
                "TUI chrome `{forbidden}` leaked into stream blocks: {dump}"
            );
        }

        // 5. Structured blocks parsed cleanly: Thinking, ToolGroup (with detail), Paragraph, CodeBlock, EditWithDiff
        assert!(data.blocks.iter().any(|b| matches!(b, MinisturBlock::Thinking(_))));
        assert!(data.blocks.iter().any(|b| matches!(
            b,
            MinisturBlock::ToolGroup(rows)
                if rows.len() == 2 && rows[0].detail.as_deref().is_some_and(|d| d.contains("refresh_cache"))
        )));
        assert!(data.blocks.iter().any(|b| matches!(
            b,
            MinisturBlock::CodeBlock { language: Some(lang), lines } if lang == "rust" && !lines.is_empty()
        )));
        assert!(data.blocks.iter().any(|b| matches!(
            b,
            MinisturBlock::EditWithDiff { added: 1, removed: 1, .. }
        )));
    }

    #[test]
    fn parses_synthetic_claude_output_without_dropping_unknown_text() {
        let data = parse_terminal(
            "> synthetic request\n⏺ Read src/example.rs\n- old line\n+ new line\nordinary response\n",
        );
        assert!(matches!(data.blocks[0], MinisturBlock::UserBubble(_)));
        assert!(matches!(data.blocks[1], MinisturBlock::ToolGroup(_)));
        assert!(
            data.blocks
                .iter()
                .any(|b| matches!(b, MinisturBlock::EditWithDiff { added: 1, removed: 1, .. }))
        );
        assert!(data.blocks.iter().any(|b| matches!(
            b,
            MinisturBlock::Paragraph(s) if s.iter().any(|p| p.text.contains("ordinary response"))
        )));
    }

    #[test]
    fn parses_approval_and_thinking_and_infers_mascot_mood() {
        let parsed = parse_for_agent(
            ProcessAgent::Claude,
            "Thinking…\nDo you want to proceed?\n",
            &HashSet::new(),
        );
        assert!(
            parsed
                .data
                .blocks
                .iter()
                .any(|b| matches!(b, MinisturBlock::Thinking(_)))
        );
        assert!(
            parsed
                .data
                .blocks
                .iter()
                .any(|b| matches!(b, MinisturBlock::ApprovalCard { .. }))
        );
        assert_eq!(parsed.inferred_mood, MascotMood::WaitingApproval);
    }

    #[test]
    fn codex_and_agy_parsers_handle_prompts_tools_and_fallback_plain_text() {
        let codex_snap = "\
OpenAI Codex v0.18.0
────────────────────────
› write unit tests for parser
• Ran cargo test -p ade-app
All 12 tests passed cleanly.
────────────────────────
›
";
        let codex = parse_for_agent(ProcessAgent::Codex, codex_snap, &HashSet::new());
        assert!(codex.data.session_meta.as_deref().is_some_and(|m| m.contains("Codex")));
        assert!(codex.data.blocks.iter().any(|b| matches!(b, MinisturBlock::UserBubble(t) if t.contains("write unit tests"))));
        assert!(codex.data.blocks.iter().any(|b| matches!(b, MinisturBlock::ToolGroup(_))));
        assert!(codex.data.blocks.iter().any(|b| matches!(b, MinisturBlock::Paragraph(s) if s.iter().any(|p| p.text.contains("12 tests passed")))));

        let agy_snap = "agy v1.2\n❯ inspect layout\nRead crates/ade-ui/src/layout.rs\nLayout looks clean.\n";
        let agy = parse_for_agent(ProcessAgent::Agy, agy_snap, &HashSet::new());
        assert!(agy.data.blocks.iter().any(|b| matches!(b, MinisturBlock::UserBubble(t) if t.contains("inspect layout"))));
        assert!(agy.data.blocks.iter().any(|b| matches!(b, MinisturBlock::ToolGroup(_))));
        assert!(agy.data.blocks.iter().any(|b| matches!(b, MinisturBlock::Paragraph(s) if s.iter().any(|p| p.text.contains("Layout looks clean")))));
    }

    #[test]
    fn long_and_incomplete_terminal_text_is_lossless() {
        let long = format!("{}tail", "x".repeat(20_000));
        let data = parse_terminal(&format!("{long}\npartial\n```rust\nlet half = 1;"));
        let joined = format!("{:?}", data.blocks);
        assert!(joined.contains("tail"));
        assert!(joined.contains("partial"));
        assert!(joined.contains("let half = 1;"));
    }

    #[test]
    fn completed_turn_summary_and_idle_prompt_do_not_trigger_stale_thinking() {
        let done_screen = "\
❯ explain the fix
✻ Baked for 4s
✽ Worked for 1m 12s
⏺ I was Thinking about the architecture and fixed the parser cleanly.
────────────────────────────────────────
❯ Try \"write tests\"
────────────────────────────────────────
  auto mode on (shift+tab to cycle)                 ? for shortcuts
";
        let parsed = parse_for_agent(ProcessAgent::Claude, done_screen, &HashSet::new());
        assert!(
            !parsed.has_live_working_signal,
            "finished turn with idle prompt must not report live working signal"
        );
        assert!(parsed.has_idle_prompt, "idle prompt should be detected");
        assert!(
            !parsed
                .data
                .blocks
                .iter()
                .any(|b| matches!(b, MinisturBlock::Thinking(_))),
            "completed summaries and prose containing 'Thinking' must not emit Thinking blocks: {:?}",
            parsed.data.blocks
        );
        assert_eq!(parsed.inferred_mood, MascotMood::Idle);
    }

    #[test]
    fn reconcile_activity_strips_stale_thinking_and_demotes_mood_when_idle() {
        let active_screen = "\
❯ check build
✻ Thinking…
⏺ Read(src/main.rs)
✻ Thinking…
  esc to interrupt
";
        let mut parsed = parse_for_agent(ProcessAgent::Claude, active_screen, &HashSet::new());
        assert!(parsed.has_live_working_signal);
        assert!(!parsed.has_idle_prompt);

        // Live working: keeps only a single latest Thinking block (no historical duplicates)
        let mut live = parsed.clone();
        reconcile_activity(&mut live, true);
        let thinking_count = live
            .data
            .blocks
            .iter()
            .filter(|b| matches!(b, MinisturBlock::Thinking(_)))
            .count();
        assert_eq!(thinking_count, 1);
        assert_eq!(live.inferred_mood, MascotMood::Thinking);

        // Stale / timed out: removes Thinking blocks and settles mascot mood to Idle
        reconcile_activity(&mut parsed, false);
        assert!(
            !parsed
                .data
                .blocks
                .iter()
                .any(|b| matches!(b, MinisturBlock::Thinking(_)))
        );
        assert_eq!(parsed.inferred_mood, MascotMood::Idle);
        assert_eq!(parsed.data.mascot_mood, MascotMood::Idle);
    }

    #[test]
    fn empty_session_strips_raw_banner_and_startup_tips_leaving_clean_welcome() {
        let startup_screen = "\
 ▐▛███▜▌   Claude Code v2.1.318
▝▜█████▛▘  Opus 4.6 · Claude Max
  ▘▘ ▝▝    C:\\projeler\\miny
Welcome back!
Tips for getting started:
Run /init to create a CLAUDE.md file
────────────────────────────────────────
❯ Try \"refactor this module\"
────────────────────────────────────────
  auto mode on (shift+tab to cycle) · ← 1 agent                 ? for shortcuts
";
        let parsed = parse_for_agent(ProcessAgent::Claude, startup_screen, &HashSet::new());
        assert!(
            !parsed.has_real_messages,
            "fresh startup screen with no user/assistant messages must report has_real_messages=false"
        );
        assert!(
            parsed.data.blocks.is_empty(),
            "empty session must not leak raw terminal header or fallback prose into blocks: {:?}",
            parsed.data.blocks
        );
        assert_eq!(parsed.parsed_model.as_deref(), Some("Opus 4.6"));
    }
}
