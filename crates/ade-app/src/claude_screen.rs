//! Reads what the Claude Code TUI currently shows (from the terminal grid text) and extracts the
//! parts Ministür needs to feel integrated: interactive overlays (`/resume`, `/model`, ...), the
//! live "working" line (verb, elapsed time, tokens), the finished-turn summary and the mode footer.
//!
//! Everything is derived from lines captured on a real Claude Code 2.1 screen; nothing is stored.

/// The live spinner line, e.g. `· Befuddling… (Design deep pass… 2/3 · 1s · ↓ 4 tokens)`.
#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct WorkingLine {
    /// The playful verb Claude shows ("Ruminating").
    pub verb: String,
    /// Elapsed time as shown ("1s", "1m 12s").
    pub elapsed: Option<String>,
    /// Token counter as shown ("4", "1.2k"), without arrow or unit.
    pub tokens: Option<String>,
    /// Any other detail Claude prints ("Design deep pass… 2/3", "thinking").
    pub detail: Option<String>,
}

impl WorkingLine {
    /// Compact Turkish label used by the Ministür "working" row (`main · detail`).
    pub fn label(&self) -> String {
        let mut parts: Vec<String> = Vec::new();
        if let Some(e) = &self.elapsed {
            parts.push(turkish_duration(e));
        }
        if let Some(t) = &self.tokens {
            parts.push(format!("↓ {t} token"));
        }
        if let Some(d) = &self.detail {
            parts.push(d.clone());
        }
        if parts.is_empty() {
            format!("{}…", self.verb)
        } else {
            format!("{}… · {}", self.verb, parts.join(" · "))
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Default)]
pub struct ClaudeScreen {
    /// An interactive full-screen/list UI is open (`/resume`, `/model`, `/config`, ...).
    pub overlay: bool,
    /// Live working line (only while a turn is running).
    pub working: Option<WorkingLine>,
    /// Finished-turn summary ("Cooked for 2s") converted to Turkish ("2 sn sürdü").
    pub finished: Option<String>,
    /// Permission / edit mode from the footer ("auto mode on", "plan mode on", ...).
    pub mode: Option<String>,
}

const SPINNERS: [char; 8] = ['*', '✽', '✶', '·', '✻', '✢', '✳', '✺'];

const OVERLAY_HINTS: [&str; 8] = [
    "esc to cancel",
    "esc to exit",
    "esc to close",
    "esc to go back",
    "enter to select",
    "enter to confirm",
    "type to search",
    "to navigate",
];

pub fn analyze(raw: &str) -> ClaudeScreen {
    let lines: Vec<&str> = raw.lines().map(str::trim_end).collect();
    let tail: Vec<&str> = lines
        .iter()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(14)
        .copied()
        .collect(); // newest first

    let mut screen = ClaudeScreen::default();

    // Mode footer: "⏵⏵ auto mode on (shift+tab to cycle) · ← 1 agent   Update available! ..."
    for line in &tail {
        if let Some(pos) = line.find("(shift+tab to cycle)") {
            let head = line[..pos].trim().trim_start_matches('⏵').trim();
            if !head.is_empty() {
                screen.mode = Some(head.to_owned());
            }
            break;
        }
    }

    let low_tail: Vec<String> = tail.iter().map(|l| l.to_ascii_lowercase()).collect();
    let approval = low_tail.iter().any(|l| {
        l.contains("do you want to") || l.contains("would you like to proceed")
    });
    let hint = low_tail
        .iter()
        .take(10)
        .any(|l| OVERLAY_HINTS.iter().any(|h| l.contains(h)));
    screen.overlay = hint && !approval;

    if screen.overlay {
        return screen;
    }

    // Live working line / finished summary: the last meaningful line before the prompt box.
    // The /buddy pet and update notices draw right-aligned text between the spinner and the
    // prompt box, so look a little deeper and ignore anything pushed to the right edge.
    let scan: Vec<&str> = lines
        .iter()
        .rev()
        .filter(|l| !l.trim().is_empty())
        .take(24)
        .copied()
        .collect();
    for full in &scan {
        if is_right_aligned_decoration(full) {
            continue;
        }
        let line = left_column(full);
        // Walking from the bottom: skip the prompt box and footer, then inspect one content line.
        if is_prompt_chrome(line) {
            continue;
        }
        // Claude prints tips and the todo checklist *under* the spinner line; they come and go,
        // so look through them instead of losing the spinner every time one shows up.
        if is_spinner_companion(line) {
            continue;
        }
        if let Some(w) = parse_working_line(line) {
            screen.working = Some(w);
        } else if let Some(done) = parse_finished_line(line) {
            screen.finished = Some(done);
        }
        break;
    }
    screen
}

/// Text Claude pins to the right edge (pet speech bubbles, pet art, update notices).
fn is_right_aligned_decoration(line: &str) -> bool {
    line.len() - line.trim_start().len() >= 30
}

/// The left-hand column of a line: drops a pet drawn after a wide gap on the same row.
fn left_column(line: &str) -> &str {
    line.trim_start().split("   ").next().unwrap_or(line)
}

/// Rules, the `❯` / `>` prompt line, the mode footer and similar bottom chrome.
fn is_prompt_chrome(line: &str) -> bool {
    let t = line.trim();
    if t.is_empty() {
        return true;
    }
    if t.chars().all(|c| matches!(c, '─' | '━' | '═' | '-' | '╭' | '╮' | '╰' | '╯' | '│')) {
        return true;
    }
    let low = t.to_ascii_lowercase();
    t.starts_with('❯')
        || t.starts_with("> ")
        || t == ">"
        || t.starts_with('⏵')
        || low.contains("shift+tab")
        || low.contains("? for shortcuts")
        || low.contains("esc to interrupt")
        || low.contains("ctrl+t")
}

/// Lines Claude draws below the spinner: `⎿  Tip: …` and the todo checklist.
fn is_spinner_companion(line: &str) -> bool {
    let t = line.trim_start();
    t.starts_with('⎿')
        || t.starts_with("L ") && t.to_ascii_lowercase().contains("tip")
        || t.starts_with(['☐', '☒', '☑', '✔', '◼', '◻'])
}

/// `…` or three dots.
fn find_ellipsis(rest: &str) -> Option<(usize, usize)> {
    match (rest.find('…'), rest.find("...")) {
        (Some(a), Some(b)) if b < a => Some((b, 3)),
        (Some(a), _) => Some((a, '…'.len_utf8())),
        (None, Some(b)) => Some((b, 3)),
        (None, None) => None,
    }
}

fn parse_working_line(line: &str) -> Option<WorkingLine> {
    let t = line.trim();
    let first = t.chars().next()?;
    if !SPINNERS.contains(&first) {
        return None;
    }
    let rest = t[first.len_utf8()..].trim_start();
    if rest.len() == t.len() - first.len_utf8() {
        return None; // the spinner glyph must be followed by a space
    }
    let (ell, ell_len) = find_ellipsis(rest)?;
    let verb = rest[..ell].trim();
    let mut words = verb.split_whitespace();
    let first_word = words.next()?;
    if verb.chars().count() > 32
        || !first_word.chars().next()?.is_uppercase()
        || !verb.chars().all(|c| c.is_alphabetic() || c == ' ' || c == '-')
    {
        return None;
    }
    let mut out = WorkingLine {
        verb: verb.to_owned(),
        ..WorkingLine::default()
    };
    let after = rest[ell + ell_len..].trim();
    // Hints may trail the parenthesis (`(12s · ↓ 3 tokens) ctrl+b to run in background`).
    let paren = after.strip_prefix('(').and_then(|a| a.rfind(')').map(|end| &a[..end]));
    if let Some(inner) = paren {
        for seg in inner.split(" · ").map(str::trim).filter(|s| !s.is_empty()) {
            let low = seg.to_ascii_lowercase();
            if is_duration(seg) {
                out.elapsed = Some(seg.to_owned());
            } else if let Some(tok) = parse_tokens(seg) {
                out.tokens = Some(tok);
            } else if low.contains("esc to") || low.contains("ctrl+") {
                // interaction hints are not status
            } else if out.detail.is_none() {
                out.detail = Some(seg.to_owned());
            }
        }
    } else if !after.is_empty() {
        return None; // "Foo… and then some text" is prose, not the spinner line
    }
    Some(out)
}

fn is_duration(seg: &str) -> bool {
    !seg.is_empty()
        && seg.chars().next().is_some_and(|c| c.is_ascii_digit())
        && seg
            .split_whitespace()
            .all(|p| p.len() >= 2 && p[..p.len() - 1].chars().all(|c| c.is_ascii_digit()) && p.ends_with(['s', 'm', 'h']))
}

fn parse_tokens(seg: &str) -> Option<String> {
    let s = seg.trim_start_matches(['↑', '↓']).trim();
    let num = s.strip_suffix("tokens").or_else(|| s.strip_suffix("token"))?.trim();
    (!num.is_empty() && num.chars().all(|c| c.is_ascii_digit() || matches!(c, '.' | ',' | 'k' | 'K' | 'm' | 'M')))
        .then(|| num.to_owned())
}

/// `✻ Cooked for 2s · done 19:53` -> `2 sn sürdü`.
fn parse_finished_line(line: &str) -> Option<String> {
    let t = line.trim();
    let first = t.chars().next()?;
    if !SPINNERS.contains(&first) {
        return None;
    }
    let rest = t[first.len_utf8()..].trim_start();
    let pos = rest.find(" for ")?;
    if !rest[..pos].chars().all(|c| c.is_alphabetic() || c == ' ' || c == '-') || pos == 0 {
        return None;
    }
    let dur = rest[pos + 5..].split(" · ").next()?.trim();
    is_duration(dur).then(|| format!("{} sürdü", turkish_duration(dur)))
}

/// `1m 12s` -> `1 dk 12 sn`.
pub fn turkish_duration(raw: &str) -> String {
    raw.split_whitespace()
        .map(|p| {
            let (num, unit) = p.split_at(p.len() - 1);
            let unit = match unit {
                "s" => "sn",
                "m" => "dk",
                _ => "sa",
            };
            format!("{num} {unit}")
        })
        .collect::<Vec<_>>()
        .join(" ")
}

#[cfg(test)]
mod tests {
    use super::*;

    const HEADER: &str = " ▐▛███▛█   Claude Code v2.1.318\n▝▜██████▀  Sonnet 5.5 · Claude Pro\n ▝▝   ▝▝   ~\\proj\n";
    const RULE: &str = "────────────────────────────────────────────────────────────";
    const FOOTER: &str = "  ⏵⏵ auto mode on (shift+tab to cycle) · ← 1 agent          Update available! Run: winget upgrade Anthropic.ClaudeCode";

    fn screen(middle: &str) -> String {
        format!("{HEADER}\n❯ hello\n{middle}\n{RULE}\n❯\n{RULE}\n{FOOTER}\n")
    }

    #[test]
    fn working_line_with_task_time_and_tokens() {
        let s = analyze(&screen("· Befuddling… (Design deep pass… 2/3 · 1s · ↓ 4 tokens)"));
        let w = s.working.expect("working");
        assert_eq!(w.verb, "Befuddling");
        assert_eq!(w.elapsed.as_deref(), Some("1s"));
        assert_eq!(w.tokens.as_deref(), Some("4"));
        assert_eq!(w.detail.as_deref(), Some("Design deep pass… 2/3"));
        assert_eq!(w.label(), "Befuddling… · 1 sn · ↓ 4 token · Design deep pass… 2/3");
        assert!(!s.overlay);
        assert_eq!(s.mode.as_deref(), Some("auto mode on"));
    }

    #[test]
    fn working_line_before_the_timer_starts() {
        for glyph in ["*", "✽", "✶"] {
            let s = analyze(&screen(&format!("{glyph} Ruminating…")));
            let w = s.working.expect("working");
            assert_eq!(w.verb, "Ruminating");
            assert_eq!(w.label(), "Ruminating…");
        }
        let s = analyze(&screen("✻ Cogitating… (1m 12s · ↑ 1.2k tokens · thinking)"));
        let w = s.working.unwrap();
        assert_eq!(w.elapsed.as_deref(), Some("1m 12s"));
        assert_eq!(w.tokens.as_deref(), Some("1.2k"));
        assert_eq!(w.label(), "Cogitating… · 1 dk 12 sn · ↓ 1.2k token · thinking");
    }

    #[test]
    fn the_spinner_is_still_found_under_tips_todos_and_with_trailing_hints() {
        let tip = analyze(&screen("✻ Bamboozling… (12s · ↓ 3 tokens)\n  ⎿  Tip: Use /btw to ask a side question"));
        assert_eq!(tip.working.expect("tip").verb, "Bamboozling");
        let todos = analyze(&screen("✶ Shimmying… (4s)\n  ☐ write tests\n  ☒ read code"));
        assert_eq!(todos.working.expect("todos").verb, "Shimmying");
        let hint = analyze(&screen("✻ Pondering… (31s · ↓ 1.2k tokens) ctrl+b to run in background"));
        let w = hint.working.expect("hint");
        assert_eq!(w.elapsed.as_deref(), Some("31s"));
        assert_eq!(w.tokens.as_deref(), Some("1.2k"));
        let dots = analyze(&screen("✽ Moseying... (2s)"));
        assert_eq!(dots.working.expect("dots").verb, "Moseying");
    }

    #[test]
    fn the_spinner_is_found_with_a_buddy_pet_and_an_update_notice_around_the_prompt() {
        let pad = " ".repeat(46);
        let art = " ".repeat(108);
        let frame = |spinner: &str| {
            format!(
                "{HEADER}\n❯ hello\n\n{spinner}\n{pad}Update available · run winget upgrade Anthropic.ClaudeCode     <(\")\n{RULE}   /)_(\\ .--.\n❯{}( ✻.✻ )(_ )\n{RULE}   `(\")´  ) )\n{art}(_)(_)__/\n  ⏵⏵ auto mode on (shift+tab to cycle) · esc to interrupt · ← 2 agents{}Fridge\n",
                " ".repeat(100),
                " ".repeat(40),
            )
        };
        let s = analyze(&frame("✶ Wibbling…"));
        assert_eq!(s.working.expect("working").verb, "Wibbling");
        let s = analyze(&frame("* Wibbling… (Design deep pass… 2/3 · 1s · ↓ 4 tokens)"));
        let w = s.working.expect("working with detail");
        assert_eq!(w.elapsed.as_deref(), Some("1s"));
        assert_eq!(w.tokens.as_deref(), Some("4"));
        let s = analyze(&frame("✻ Cogitated for 1s · done 14:44"));
        assert!(s.working.is_none());
        assert_eq!(s.finished.as_deref(), Some("1 sn sürdü"));
        // Old prose above the prompt must still not count.
        assert!(analyze(&frame("sonra cevap geldi")).working.is_none());
    }

    #[test]
    fn finished_summary_is_turkish_and_not_working() {
        let s = analyze(&screen("✻ Cooked for 2s · done 19:53"));
        assert!(s.working.is_none());
        assert_eq!(s.finished.as_deref(), Some("2 sn sürdü"));
        let s = analyze(&screen("✻ Worked for 1m 12s"));
        assert_eq!(s.finished.as_deref(), Some("1 dk 12 sn sürdü"));
    }

    #[test]
    fn prose_with_ellipsis_or_bullets_is_not_a_spinner() {
        assert!(analyze(&screen("* Loading… and then the file is read")).working.is_none());
        assert!(analyze(&screen("● Tamam, bakıyorum…")).working.is_none());
        // A bullet in an old message above must not count: only the line right above the prompt does.
        let s = analyze(&format!(
            "{HEADER}\n* Ruminating…\nsonra cevap geldi\n{RULE}\n❯\n{RULE}\n{FOOTER}\n"
        ));
        assert!(s.working.is_none());
    }

    #[test]
    fn resume_and_model_pickers_are_overlays() {
        let resume = format!(
            "{HEADER}\n> /resume\n\n{RULE}\n  Resume session\n  ╭────╮\n  │ ⌕ Search… │\n  ╰────╯\n    Miny\n\n   No conversations found in this project.\n\n    Ctrl+A to show all projects · Ctrl+B to only show current branch · Type to search · Esc to cancel\n"
        );
        let s = analyze(&resume);
        assert!(s.overlay);
        assert!(s.working.is_none());
        let model = format!("{HEADER}\n  Select model\n  ❯ 1. Default\n    2. Opus\n\n  Enter to confirm · Esc to exit\n");
        assert!(analyze(&model).overlay);
    }

    #[test]
    fn permission_prompts_and_the_idle_screen_are_not_overlays() {
        let approval = format!(
            "{HEADER}\n● Bash(cargo build)\n  Do you want to proceed?\n  ❯ 1. Yes\n    2. Yes, and don't ask again\n    3. No\n\n  Esc to cancel · Tab to amend\n"
        );
        assert!(!analyze(&approval).overlay);
        assert!(!analyze(&screen("")).overlay);
    }
}
