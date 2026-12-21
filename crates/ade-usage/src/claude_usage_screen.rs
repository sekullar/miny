//! Privacy-strict parser for Claude CLI's interactive `/usage` screen output.
//!
//! Privacy invariant:
//! - Extracts ONLY numeric percentages (`used` / `remaining`) and reset timestamps for the
//!   5-hour session window and 7-day weekly window.
//! - NEVER extracts, stores, logs, or returns account email, organization name, subscription
//!   plan strings, session IDs, tokens, or raw terminal lines.
//! - Detects folder trust prompts and login prompts so the caller aborts honestly without
//!   auto-accepting trust or reading any credential files.

use crate::{
    time::{civil_from_days, days_from_civil},
    types::{ClaudeQuotaSummary, QuotaWindow},
};

const FIVE_HOUR_MINUTES: u32 = 300;
const SEVEN_DAY_MINUTES: u32 = 10_080;

/// Interactive readiness / safety state observed on a hidden Claude ConPTY screen grid.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeUsageScreenState {
    /// Still starting up / rendering initial banner.
    Loading,
    /// Folder trust safety prompt appeared — caller MUST abort honestly without accepting.
    TrustPrompt,
    /// Login / authentication prompt appeared — user is not signed into Claude CLI.
    AuthPrompt,
    /// Idle input prompt detected — safe to issue `/usage`.
    Ready,
}

/// Static, privacy-safe failure categories for the hidden `/usage` probe (never contains raw output).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ClaudeProbeError {
    NotFound,
    TrustPrompt,
    AuthRequired,
    Timeout,
    ParseFailed,
    SpawnFailed,
}

impl ClaudeProbeError {
    /// Concise, honest Turkish status hint for UI display (never leaks raw screen content).
    pub const fn user_hint_tr(self) -> &'static str {
        match self {
            Self::NotFound => "claude bulunamadı",
            Self::TrustPrompt => "ilk mesajdan sonra güncellenir",
            Self::AuthRequired => "oturum açılmamış",
            Self::Timeout | Self::ParseFailed | Self::SpawnFailed => {
                "ilk mesajdan sonra güncellenir"
            }
        }
    }
}

/// Classify a hidden Claude ConPTY screen snapshot into `Loading`, `TrustPrompt`, `AuthPrompt`, or `Ready`.
pub fn detect_claude_probe_screen_state(lines: &[String]) -> ClaudeUsageScreenState {
    let mut saw_prompt = false;
    for raw in lines {
        let lower = raw.trim().to_ascii_lowercase();
        if lower.is_empty() {
            continue;
        }
        // Trust prompt checks win over prompt glyph detection so we never blindly type into a trust gate.
        if lower.contains("do you trust the files in this folder")
            || lower.contains("trust this folder")
            || lower.contains("yes, i trust")
            || lower.contains("yes, proceed")
            || lower.contains("quick safety check")
            || lower.contains("safety check: is this a project you created")
        {
            return ClaudeUsageScreenState::TrustPrompt;
        }
        if lower.contains("select login method")
            || lower.contains("not logged in")
            || lower.contains("please run /login")
            || lower.contains("paste code here")
            || lower.contains("choose the text style")
            || lower.contains("anthropic api key")
        {
            return ClaudeUsageScreenState::AuthPrompt;
        }
        let trimmed = raw.trim();
        let starts_prompt = trimmed.starts_with('❯')
            || trimmed.starts_with('›')
            || trimmed == ">"
            || trimmed.starts_with("> ");
        if starts_prompt
            || lower.contains("try \"")
            || lower.contains("for shortcuts")
            || lower.contains("/help")
            || lower.contains("bypass permissions")
            || lower.contains("shift+tab to cycle")
        {
            saw_prompt = true;
        }
    }
    if saw_prompt {
        ClaudeUsageScreenState::Ready
    } else {
        ClaudeUsageScreenState::Loading
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum WindowBucket {
    FiveHour,
    SevenDayPrimary,
    SevenDayModelSpecific,
    ExtraUsage,
}

fn classify_heading(lower: &str) -> Option<WindowBucket> {
    if lower.contains("extra usage")
        || lower.contains("ek kullanım")
        || lower.contains("spend limit")
        || lower.contains("overage")
    {
        return Some(WindowBucket::ExtraUsage);
    }
    if lower.contains("current session")
        || lower.contains("session limit")
        || lower.contains("5-hour")
        || lower.contains("5 hour")
        || lower.contains("5h limit")
        || lower.contains("5 saatlik")
        || lower.contains("mevcut oturum")
    {
        return Some(WindowBucket::FiveHour);
    }
    let is_weekly = lower.contains("current week")
        || lower.contains("weekly")
        || lower.contains("7-day")
        || lower.contains("7 day")
        || lower.contains("haftalık")
        || lower.contains("mevcut hafta");
    if is_weekly {
        let model_specific = (lower.contains("sonnet")
            || lower.contains("opus")
            || lower.contains("haiku"))
            && !lower.contains("all models")
            && !lower.contains("tüm modeller");
        return Some(if model_specific {
            WindowBucket::SevenDayModelSpecific
        } else {
            WindowBucket::SevenDayPrimary
        });
    }
    None
}

/// Extract a numeric percentage from a line and normalize it to `used_pct` (`0.0..=100.0`).
/// Supports both English & Turkish and both "used" and "remaining/left" wording:
/// - `42% used`, `42.5% used`, `%42 kullanıldı` -> `42.0`
/// - `58% left`, `58% remaining`, `%58 kaldı`, `%58 kalan` -> `42.0`
/// - Bare `████████░░ 42%` inside a known section -> `42.0` (Claude `/usage` reports used %)
fn extract_used_pct_from_line(line: &str) -> Option<f64> {
    let lower = line.to_ascii_lowercase();
    let is_remaining_wording = lower.contains("left")
        || lower.contains("remaining")
        || lower.contains("kaldı")
        || lower.contains("kalan")
        || lower.contains("kaldi");

    // 1. Pattern `<num>%` (e.g. `42%`, `42.5%`, `100%`)
    let bytes = line.as_bytes();
    for (idx, &b) in bytes.iter().enumerate() {
        if b == b'%' {
            // Look backward for digits/dot/comma (English `<num>%`)
            let mut start = idx;
            while start > 0
                && (bytes[start - 1].is_ascii_digit()
                    || bytes[start - 1] == b'.'
                    || bytes[start - 1] == b',')
            {
                start -= 1;
            }
            if start < idx {
                let raw = line[start..idx].replace(',', ".");
                if let Ok(val) = raw.parse::<f64>()
                    && (0.0..=100.0).contains(&val)
                {
                    return Some(if is_remaining_wording {
                        (100.0 - val).clamp(0.0, 100.0)
                    } else {
                        val.clamp(0.0, 100.0)
                    });
                }
            }
            // Look forward for digits/dot/comma (Turkish `%<num>`)
            let mut end = idx + 1;
            while end < bytes.len()
                && (bytes[end].is_ascii_digit() || bytes[end] == b'.' || bytes[end] == b',')
            {
                end += 1;
            }
            if end > idx + 1 {
                let raw = line[idx + 1..end].replace(',', ".");
                if let Ok(val) = raw.parse::<f64>()
                    && (0.0..=100.0).contains(&val)
                {
                    return Some(if is_remaining_wording {
                        (100.0 - val).clamp(0.0, 100.0)
                    } else {
                        val.clamp(0.0, 100.0)
                    });
                }
            }
        }
    }
    None
}

fn parse_month_name(word: &str) -> Option<u32> {
    let w = word.trim_matches(|c: char| !c.is_alphabetic()).to_ascii_lowercase();
    match w.as_str() {
        "jan" | "january" | "oca" | "ocak" => Some(1),
        "feb" | "february" | "şub" | "sub" | "şubat" | "subat" => Some(2),
        "mar" | "march" | "mart" => Some(3),
        "apr" | "april" | "nis" | "nisan" => Some(4),
        "may" | "mayıs" | "mayis" => Some(5),
        "jun" | "june" | "haz" | "haziran" => Some(6),
        "jul" | "july" | "tem" | "temmuz" => Some(7),
        "aug" | "august" | "ağu" | "agu" | "ağustos" | "agustos" => Some(8),
        "sep" | "sept" | "september" | "eyl" | "eylül" | "eylul" => Some(9),
        "oct" | "october" | "eki" | "ekim" => Some(10),
        "nov" | "november" | "kas" | "kasım" | "kasim" => Some(11),
        "dec" | "december" | "ara" | "aralık" | "aralik" => Some(12),
        _ => None,
    }
}

/// Parse time-of-day token like `3pm`, `3:30pm`, `11:59am`, `15:30`, `00:15`.
fn parse_clock_hm(token: &str) -> Option<(u32, u32)> {
    let clean = token
        .trim_matches(|c: char| !c.is_ascii_alphanumeric() && c != ':')
        .to_ascii_lowercase();
    if clean.is_empty() {
        return None;
    }
    let (core, am_pm) = if let Some(s) = clean.strip_suffix("am") {
        (s, Some(false))
    } else if let Some(s) = clean.strip_suffix("pm") {
        (s, Some(true))
    } else {
        (clean.as_str(), None)
    };
    let (mut h, m) = if let Some((hs, ms)) = core.split_once(':') {
        (hs.parse::<u32>().ok()?, ms.parse::<u32>().ok()?)
    } else if am_pm.is_some() {
        (core.parse::<u32>().ok()?, 0u32)
    } else {
        return None;
    };
    if m > 59 {
        return None;
    }
    match am_pm {
        Some(is_pm) => {
            if h == 0 || h > 12 {
                return None;
            }
            if is_pm && h != 12 {
                h += 12;
            } else if !is_pm && h == 12 {
                h = 0;
            }
        }
        None => {
            if h > 23 {
                return None;
            }
        }
    }
    Some((h, m))
}

/// Parse relative duration like `"2h 15m"`, `"45m"`, `"3d 4h"`, `"2 sa 15 dk"`, `"45 dk"`.
fn parse_relative_duration_secs(lower: &str) -> Option<i64> {
    let mut total: i64 = 0;
    let mut matched = false;
    let tokens: Vec<&str> = lower.split_whitespace().collect();
    let mut i = 0;
    while i < tokens.len() {
        let tok = tokens[i].trim_matches(|c: char| !c.is_alphanumeric());
        // Compact token: `2h`, `15m`, `3d`, `45s`
        if let Some(last) = tok.chars().last()
            && matches!(last, 'd' | 'h' | 'm' | 's')
            && tok.len() >= 2
            && tok[..tok.len() - last.len_utf8()]
                .bytes()
                .all(|b| b.is_ascii_digit())
            && let Ok(n) = tok[..tok.len() - last.len_utf8()].parse::<i64>()
        {
            match last {
                'd' => {
                    total += n * 86_400;
                    matched = true;
                }
                'h' => {
                    total += n * 3_600;
                    matched = true;
                }
                'm' => {
                    total += n * 60;
                    matched = true;
                }
                's' => {
                    total += n;
                    matched = true;
                }
                _ => {}
            }
            i += 1;
            continue;
        }
        // Spaced Turkish/English pair: `2 sa`, `15 dk`, `3 gün`, `2 hours`, `15 min`
        if tok.bytes().all(|b| b.is_ascii_digit())
            && !tok.is_empty()
            && let Ok(n) = tok.parse::<i64>()
            && i + 1 < tokens.len()
        {
            let unit = tokens[i + 1].trim_matches(|c: char| !c.is_alphabetic());
            let mult = match unit {
                "d" | "day" | "days" | "gün" | "gun" => Some(86_400),
                "h" | "hr" | "hrs" | "hour" | "hours" | "sa" | "saat" => Some(3_600),
                "m" | "min" | "mins" | "minute" | "minutes" | "dk" | "dakika" => Some(60),
                _ => None,
            };
            if let Some(m) = mult {
                total += n * m;
                matched = true;
                i += 2;
                continue;
            }
        }
        i += 1;
    }
    (matched && total > 0).then_some(total)
}

/// Extract a reset timestamp (Unix epoch seconds) from a `/usage` reset line.
/// Supports:
/// - Relative: `Resets in 2h 15m`, `2 sa 15 dk sonra sıfırlanır`
/// - Time-of-day: `Resets 3pm`, `Resets 3:30pm (UTC)`, `Resets 15:30 (Europe/Istanbul)`
/// - Date + time: `Resets Oct 12, 4pm`, `Resets Jan 15 at 2:30pm (UTC)`, `12 Eki 16:00`
fn extract_reset_epoch_from_line(
    line: &str,
    now_epoch: i64,
    default_tz_offset_secs: i64,
) -> Option<i64> {
    let lower = line.to_ascii_lowercase();
    let is_reset_line = lower.contains("reset")
        || lower.contains("sıfırlan")
        || lower.contains("sifirlan")
        || lower.contains("yenilen");
    if !is_reset_line {
        return None;
    }

    // 1. Relative countdown ("Resets in 2h 15m" / "2 sa 15 dk sonra sıfırlanır")
    if (lower.contains(" in ") || lower.contains("sonra"))
        && let Some(delta) = parse_relative_duration_secs(&lower)
    {
        return Some(now_epoch.saturating_add(delta));
    }

    let tz_offset = if lower.contains("(utc)") || lower.contains("(gmt)") || lower.contains(" utc") {
        0
    } else {
        default_tz_offset_secs
    };

    let tokens: Vec<&str> = line.split_whitespace().collect();
    // Look for optional Month + Day (`Oct 12` or `12 Eki`) and optional clock time (`4pm` / `16:00`).
    let mut found_month_day: Option<(u32, u32)> = None;
    let mut found_hm: Option<(u32, u32)> = None;

    for i in 0..tokens.len() {
        let tok = tokens[i];
        if found_hm.is_none()
            && let Some(hm) = parse_clock_hm(tok)
        {
            found_hm = Some(hm);
            continue;
        }
        // Handle `4 pm` separated by space
        if found_hm.is_none()
            && i + 1 < tokens.len()
            && matches!(
                tokens[i + 1]
                    .trim_matches(|c: char| !c.is_ascii_alphanumeric())
                    .to_ascii_lowercase()
                    .as_str(),
                "am" | "pm"
            )
        {
            let combined = format!(
                "{}{}",
                tok.trim_matches(|c: char| !c.is_ascii_digit() && c != ':'),
                tokens[i + 1].trim_matches(|c: char| !c.is_ascii_alphanumeric())
            );
            if let Some(hm) = parse_clock_hm(&combined) {
                found_hm = Some(hm);
                continue;
            }
        }
        if found_month_day.is_none()
            && let Some(month) = parse_month_name(tok)
        {
            // `Oct 12`
            if i + 1 < tokens.len() {
                let next_d = tokens[i + 1]
                    .trim_matches(|c: char| !c.is_ascii_digit())
                    .parse::<u32>()
                    .ok();
                if let Some(d) = next_d.filter(|d| (1..=31).contains(d)) {
                    found_month_day = Some((month, d));
                    continue;
                }
            }
            // `12 Eki`
            if i > 0 {
                let prev_d = tokens[i - 1]
                    .trim_matches(|c: char| !c.is_ascii_digit())
                    .parse::<u32>()
                    .ok();
                if let Some(d) = prev_d.filter(|d| (1..=31).contains(d)) {
                    found_month_day = Some((month, d));
                }
            }
        }
    }

    let local_now = now_epoch.saturating_add(tz_offset);
    let today_days = local_now.div_euclid(86_400);
    let (now_year, _, _) = civil_from_days(today_days);

    if let Some((month, day)) = found_month_day {
        let (h, m) = found_hm.unwrap_or((0, 0));
        let mut candidate_days = days_from_civil(now_year, month, day);
        let mut candidate_epoch =
            candidate_days * 86_400 + i64::from(h) * 3_600 + i64::from(m) * 60 - tz_offset;
        // If that calendar date already passed by more than 12h, roll over to next year (Dec -> Jan).
        if candidate_epoch + 43_200 < now_epoch {
            candidate_days = days_from_civil(now_year + 1, month, day);
            candidate_epoch =
                candidate_days * 86_400 + i64::from(h) * 3_600 + i64::from(m) * 60 - tz_offset;
        }
        return Some(candidate_epoch);
    }

    if let Some((h, m)) = found_hm {
        let mut candidate =
            today_days * 86_400 + i64::from(h) * 3_600 + i64::from(m) * 60 - tz_offset;
        if candidate <= now_epoch {
            candidate += 86_400;
        }
        return Some(candidate);
    }

    None
}

/// Parse Claude CLI `/usage` screen grid lines into a numeric-only [`ClaudeQuotaSummary`].
///
/// Returns `None` if neither a 5-hour session window nor a 7-day weekly window percentage could
/// be extracted. Never stores account identity, plan labels, email, or raw screen lines.
pub fn parse_claude_usage_screen(
    lines: &[String],
    now_epoch: i64,
    tz_offset_secs: i64,
) -> Option<ClaudeQuotaSummary> {
    let mut active_bucket: Option<WindowBucket> = None;
    let mut five_hour_pct: Option<f64> = None;
    let mut five_hour_reset: Option<i64> = None;
    let mut seven_day_primary_pct: Option<f64> = None;
    let mut seven_day_primary_reset: Option<i64> = None;
    let mut seven_day_fallback_pct: Option<f64> = None;
    let mut seven_day_fallback_reset: Option<i64> = None;

    for raw in lines {
        let line = raw.trim();
        if line.is_empty() {
            continue;
        }
        let lower = line.to_ascii_lowercase();
        if let Some(bucket) = classify_heading(&lower) {
            active_bucket = Some(bucket);
        }
        let Some(bucket) = active_bucket else {
            continue;
        };
        if bucket == WindowBucket::ExtraUsage {
            continue;
        }

        if let Some(used_pct) = extract_used_pct_from_line(line) {
            match bucket {
                WindowBucket::FiveHour if five_hour_pct.is_none() => {
                    five_hour_pct = Some(used_pct);
                }
                WindowBucket::SevenDayPrimary if seven_day_primary_pct.is_none() => {
                    seven_day_primary_pct = Some(used_pct);
                }
                WindowBucket::SevenDayModelSpecific if seven_day_fallback_pct.is_none() => {
                    seven_day_fallback_pct = Some(used_pct);
                }
                _ => {}
            }
        }

        if let Some(reset_ts) = extract_reset_epoch_from_line(line, now_epoch, tz_offset_secs) {
            match bucket {
                WindowBucket::FiveHour if five_hour_reset.is_none() => {
                    five_hour_reset = Some(reset_ts);
                }
                WindowBucket::SevenDayPrimary if seven_day_primary_reset.is_none() => {
                    seven_day_primary_reset = Some(reset_ts);
                }
                WindowBucket::SevenDayModelSpecific if seven_day_fallback_reset.is_none() => {
                    seven_day_fallback_reset = Some(reset_ts);
                }
                _ => {}
            }
        }
    }

    let five_hour = five_hour_pct.map(|u| {
        QuotaWindow::from_used_pct(u, five_hour_reset, Some(FIVE_HOUR_MINUTES))
    });
    let seven_day = seven_day_primary_pct
        .map(|u| QuotaWindow::from_used_pct(u, seven_day_primary_reset, Some(SEVEN_DAY_MINUTES)))
        .or_else(|| {
            seven_day_fallback_pct.map(|u| {
                QuotaWindow::from_used_pct(u, seven_day_fallback_reset, Some(SEVEN_DAY_MINUTES))
            })
        });

    if five_hour.is_none() && seven_day.is_none() {
        return None;
    }

    Some(ClaudeQuotaSummary {
        five_hour,
        seven_day,
        updated_at_epoch: Some(now_epoch),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_standard_english_claude_usage_screen_without_leaking_identity() {
        // 2026-12-21 12:00:00 UTC
        let now = crate::time::parse_iso8601_epoch("2026-12-21T12:00:00Z").unwrap();
        let fixture: Vec<String> = vec![
            " Settings: Status   Config   Usage ".into(),
            " Account: CANARY_EMAIL_SECRET@example.invalid (Max 20x) ".into(),
            " Org: CANARY_ORG_SECRET_999 ".into(),
            "".into(),
            " Current session ".into(),
            " ████████████████░░░░░░░░░░░░░░░░░░░░  42% used ".into(),
            " Resets 3pm (UTC) ".into(),
            "".into(),
            " Current week (all models) ".into(),
            " ████████████████████████████░░░░░░░░  76% used ".into(),
            " Resets Dec 25, 11:00am (UTC) ".into(),
            "".into(),
            " Current week (Sonnet only) ".into(),
            " ███░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░░  12% used ".into(),
            " Resets Dec 25, 11:00am (UTC) ".into(),
            "".into(),
            " Extra usage ".into(),
            " $12.00 / $50.00 spent · 24% used ".into(),
        ];

        let summary = parse_claude_usage_screen(&fixture, now, 3 * 3600).expect("parsed");
        let fh = summary.five_hour.as_ref().expect("5h");
        assert_eq!(fh.used_pct_tenths, Some(420));
        assert_eq!(fh.remaining_pct, Some(58));
        assert_eq!(
            fh.resets_at_epoch,
            crate::time::parse_iso8601_epoch("2026-12-21T15:00:00Z")
        );

        let sd = summary.seven_day.as_ref().expect("7d");
        // Must pick "all models" (76%), NOT Sonnet-only (12%) or Extra usage (24%).
        assert_eq!(sd.used_pct_tenths, Some(760));
        assert_eq!(sd.remaining_pct, Some(24));
        assert_eq!(
            sd.resets_at_epoch,
            crate::time::parse_iso8601_epoch("2026-12-25T11:00:00Z")
        );

        // Privacy guarantee: debug output contains zero account/email/org strings.
        let dump = format!("{summary:?}");
        assert!(!dump.contains("CANARY_EMAIL_SECRET"));
        assert!(!dump.contains("CANARY_ORG_SECRET"));
    }

    #[test]
    fn parses_remaining_wording_turkish_and_relative_reset_variants() {
        let now = 1_800_000_000i64;
        let fixture: Vec<String> = vec![
            "5 saatlik oturum limiti: %68 kullanıldı".into(),
            "2 sa 15 dk sonra sıfırlanır".into(),
            "Haftalık limit: %35 kalan".into(),
            "Resets in 3d 4h".into(),
        ];
        let summary = parse_claude_usage_screen(&fixture, now, 0).expect("parsed tr/relative");
        let fh = summary.five_hour.unwrap();
        assert_eq!(fh.used_pct_tenths, Some(680));
        assert_eq!(fh.remaining_pct, Some(32));
        assert_eq!(fh.resets_at_epoch, Some(now + 2 * 3600 + 15 * 60));

        let sd = summary.seven_day.unwrap();
        assert_eq!(sd.used_pct_tenths, Some(650));
        assert_eq!(sd.remaining_pct, Some(35));
        assert_eq!(sd.resets_at_epoch, Some(now + 3 * 86_400 + 4 * 3600));
    }

    #[test]
    fn parses_single_line_compact_and_year_rollover_reset() {
        // Dec 30 2026 -> reset Jan 4 2027
        let now = crate::time::parse_iso8601_epoch("2026-12-30T18:00:00Z").unwrap();
        let fixture: Vec<String> = vec![
            "Current session  100% used  Resets in 45m".into(),
            "Weekly  19.5% left  Resets Jan 4, 2:30pm (UTC)".into(),
        ];
        let summary = parse_claude_usage_screen(&fixture, now, 0).expect("parsed compact");
        let fh = summary.five_hour.unwrap();
        assert_eq!(fh.used_pct_tenths, Some(1000));
        assert_eq!(fh.remaining_pct, Some(0));
        assert_eq!(fh.resets_at_epoch, Some(now + 45 * 60));

        let sd = summary.seven_day.unwrap();
        assert_eq!(sd.used_pct_tenths, Some(805));
        assert_eq!(sd.remaining_pct, Some(20));
        assert_eq!(
            sd.resets_at_epoch,
            crate::time::parse_iso8601_epoch("2027-01-04T14:30:00Z")
        );
    }

    #[test]
    fn detects_trust_prompt_auth_prompt_and_ready_states_accurately() {
        let trust: Vec<String> = vec![
            "Quick safety check: Is this a project you created?".into(),
            "Do you trust the files in this folder?".into(),
            "❯ 1. Yes, proceed".into(),
        ];
        assert_eq!(
            detect_claude_probe_screen_state(&trust),
            ClaudeUsageScreenState::TrustPrompt
        );

        let auth: Vec<String> = vec![
            "Welcome to Claude Code".into(),
            "Select login method:".into(),
            "❯ 1. Claude account with subscription".into(),
        ];
        assert_eq!(
            detect_claude_probe_screen_state(&auth),
            ClaudeUsageScreenState::AuthPrompt
        );

        let ready: Vec<String> = vec![
            "Claude Code v2.1.318".into(),
            "❯ ".into(),
            "  ? for shortcuts".into(),
        ];
        assert_eq!(
            detect_claude_probe_screen_state(&ready),
            ClaudeUsageScreenState::Ready
        );

        let loading: Vec<String> = vec!["Loading...".into()];
        assert_eq!(
            detect_claude_probe_screen_state(&loading),
            ClaudeUsageScreenState::Loading
        );
    }

    #[test]
    fn returns_none_on_unrelated_or_empty_screen() {
        let noise: Vec<String> = vec!["Hello world 50% done".into(), "No quota here".into()];
        assert!(parse_claude_usage_screen(&noise, 1_800_000_000, 0).is_none());
    }
}
