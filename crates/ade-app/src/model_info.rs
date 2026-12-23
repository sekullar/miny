//! The model (and reasoning effort) a session is running, read from what its TUI prints.
//!
//! Claude Code prints e.g. `Opus 4.6 (1M context) with high effort · Claude Max`, Codex prints
//! `model: gpt-6-luna high   /model to change` and a status line `gpt-6-luna high · 98% left`, and
//! Antigravity names its Gemini model (optionally with a variant such as `(High)`). The scan is
//! deliberately conservative: only short, status-looking lines count, so a model name mentioned
//! in conversation text never becomes the label. The newest match wins (a `/model` switch).

use ade_sessions::AgentKind as ProcessAgent;

const EFFORTS: [&str; 6] = ["minimal", "low", "medium", "high", "xhigh", "max"];
/// Longest line considered to be status chrome rather than conversation text.
const MAX_LINE_CHARS: usize = 120;

fn is_effort(word: &str) -> bool {
    let w = word.trim_matches(|c: char| !c.is_alphanumeric()).to_ascii_lowercase();
    EFFORTS.contains(&w.as_str())
}

fn clean(word: &str) -> &str {
    word.trim_matches(|c: char| matches!(c, '│' | '|' | '·' | '(' | ')' | ',' | ';' | ':' | '[' | ']'))
}

fn looks_like_version(word: &str) -> bool {
    let w = clean(word);
    !w.is_empty() && w.chars().all(|c| c.is_ascii_digit() || c == '.') && w.chars().any(|c| c.is_ascii_digit())
}

fn capitalize(word: &str) -> String {
    let mut chars = word.chars();
    match chars.next() {
        Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_ascii_lowercase(),
        None => String::new(),
    }
}

/// Claude-style names: `Opus 4.6`, `Sonnet 4.5`, `Haiku`.
fn claude_family(words: &[&str]) -> Option<(String, usize)> {
    for (i, w) in words.iter().enumerate() {
        let lw = clean(w).to_ascii_lowercase();
        if matches!(lw.as_str(), "opus" | "sonnet" | "haiku") {
            let mut name = capitalize(&lw);
            let mut end = i + 1;
            if let Some(v) = words.get(i + 1).filter(|v| looks_like_version(v)) {
                name.push(' ');
                name.push_str(clean(v));
                end = i + 2;
            }
            return Some((name, end));
        }
    }
    None
}

/// Effort printed as `<level> effort` or as the word right after the model name.
fn effort_after(words: &[&str], from: usize) -> Option<String> {
    for (i, w) in words.iter().enumerate() {
        if clean(w).eq_ignore_ascii_case("effort") && i > 0 && is_effort(words[i - 1]) {
            return Some(clean(words[i - 1]).to_ascii_lowercase());
        }
    }
    words
        .get(from)
        .filter(|w| is_effort(w))
        .map(|w| clean(w).to_ascii_lowercase())
}

fn scan_line(line: &str) -> Option<(String, Option<String>)> {
    let trimmed = line.trim();
    if trimmed.is_empty() || trimmed.chars().count() > MAX_LINE_CHARS {
        return None;
    }
    let low = trimmed.to_ascii_lowercase();
    let words: Vec<&str> = trimmed.split_whitespace().collect();

    // Claude Code header / status: needs a status-looking marker next to the family name.
    let claude_marker = low.contains("effort")
        || low.contains("context)")
        || low.contains("claude max")
        || low.contains("claude pro")
        || low.contains("claude team")
        || low.contains("api usage")
        || low.contains("claude code")
        || low.contains("/model")
        || low.contains("model:");
    if claude_marker && let Some((name, end)) = claude_family(&words) {
        return Some((name, effort_after(&words, end)));
    }

    // Codex: `model: gpt-… high` or a status line `gpt-… high · 98% left`.
    let codex_marker = low.contains("model:") || low.contains("/model") || low.contains("% left") || low.contains(" · ");
    if codex_marker {
        for (i, w) in words.iter().enumerate() {
            let lw = clean(w).to_ascii_lowercase();
            let is_model = lw.starts_with("gpt-")
                || lw.starts_with("codex-")
                || lw == "o3"
                || lw.starts_with("o3-")
                || lw.starts_with("o4-");
            if is_model {
                return Some((clean(w).to_owned(), effort_after(&words, i + 1)));
            }
        }
    }

    // Antigravity: a Gemini model name with an optional `(High)` style variant.
    if low.contains("gemini") && (codex_marker || low.contains("model") || low.contains('│') || low.contains('(')) {
        let start = words.iter().position(|w| clean(w).eq_ignore_ascii_case("gemini"))?;
        let mut name = String::from("Gemini");
        let mut end = start + 1;
        let mut effort = None;
        while let Some(w) = words.get(end) {
            let c = clean(w);
            if c.is_empty() {
                break;
            }
            if w.starts_with('(') {
                if is_effort(c) {
                    effort = Some(c.to_ascii_lowercase());
                }
                end += 1;
                break;
            }
            let cl = c.to_ascii_lowercase();
            if looks_like_version(w) || matches!(cl.as_str(), "pro" | "flash" | "ultra" | "lite" | "nano" | "preview") {
                name.push(' ');
                name.push_str(&if looks_like_version(w) { c.to_owned() } else { capitalize(&cl) });
                end += 1;
            } else {
                break;
            }
        }
        if effort.is_none() {
            effort = effort_after(&words, end);
        }
        return Some((name, effort));
    }
    None
}

/// Claude Code prints the effort on its own header line: `◐ medium · /effort`.
fn effort_line(screen_text: &str) -> Option<String> {
    screen_text.lines().rev().find_map(|line| {
        let t = line.trim();
        if t.chars().count() > 40 || !t.to_ascii_lowercase().contains("/effort") {
            return None;
        }
        t.split_whitespace().find(|w| is_effort(w)).map(|w| clean(w).to_ascii_lowercase())
    })
}

/// `Opus 4.6 · high` for the composer and the phone; `None` when the screen shows nothing usable.
pub fn model_effort_label(agent: ProcessAgent, screen_text: &str) -> Option<String> {
    if agent == ProcessAgent::Shell {
        return None;
    }
    let (model, mut effort) = screen_text.lines().rev().find_map(scan_line)?;
    if effort.is_none() {
        effort = effort_line(screen_text);
    }
    Some(match effort {
        Some(e) => format!("{model} · {e}"),
        None => model,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn label(agent: ProcessAgent, text: &str) -> Option<String> {
        model_effort_label(agent, text)
    }

    #[test]
    fn claude_header_with_and_without_effort() {
        let with = "╭──╮\n│ Opus 4.6 (1M context) with high effort · Claude Max │\n╰──╯\n> ";
        assert_eq!(label(ProcessAgent::Claude, with).as_deref(), Some("Opus 4.6 · high"));
        let without = "Sonnet 4.5 · Claude Pro\n> hi";
        assert_eq!(label(ProcessAgent::Claude, without).as_deref(), Some("Sonnet 4.5"));
    }

    #[test]
    fn claude_effort_on_its_own_header_line() {
        let real = "▐▛███▛█   Claude Code v2.1.354\n▝▜██████▀  Opus 5.6 · Claude Pro\n ▝▝   ▝▝   ~\\proj\n        /snow to turn off\n          ◐ medium · /effort\n────\n❯ ";
        assert_eq!(label(ProcessAgent::Claude, real).as_deref(), Some("Opus 5.6 · medium"));
    }

    #[test]
    fn codex_header_and_status_line() {
        let header = "│ model:     gpt-6-luna high   /model to change │\n› ";
        assert_eq!(label(ProcessAgent::Codex, header).as_deref(), Some("gpt-6-luna · high"));
        let status = "› \n  gpt-6-luna xhigh · 98% left · ~/proj";
        assert_eq!(label(ProcessAgent::Codex, status).as_deref(), Some("gpt-6-luna · xhigh"));
    }

    #[test]
    fn newest_line_wins_and_agy_gemini_variants_are_read() {
        let text = "model: gpt-5 low   /model to change\nlots of output\n  gpt-6-luna high · 90% left";
        assert_eq!(label(ProcessAgent::Codex, text).as_deref(), Some("gpt-6-luna · high"));
        let agy = "│ Model: Gemini 3.1 Pro (High) │\n❯ ";
        assert_eq!(label(ProcessAgent::Agy, agy).as_deref(), Some("Gemini 3.1 Pro · high"));
    }

    #[test]
    fn conversation_text_and_shells_never_produce_a_label() {
        let chatter = "I think Opus 4.6 would be a good fit for this refactor, so let's use it here for the whole job today.";
        assert_eq!(label(ProcessAgent::Claude, chatter), None);
        assert_eq!(label(ProcessAgent::Shell, "model: gpt-5 high /model"), None);
        assert_eq!(label(ProcessAgent::Codex, ""), None);
    }
}
