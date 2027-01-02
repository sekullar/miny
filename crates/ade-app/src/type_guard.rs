//! Decides whether Miny may type into an agent's terminal right now.
//!
//! An agent that asks something shows a menu in place of its input line, with the first answer
//! already selected. A message typed there is lost, and the Enter that follows it picks that answer:
//! a permission the user never gave. So nothing is typed while a question is open.

use ade_sessions::AgentKind as ProcessAgent;
use ade_term::alacritty_terminal::event::EventListener;
use ade_term::alacritty_terminal::grid::Dimensions;
use ade_term::alacritty_terminal::index::{Column, Line};
use ade_term::alacritty_terminal::term::Term;
use ade_term::alacritty_terminal::term::cell::Flags;

use crate::ministur_parse::{TuiReadiness, detect_tui_readiness};
use crate::prompt_screen::{option_line, parse_choice_prompt};

/// Why nothing may be typed.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TypeBlock {
    /// The agent is still starting, or shows no input line yet.
    Starting,
    /// The agent waits for the user's answer.
    Question,
    /// The user has text of their own in the agent's input line.
    UserDraft,
}

/// Whether something may be typed into `agent`, whose live screen shows `screen`.
///
/// `waiting_approval` is what the agent itself reports, `user_draft` whether the user typed
/// something since the last Enter.
pub fn blocked(
    agent: ProcessAgent,
    screen: &str,
    bracketed: bool,
    waiting_approval: bool,
    user_draft: bool,
) -> Option<TypeBlock> {
    if agent == ProcessAgent::Shell {
        return None;
    }
    if waiting_approval || question_on_screen(screen) {
        return Some(TypeBlock::Question);
    }
    if detect_tui_readiness(agent, screen, bracketed) != TuiReadiness::Ready {
        return Some(TypeBlock::Starting);
    }
    user_draft.then_some(TypeBlock::UserDraft)
}

/// The text after the marker of an input line or of the selected menu row.
fn marked(line: &str) -> Option<&str> {
    let t = line.trim_start().trim_start_matches('│').trim_start();
    let rest = t.strip_prefix(['❯', '›', '>'])?;
    (rest.is_empty() || rest.starts_with(char::is_whitespace)).then(|| rest.trim())
}

/// The key hints under a menu: `↑/↓ navigate · enter confirm`, `enter select · esc back`.
fn is_menu_hint(line: &str) -> bool {
    let low = line.to_lowercase();
    let keys = ["enter ", "enter to "];
    low.contains("↑/↓")
        || ["select", "confirm", "continue", "save"]
            .iter()
            .any(|verb| keys.iter().any(|key| low.contains(&format!("{key}{verb}"))))
}

/// The lowest marked line decides: below a finished question there is always an input line again,
/// while an open one takes its place.
fn question_on_screen(screen: &str) -> bool {
    let rows: Vec<&str> = screen.lines().filter(|l| !l.trim().is_empty()).collect();
    let Some(at) = rows.iter().rposition(|l| marked(l).is_some()) else {
        return parse_choice_prompt(screen).is_some();
    };
    let text = marked(rows[at]).unwrap_or_default();
    if let Some((number, _)) = option_line(text) {
        let follows = |line: &&str, n: u8| option_line(line).is_some_and(|(found, _)| found == n);
        return rows[at + 1..].iter().any(|l| follows(l, number.saturating_add(1)))
            || (number > 1 && rows[..at].iter().any(|l| follows(l, number - 1)));
    }
    !text.is_empty() && rows[at + 1..].iter().any(|l| is_menu_hint(l))
}

/// The text the program shows now, also while the user has scrolled up to older output.
pub fn live_screen_text<T: EventListener>(term: &Term<T>) -> String {
    let grid = term.grid();
    let mut text = String::new();
    for line in 0..grid.screen_lines() {
        let row = &grid[Line(i32::try_from(line).unwrap_or(i32::MAX))];
        let cells = (0..grid.columns()).map(|c| match row[Column(c)].c {
            '\0' => ' ',
            c => c,
        });
        let start = text.len();
        text.extend(cells);
        text.truncate(start + text[start..].trim_end().len());
        text.push('\n');
    }
    text
}

/// Whether the agent's input line holds typed text; `None` when it shows no input line. The hint an
/// empty line shows is drawn dim.
pub fn input_has_text<T: EventListener>(term: &Term<T>) -> Option<bool> {
    let grid = term.grid();
    (0..grid.screen_lines()).rev().find_map(|line| {
        let row = &grid[Line(i32::try_from(line).unwrap_or(i32::MAX))];
        let blank = |c: char| c == '\0' || c == '│' || c.is_whitespace();
        let mut cells = (0..grid.columns()).map(|c| &row[Column(c)]).skip_while(|cell| blank(cell.c));
        cells.next().filter(|cell| matches!(cell.c, '❯' | '›' | '>'))?;
        let mut rest = cells.peekable();
        if rest.peek().is_some_and(|cell| !blank(cell.c)) {
            return None;
        }
        Some(rest.find(|cell| !blank(cell.c)).is_some_and(|cell| !cell.flags.contains(Flags::DIM)))
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    const RULE: &str = "────────────────────────────────────────";

    fn on(agent: ProcessAgent, screen: &str) -> Option<TypeBlock> {
        blocked(agent, screen, true, false, false)
    }

    #[test]
    fn an_open_question_blocks_typing() {
        // Taken from real sessions.
        let agy = "> odayı oku\n\nMCP\n────\n\nminy-room/room_read\n\nAllow calling this tool?\n\
            > 1. Yes, allow tool call\n  2. Yes, and always allow tool\n  3. No, deny tool call\n\n\
            \x20 ↑/↓ navigate · tab amend\nesc to cancel        Gemini Neon · high · ⚑ 1 needs you";
        let agy_trust = "Do you trust the contents of this project?\n\n\
            > Yes, I trust this folder\n  No, exit\n\n  ↑/↓ navigate · enter confirm";
        let codex_hooks = "  Hooks need review\n\n› 1. Review hooks\n  2. Trust all and continue\n\
            \x20 3. Continue without trusting\n\n  enter confirm · esc skip";
        let codex_sandbox = "  Set up the Codex agent sandbox\n\n› 1. Set up default sandbox\n\
            \x20 2. Use non-admin sandbox\n  3. Quit\n\n  enter select · esc back";
        let codex_yes = "  Would you like to run this command?\n\n  1. Yes, proceed\n\
            › 2. Yes, and don't ask again\n  3. No\n\n  enter confirm · esc cancel";
        let claude = " Do you want to proceed?\n ❯ 1. Yes\n   2. Yes, and don't ask again\n   3. No\n\n\
            \x20Esc to cancel";
        let claude_trust = " Trust this folder?\n\n ❯ No, exit\n   Yes, I trust this folder\n\n\
            \x20enter to confirm · esc to cancel";
        for (agent, screen) in [
            (ProcessAgent::Agy, agy),
            (ProcessAgent::Agy, agy_trust),
            (ProcessAgent::Codex, codex_hooks),
            (ProcessAgent::Codex, codex_sandbox),
            (ProcessAgent::Codex, codex_yes),
            (ProcessAgent::Claude, claude),
            (ProcessAgent::Claude, claude_trust),
        ] {
            assert_eq!(on(agent, screen), Some(TypeBlock::Question), "{screen}");
        }
        // The selected row may have moved, and a menu need not mark one at all.
        let moved = claude.replace("❯ 1", "  1").replace("  3. No", "❯ 3. No");
        assert_eq!(on(ProcessAgent::Claude, &moved), Some(TypeBlock::Question));
        let unmarked = claude.replace('❯', " ");
        assert_eq!(on(ProcessAgent::Claude, &unmarked), Some(TypeBlock::Question));
    }

    #[test]
    fn a_normal_prompt_and_numbered_text_do_not_block() {
        let idle = format!("● Bitti.\n{RULE}\n❯\n{RULE}\n  ⏵⏵ auto mode on (shift+tab to cycle)");
        let hint = format!("● Bitti.\n{RULE}\n❯ tekrar dene\n{RULE}\n  ? for shortcuts");
        let list = format!("● Adımlar:\n  1. Kur\n  2. Çalıştır\n{RULE}\n❯\n{RULE}\n  esc to interrupt");
        let quoted = format!("❯ 1. kur\n  2. çalıştır\n● Tamam.\n{RULE}\n❯\n{RULE}");
        let answered = format!("Allow calling this tool?\n> 1. Yes\n  2. No\n● Called\n{RULE}\n>\n{RULE}\n? for help");
        let codex = "• Bitti.\n\n› Ask Codex to do anything\n\n  gpt · 80% context left";
        let one = format!("{RULE}\n❯ 1. kur\n{RULE}");
        for (agent, screen) in [
            (ProcessAgent::Claude, idle.as_str()),
            (ProcessAgent::Claude, &hint),
            (ProcessAgent::Claude, &list),
            (ProcessAgent::Claude, &quoted),
            (ProcessAgent::Agy, &answered),
            (ProcessAgent::Codex, codex),
            (ProcessAgent::Claude, &one),
        ] {
            assert_eq!(on(agent, screen), None, "{screen}");
        }
        // agy keeps "esc to cancel" under its input line while it works.
        let agy_busy = format!("1. Kur\n2. Çalıştır\n{RULE}\n>\n{RULE}\nesc to cancel      Gemini Neon");
        assert_eq!(on(ProcessAgent::Agy, &agy_busy), None);
    }

    #[test]
    fn a_question_comes_before_starting_and_starting_before_a_draft() {
        let menu = "Trust this folder?\n❯ 1. Yes\n  2. No\n  enter to confirm";
        let empty = "";
        let claude = ProcessAgent::Claude;
        assert_eq!(blocked(claude, menu, false, false, true), Some(TypeBlock::Question));
        assert_eq!(blocked(claude, empty, false, true, true), Some(TypeBlock::Question));
        assert_eq!(blocked(claude, empty, false, false, true), Some(TypeBlock::Starting));
        assert_eq!(blocked(claude, "❯ ", true, false, true), Some(TypeBlock::UserDraft));
        assert_eq!(blocked(claude, "❯ ", true, false, false), None);
        assert_eq!(blocked(ProcessAgent::Shell, menu, false, true, true), None);
    }
}
