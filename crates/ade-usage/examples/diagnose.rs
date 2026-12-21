//! Privacy-safe local quota source diagnostics. Prints booleans, counts, ages and field presence.
use std::{fs, path::Path};

use ade_usage::{default_status_dir, find_latest_rollout, read_rollout_tail, read_status_dir,
    resolve_agy_bin, resolve_codex_home, DEFAULT_TAIL_MAX_BYTES};

fn age_secs(time: Option<i64>) -> String {
    time.map(|t| ade_usage::now_epoch_secs().saturating_sub(t).max(0).to_string())
        .unwrap_or_else(|| "unknown".into())
}

fn count_rollouts(dir: &Path, depth: u8) -> usize {
    if depth > 4 { return 0; }
    let Ok(entries) = fs::read_dir(dir) else { return 0; };
    entries.flatten().map(|entry| {
        let path = entry.path();
        if path.is_dir() { count_rollouts(&path, depth + 1) }
        else if path.file_name().and_then(|n| n.to_str()).is_some_and(|n| n.starts_with("rollout-") && n.ends_with(".jsonl")) { 1 }
        else { 0 }
    }).sum()
}

fn main() {
    let status_dir = default_status_dir();
    let source_exists = status_dir.is_dir();
    let file_count = fs::read_dir(&status_dir).ok().into_iter().flatten().flatten()
        .filter(|e| e.path().extension().is_some_and(|ext| ext == "json")).count();
    let (claude, sessions) = read_status_dir(&status_dir);
    let parsed = usize::from(claude.is_some()) + sessions.len();
    let newest = claude.as_ref().and_then(|s| s.updated_at_epoch)
        .into_iter().chain(sessions.values().filter_map(|s| s.updated_at_epoch)).max();
    println!("claude source_exists={source_exists} files={file_count} parsed_records={parsed} newest_age_secs={} five_hour_present={} seven_day_present={}", age_secs(newest), claude.as_ref().is_some_and(|s| s.five_hour.is_some()), claude.as_ref().is_some_and(|s| s.seven_day.is_some()));

    let codex_home = resolve_codex_home();
    let latest = codex_home.as_deref().and_then(find_latest_rollout);
    let source_kind = codex_home.as_ref().map_or("none", |home| {
        if std::env::var_os("APPDATA").map(std::path::PathBuf::from)
            .is_some_and(|appdata| home.starts_with(appdata.join("orca").join("codex-accounts"))) {
            "orca"
        } else { "standard" }
    });
    let count = codex_home.as_deref().map_or(0, |p| count_rollouts(&p.join("sessions"), 0));
    let parsed_codex = latest.as_deref().and_then(|p| read_rollout_tail(p, DEFAULT_TAIL_MAX_BYTES).ok().flatten());
    let codex_age = parsed_codex.as_ref().and_then(|s| s.updated_at_epoch);
    println!("codex source_exists={} source_kind={source_kind} files={count} parse_ok={} newest_age_secs={} primary_quota_present={} secondary_quota_present={}", codex_home.as_ref().is_some_and(|p| p.is_dir()), parsed_codex.is_some(), age_secs(codex_age), parsed_codex.as_ref().is_some_and(|s| s.primary_quota.is_some()), parsed_codex.as_ref().is_some_and(|s| s.secondary_quota.is_some()));

    // The diagnostic intentionally checks only executable availability; it never launches agy.
    println!("agy executable_found={} source_files=0 parsed=0", resolve_agy_bin().is_some());
}
