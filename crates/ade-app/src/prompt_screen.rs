//! Numbered choice menus an agent shows on its screen: Claude's questions (`AskUserQuestion`),
//! plan approvals and permission prompts.
//!
//! ```text
//!   Ask · Renk
//!   Which color do you like?
//!   ❯ 1. Red
//!        Kırmızı
//!     2. Blue
//!     3. Type something else
//!   ↑/↓ to navigate · enter to select · esc to cancel
//! ```
//!
//! Verified against a real Claude Code session: pressing the digit alone selects the option (no
//! Enter). Menus that show no numbers (e.g. the folder-trust dialog) do not accept digits and are
//! deliberately not recognised here.

/// Lines from the bottom of the screen that are searched for a menu.
const SEARCH_LINES: usize = 40;
const MAX_OPTIONS: usize = 9;

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoiceOption {
    /// The digit that selects the option.
    pub number: u8,
    pub label: String,
    pub description: String,
    /// Free-text entry ("Type something else"): select it, then type the answer.
    pub other: bool,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ChoicePrompt {
    /// Small caption above the question (`Ask · Renk`).
    pub header: Option<String>,
    pub question: String,
    pub options: Vec<ChoiceOption>,
    /// Index of the highlighted option (`❯`), when the screen shows one.
    pub selected: Option<usize>,
    /// The menu saves the pick as a default unless `s` is pressed ("s to use this session only",
    /// Claude's `/model` picker): a digit would change the saved default, so walk with the arrow
    /// keys and confirm with `s` instead.
    pub session_only: bool,
}

/// `Opus 5.6 ✔             For complex work` -> (`Opus 5.6 ✔`, `For complex work`).
fn split_inline_description(label: &str) -> (String, String) {
    match label.find("  ") {
        Some(pos) => (label[..pos].trim().to_owned(), label[pos..].trim().to_owned()),
        None => (label.to_owned(), String::new()),
    }
}

fn is_footer(low: &str) -> bool {
    low.contains("enter to select")
        || low.contains("enter to confirm")
        || low.contains("to navigate")
        || low.contains("esc to cancel")
}

/// `❯ 1. Red`, `  2. Blue`, `> 3) Other` -> (number, label).
pub(crate) fn option_line(line: &str) -> Option<(u8, &str)> {
    let t = line.trim_start();
    let t = t.strip_prefix(['❯', '>', '›']).unwrap_or(t).trim_start();
    let digits = t.chars().take_while(char::is_ascii_digit).count();
    if digits == 0 || digits > 2 {
        return None;
    }
    let (num, rest) = t.split_at(digits);
    let rest = rest.strip_prefix(['.', ')'])?;
    if !rest.starts_with(' ') {
        return None;
    }
    let label = rest.trim();
    if label.is_empty() {
        return None;
    }
    Some((num.parse().ok()?, label))
}

fn is_other(label: &str) -> bool {
    let low = label.to_ascii_lowercase();
    low.contains("type something") || low.starts_with("other") || low.contains("chat about this")
}

/// The menu currently shown at the bottom of `screen`, if any.
pub fn parse_choice_prompt(screen: &str) -> Option<ChoicePrompt> {
    let lines: Vec<&str> = screen.lines().collect();
    let start = lines.len().saturating_sub(SEARCH_LINES);
    let window = &lines[start..];
    let footer = window
        .iter()
        .rposition(|l| is_footer(&l.to_ascii_lowercase()))?;

    // Walk up from the footer collecting option lines and their indented descriptions.
    let mut options: Vec<ChoiceOption> = Vec::new();
    let mut pending_desc: Vec<String> = Vec::new();
    let mut first_option_line = None;
    let mut selected_number: Option<u8> = None;
    for i in (0..footer).rev() {
        let line = window[i];
        if line.trim().is_empty() {
            if options.is_empty() {
                continue;
            }
            break;
        }
        if let Some((number, label)) = option_line(line) {
            pending_desc.reverse();
            if line.trim_start().starts_with(['❯', '>', '›']) {
                selected_number = Some(number);
            }
            let (label, inline) = split_inline_description(label);
            let mut description = pending_desc.join(" ");
            if description.is_empty() {
                description = inline;
            }
            options.push(ChoiceOption {
                number,
                other: is_other(&label),
                label,
                description,
            });
            pending_desc = Vec::new();
            first_option_line = Some(i);
            continue;
        }
        if options.is_empty() && matches!(line.trim(), "❯" | "›" | ">") {
            // The agent's own input line: what stands above it is conversation, not a menu.
            return None;
        }
        if options.is_empty() {
            // Between the options and the footer there may be a "More models" row or an effort
            // slider, never more than a few lines.
            if footer - i > 4 {
                return None;
            }
            continue;
        }
        // Not an option: a description line of the option below it, or the question above.
        let indent = line.len() - line.trim_start().len();
        if indent >= 4 {
            pending_desc.push(line.trim().to_owned());
        } else {
            break;
        }
    }
    options.reverse();
    let first = first_option_line?;
    if options.is_empty() || options.len() > MAX_OPTIONS {
        return None;
    }
    // Numbers must run 1..n in order, otherwise it is not a menu we understand.
    if options.iter().enumerate().any(|(i, o)| usize::from(o.number) != i + 1) {
        return None;
    }

    // The question is the nearest non-empty line above the first option; a caption may sit above.
    let mut above = (0..first).rev().map(|i| window[i]).filter(|l| !l.trim().is_empty());
    let question = above.next()?.trim().to_owned();
    if question.chars().all(|c| matches!(c, '─' | '━' | '═' | '-')) {
        return None;
    }
    let header = above
        .next()
        .map(|l| l.trim().to_owned())
        .filter(|l| !l.is_empty() && !l.chars().all(|c| matches!(c, '─' | '━' | '═' | '-')) && l.chars().count() <= 60);
    let selected = selected_number.and_then(|n| options.iter().position(|o| o.number == n));
    let session_only = window[footer].to_ascii_lowercase().contains("to use this session only");
    Some(ChoicePrompt { header, question, options, selected, session_only })
}

#[cfg(test)]
mod tests {
    use super::*;

    const QUESTION: &str = "\
❯ Use the AskUserQuestion tool right now.
────────────────────────────────────────────────────────────
  Ask · Renk
  Hangi rengi seviyorsun kanka?
  ❯ 1. Red
       Kırmızı
    2. Blue
       Mavi
    3. Type something else
  ↑/↓ to navigate · enter to select · esc to cancel";

    #[test]
    fn reads_the_real_claude_question_screen() {
        let p = parse_choice_prompt(QUESTION).expect("menu");
        assert_eq!(p.header.as_deref(), Some("Ask · Renk"));
        assert_eq!(p.question, "Hangi rengi seviyorsun kanka?");
        assert_eq!(p.options.len(), 3);
        assert_eq!(p.options[0].label, "Red");
        assert_eq!(p.options[0].description, "Kırmızı");
        assert_eq!(p.options[1].number, 2);
        assert!(!p.options[1].other);
        assert!(p.options[2].other);
        assert!(p.options[2].description.is_empty());
    }

    #[test]
    fn the_real_model_picker_splits_labels_and_asks_for_session_only_picks() {
        let screen = "\
  Select model
  Your pick is the default for new sessions. For other models, use --model.
    1.  Default (recommended)  Opus 5.6 · For complex work and everyday tasks
  ❯ 2.  Opus 5.6 ✔             For complex work and everyday tasks
    3.  Sonnet 5.6             Most efficient for simpler tasks
    4.  Fable 5.2              For your toughest challenges
    5.  Haiku 5.5              Fastest for quick answers
    ▸   More models
  ◐ Medium effort (default) ←/→ to adjust
  ↑/↓ to navigate · s to use this session only · enter to save · esc to cancel";
        let p = parse_choice_prompt(screen).expect("picker");
        assert!(p.session_only);
        assert_eq!(p.selected, Some(1));
        assert_eq!(p.options.len(), 5);
        assert_eq!(p.options[2].label, "Sonnet 5.6");
        assert_eq!(p.options[2].description, "Most efficient for simpler tasks");
        assert_eq!(p.header.as_deref(), Some("Select model"));
    }

    #[test]
    fn permission_and_plan_menus_work_and_unnumbered_menus_do_not() {
        let perm = "\
 Bash command
   cargo build --release
 Do you want to proceed?
 ❯ 1. Yes
   2. Yes, and don't ask again for cargo commands in this folder
   3. No, and tell Claude what to do differently (esc)
 Esc to cancel";
        let p = parse_choice_prompt(perm).expect("perm");
        assert_eq!(p.question, "Do you want to proceed?");
        assert_eq!(p.options.len(), 3);
        assert_eq!(p.options[2].number, 3);

        let trust = " Trust this folder?\n\n ❯ No, exit\n   Yes, I trust this folder\n\n enter to confirm · esc to cancel";
        assert_eq!(parse_choice_prompt(trust), None);
    }

    #[test]
    fn the_idle_screen_and_old_numbered_lists_are_not_menus() {
        let idle = "● Done.\n✻ Baked for 28s · done 18:51\n────\n❯\n────\n  ⏵⏵ auto mode on (shift+tab to cycle)";
        assert_eq!(parse_choice_prompt(idle), None);
        // A numbered list in a message above the prompt, with no menu footer.
        let list = "1. first\n2. second\n3. third\n❯\n  esc to interrupt";
        assert_eq!(parse_choice_prompt(list), None);
        // agy shows "esc to cancel" under its input line while it works.
        let busy = "Steps:\n1. first\n2. second\n────\n>\n────\nesc to cancel";
        assert_eq!(parse_choice_prompt(busy), None);
        assert_eq!(parse_choice_prompt(""), None);
    }
}
