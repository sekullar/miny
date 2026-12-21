//! Read-only numeric live check for local Claude session status files and latest Codex rollout.
//!
//! Strictly prints ONLY aggregate counts, status enum totals, and numeric percentages/windows.
//! Never prints paths, PIDs, session IDs, chat text, or account/identity data.

use ade_usage::{
    ClaudeRuntimeStatus, default_claude_sessions_dir, read_claude_sessions_dir,
    read_latest_codex_snapshot, resolve_codex_home,
};

fn main() {
    match default_claude_sessions_dir() {
        Some(dir) if dir.is_dir() => {
            let states = read_claude_sessions_dir(&dir);
            let mut busy = 0usize;
            let mut idle = 0usize;
            let mut waiting = 0usize;
            let mut unknown = 0usize;
            let mut with_ts = 0usize;
            for st in states.values() {
                match st.status {
                    ClaudeRuntimeStatus::Busy => busy += 1,
                    ClaudeRuntimeStatus::Idle => idle += 1,
                    ClaudeRuntimeStatus::Waiting => waiting += 1,
                    ClaudeRuntimeStatus::Unknown => unknown += 1,
                }
                if st.status_updated_at_epoch.is_some() {
                    with_ts += 1;
                }
            }
            println!(
                "claude_sessions: count={} busy={} idle={} waiting={} unknown={} with_ts={}",
                states.len(),
                busy,
                idle,
                waiting,
                unknown,
                with_ts
            );
        }
        _ => println!("claude_sessions: dir_unavailable"),
    }

    match resolve_codex_home() {
        Some(home) if home.is_dir() => match read_latest_codex_snapshot(&home) {
            Some(snap) => {
                let primary_rem = snap.primary_quota.as_ref().and_then(|q| q.remaining_pct);
                let window_min = snap.primary_quota.as_ref().and_then(|q| q.window_minutes);
                let has_reset = snap
                    .primary_quota
                    .as_ref()
                    .is_some_and(|q| q.resets_at_epoch.is_some());
                println!(
                    "codex_rollout: parsed=true primary_remaining_pct={:?} window_minutes={:?} has_reset={} context_remaining_pct={:?} has_ts={} parse_errors={}",
                    primary_rem,
                    window_min,
                    has_reset,
                    snap.context_remaining_pct,
                    snap.updated_at_epoch.is_some(),
                    snap.parse_errors
                );
            }
            None => println!("codex_rollout: parsed=false"),
        },
        _ => println!("codex_rollout: dir_unavailable"),
    }
}
