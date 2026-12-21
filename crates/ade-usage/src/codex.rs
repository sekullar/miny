//! Codex CLI local rollout reader (bounded reverse-tail scan, zero-allocation field-selective scanner).
//!
//! Source priority: `MINY_CODEX_HOME` -> `CODEX_HOME` -> `~\.codex` -> Orca account homes.
//! Never loads an entire rollout file into memory and never allocates or stores chat content.

use std::{
    env,
    fs::{self, File},
    io::{self, Read, Seek, SeekFrom},
    path::{Path, PathBuf},
    time::SystemTime,
};

use crate::{
    json::{JsonError, JsonScanner, ScanStats},
    time::system_time_to_epoch,
    types::{CodexSnapshot, QuotaWindow},
};

/// Default maximum bytes scanned backward from EOF (`1 MiB`) to protect against GB-sized logs.
pub const DEFAULT_TAIL_MAX_BYTES: usize = 1024 * 1024;
const CHUNK_SIZE: usize = 64 * 1024;

/// Resolve Codex home directory in required priority order:
/// `MINY_CODEX_HOME` -> `CODEX_HOME` -> `~\.codex`.
pub fn resolve_codex_home() -> Option<PathBuf> {
    let explicit = resolve_codex_home_from(
        env::var_os("MINY_CODEX_HOME"),
        env::var_os("CODEX_HOME"),
        env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")),
    );
    if let Some(home) = explicit.filter(|home| find_latest_rollout(home).is_some()) {
        return Some(home);
    }
    let appdata = env::var_os("APPDATA").map(PathBuf::from)?;
    discover_latest_orca_codex_home(&appdata.join("orca").join("codex-accounts"))
}

/// Return the account home containing the newest rollout, examining only sessions metadata.
/// The selected path is internal and must never be included in diagnostics or UI text.
pub fn discover_latest_orca_codex_home(accounts_dir: &Path) -> Option<PathBuf> {
    let entries = fs::read_dir(accounts_dir).ok()?;
    let mut best: Option<(SystemTime, PathBuf)> = None;
    for entry in entries.flatten() {
        let home = entry.path().join("home");
        let Some(rollout) = find_latest_rollout(&home) else {
            continue;
        };
        let modified = fs::metadata(&rollout)
            .and_then(|meta| meta.modified())
            .unwrap_or(SystemTime::UNIX_EPOCH);
        if best.as_ref().is_none_or(|(time, _)| modified > *time) {
            best = Some((modified, home));
        }
    }
    best.map(|(_, home)| home)
}

pub(crate) fn resolve_codex_home_from(
    miny_codex_home: Option<std::ffi::OsString>,
    codex_home: Option<std::ffi::OsString>,
    user_home: Option<std::ffi::OsString>,
) -> Option<PathBuf> {
    if let Some(v) = miny_codex_home
        && !v.is_empty()
    {
        return Some(PathBuf::from(v));
    }
    if let Some(v) = codex_home
        && !v.is_empty()
    {
        return Some(PathBuf::from(v));
    }
    let home = user_home.filter(|v| !v.is_empty())?;
    Some(PathBuf::from(home).join(".codex"))
}

/// Locate the most recently modified `rollout-*.jsonl` under `<codex_home>/sessions`.
/// Only inspects directory metadata and `rollout-*.jsonl` filenames; never opens auth/config files.
pub fn find_latest_rollout(codex_home: &Path) -> Option<PathBuf> {
    let sessions_dir = codex_home.join("sessions");
    if !sessions_dir.is_dir() {
        return None;
    }
    let mut best: Option<(SystemTime, PathBuf)> = None;
    scan_rollout_dir(&sessions_dir, 0, &mut best);
    best.map(|(_, path)| path)
}

fn scan_rollout_dir(dir: &Path, depth: usize, best: &mut Option<(SystemTime, PathBuf)>) {
    if depth > 4 {
        return;
    }
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let Ok(file_type) = entry.file_type() else {
            continue;
        };
        let path = entry.path();
        if file_type.is_dir() {
            scan_rollout_dir(&path, depth + 1, best);
        } else if file_type.is_file() {
            let name = entry.file_name();
            let Some(name_str) = name.to_str() else {
                continue;
            };
            if !name_str.starts_with("rollout-") || !name_str.ends_with(".jsonl") {
                continue;
            }
            let Ok(meta) = entry.metadata() else {
                continue;
            };
            let modified = meta.modified().unwrap_or(SystemTime::UNIX_EPOCH);
            let is_newer = match best {
                None => true,
                Some((prev_time, prev_path)) => {
                    modified > *prev_time || (modified == *prev_time && path > *prev_path)
                }
            };
            if is_newer {
                *best = Some((modified, path));
            }
        }
    }
}

/// Read the latest `token_count` / `rate_limits` numeric snapshot by scanning backward from EOF
/// up to `max_bytes`. Never loads the full file into memory.
pub fn read_rollout_tail(path: &Path, max_bytes: usize) -> io::Result<Option<CodexSnapshot>> {
    let mut file = File::open(path)?;
    let meta = file.metadata()?;
    let file_len = meta.len();
    if file_len == 0 {
        return Ok(None);
    }
    let file_mtime = meta.modified().ok().and_then(system_time_to_epoch);

    let budget = (max_bytes as u64).min(file_len);
    let stop_offset = file_len - budget;
    let mut cursor = file_len;
    let mut carry_tail: Vec<u8> = Vec::new();
    let mut is_very_last_line = true;

    let mut snap = CodexSnapshot::default();
    let mut found_any_token_count = false;

    while cursor > stop_offset {
        let read_len = ((cursor - stop_offset) as usize).min(CHUNK_SIZE);
        let start = cursor - read_len as u64;
        file.seek(SeekFrom::Start(start))?;
        let mut chunk = vec![0u8; read_len];
        file.read_exact(&mut chunk)?;
        cursor = start;

        let mut combined = chunk;
        combined.extend_from_slice(&carry_tail);
        carry_tail.clear();

        let reached_bof = cursor == 0;
        let mut parts = combined.rsplit(|&b| b == b'\n');

        // Split out the leftmost slice: if we haven't reached BOF, it may be a partial line
        // that continues into the previous chunk.
        let mut lines_rev: Vec<&[u8]> = parts.by_ref().collect();
        if !reached_bof
            && let Some(leftmost) = lines_rev.pop()
        {
            carry_tail = leftmost.to_vec();
        }

        for raw_line in lines_rev {
            let line = trim_ascii_ws(raw_line);
            if line.is_empty() {
                continue;
            }
            let was_last = is_very_last_line;
            is_very_last_line = false;

            if process_rollout_line(line, was_last, &mut snap) {
                found_any_token_count = true;
                if snap.primary_quota.is_some() && snap.context_remaining_pct.is_some() {
                    if snap.updated_at_epoch.is_none() {
                        snap.updated_at_epoch = snap.event_timestamp_epoch.or(file_mtime);
                    }
                    return Ok(Some(snap));
                }
            }
        }
    }

    // If the stop offset landed at byte 0 and there is a remaining line in `carry_tail`, process it.
    if cursor == 0 && !carry_tail.is_empty() {
        let line = trim_ascii_ws(&carry_tail);
        if !line.is_empty() && process_rollout_line(line, is_very_last_line, &mut snap) {
            found_any_token_count = true;
        }
    }

    if found_any_token_count {
        if snap.updated_at_epoch.is_none() {
            snap.updated_at_epoch = snap.event_timestamp_epoch.or(file_mtime);
        }
        Ok(Some(snap))
    } else {
        Ok(None)
    }
}

/// Convenience helper: find the latest rollout under `codex_home` and parse its tail.
pub fn read_latest_codex_snapshot(codex_home: &Path) -> Option<CodexSnapshot> {
    let path = find_latest_rollout(codex_home)?;
    read_rollout_tail(&path, DEFAULT_TAIL_MAX_BYTES)
        .ok()
        .flatten()
}

fn trim_ascii_ws(mut slice: &[u8]) -> &[u8] {
    while let Some(&first) = slice.first() {
        if matches!(first, b' ' | b'\t' | b'\r' | b'\n') {
            slice = &slice[1..];
        } else {
            break;
        }
    }
    while let Some(&last) = slice.last() {
        if matches!(last, b' ' | b'\t' | b'\r' | b'\n') {
            slice = &slice[..slice.len() - 1];
        } else {
            break;
        }
    }
    slice
}

#[derive(Default)]
struct ScannedTokenCountEvent {
    is_event_msg: bool,
    payload_is_token_count: bool,
    event_ts: Option<i64>,
    model_context_window: Option<u64>,
    last_input_tokens: Option<u64>,
    primary_quota: Option<QuotaWindow>,
    secondary_quota: Option<QuotaWindow>,
}

fn scan_codex_rate_limit(
    scanner: &mut JsonScanner<'_>,
    depth: usize,
) -> Result<Option<QuotaWindow>, JsonError> {
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        scanner.skip_value(depth)?;
        return Ok(None);
    }
    let mut used: Option<f64> = None;
    let mut resets_at: Option<i64> = None;
    let mut window_minutes: Option<u32> = None;
    let mut limit_window_secs: Option<u64> = None;

    scanner.scan_object(depth, |key, s| match key {
        Some("used_percent") | Some("used_percentage") => {
            if let Some(v) = s.read_f64_or_skip(depth + 1)? {
                used = Some(v);
            }
            Ok(true)
        }
        Some("resets_at") | Some("reset_at") => {
            if let Some(ts) = s.read_timestamp_epoch_or_skip(depth + 1)? {
                resets_at = Some(ts);
            }
            Ok(true)
        }
        Some("window_minutes") => {
            if let Some(v) = s.read_u64_or_skip(depth + 1)? {
                window_minutes = u32::try_from(v).ok();
            }
            Ok(true)
        }
        Some("limit_window_seconds") => {
            if let Some(v) = s.read_u64_or_skip(depth + 1)? {
                limit_window_secs = Some(v);
            }
            Ok(true)
        }
        _ => Ok(false),
    })?;

    let win = window_minutes.or_else(|| limit_window_secs.and_then(|s| u32::try_from(s / 60).ok()));
    Ok(used.map(|u| QuotaWindow::from_used_pct(u, resets_at, win)))
}

fn scan_rollout_line_selective(
    text: &str,
) -> Result<(ScannedTokenCountEvent, ScanStats), JsonError> {
    let mut scanner = JsonScanner::new(text);
    let mut ev = ScannedTokenCountEvent::default();

    scanner.scan_object(0, |key, s| match key {
        Some("type") => {
            let mut buf = [0u8; 32];
            if let Some(len) = s.read_small_str_or_skip(1, &mut buf)? {
                ev.is_event_msg = &buf[..len] == b"event_msg";
            }
            Ok(true)
        }
        Some("timestamp") => {
            ev.event_ts = s.read_timestamp_epoch_or_skip(1)?;
            Ok(true)
        }
        Some("payload") => {
            s.skip_ws();
            if s.peek() == Some(b'{') {
                s.scan_object(1, |pk, ps| match pk {
                    Some("type") => {
                        let mut buf = [0u8; 32];
                        if let Some(len) = ps.read_small_str_or_skip(2, &mut buf)? {
                            ev.payload_is_token_count = &buf[..len] == b"token_count";
                        }
                        Ok(true)
                    }
                    Some("info") => {
                        ps.skip_ws();
                        if ps.peek() == Some(b'{') {
                            ps.scan_object(2, |ik, is| match ik {
                                Some("model_context_window") => {
                                    ev.model_context_window = is.read_u64_or_skip(3)?;
                                    Ok(true)
                                }
                                Some("last_token_usage") => {
                                    is.skip_ws();
                                    if is.peek() == Some(b'{') {
                                        // Per CODEX_VERI.md: read ONLY `input_tokens` (never add
                                        // `cached_input_tokens`, never use `total_token_usage`).
                                        is.scan_object(3, |uk, us| match uk {
                                            Some("input_tokens") => {
                                                ev.last_input_tokens = us.read_u64_or_skip(4)?;
                                                Ok(true)
                                            }
                                            _ => Ok(false),
                                        })?;
                                    } else {
                                        is.skip_value(3)?;
                                    }
                                    Ok(true)
                                }
                                _ => Ok(false),
                            })?;
                        } else {
                            ps.skip_value(2)?;
                        }
                        Ok(true)
                    }
                    Some("rate_limits") => {
                        ps.skip_ws();
                        if ps.peek() == Some(b'{') {
                            ps.scan_object(2, |rk, rs| match rk {
                                Some("primary") => {
                                    ev.primary_quota = scan_codex_rate_limit(rs, 3)?;
                                    Ok(true)
                                }
                                Some("secondary") => {
                                    ev.secondary_quota = scan_codex_rate_limit(rs, 3)?;
                                    Ok(true)
                                }
                                _ => Ok(false),
                            })?;
                        } else {
                            ps.skip_value(2)?;
                        }
                        Ok(true)
                    }
                    // Strictly skip prompt, auth, messages, and any other field without allocation.
                    _ => Ok(false),
                })?;
            } else {
                s.skip_value(1)?;
            }
            Ok(true)
        }
        _ => Ok(false),
    })?;

    scanner.finish()?;
    Ok((ev, scanner.stats()))
}

#[cfg(test)]
pub(crate) fn scan_rollout_line_for_test(
    text: &str,
) -> Result<(bool, ScanStats), JsonError> {
    let (ev, stats) = scan_rollout_line_selective(text)?;
    Ok((ev.is_event_msg && ev.payload_is_token_count, stats))
}

/// Inspect a single JSONL line from the rollout tail using the zero-allocation streaming scanner.
/// Returns `true` if a valid `token_count` event contributed data to `snap`.
fn process_rollout_line(line: &[u8], is_last_line: bool, snap: &mut CodexSnapshot) -> bool {
    let Ok(text) = std::str::from_utf8(line) else {
        snap.parse_errors += 1;
        return false;
    };

    // Detect truncated/malformed trailing line (live write mid-flush) even before token_count filter.
    if is_last_line && (!text.starts_with('{') || !text.ends_with('}')) {
        snap.parse_errors += 1;
        return false;
    }

    // Privacy & performance pre-filter: never scan chat/message/tool lines!
    if !text.contains("\"token_count\"") {
        return false;
    }

    let Ok((ev, _stats)) = scan_rollout_line_selective(text) else {
        snap.parse_errors += 1;
        return false;
    };

    if !ev.is_event_msg || !ev.payload_is_token_count {
        return false;
    }

    let mut contributed = false;

    if snap.context_remaining_pct.is_none()
        && let Some(window) = ev.model_context_window
        && window > 0
        && let Some(input_tokens) = ev.last_input_tokens
    {
        let ratio = (input_tokens as f64) / (window as f64);
        let remaining = ((1.0 - ratio) * 100.0).round().clamp(0.0, 100.0) as u8;
        snap.context_window_size = Some(window);
        snap.last_input_tokens = Some(input_tokens);
        snap.context_remaining_pct = Some(remaining);
        contributed = true;
    }

    if snap.primary_quota.is_none()
        && let Some(primary) = ev.primary_quota
    {
        snap.primary_quota = Some(primary);
        contributed = true;
    }
    if snap.secondary_quota.is_none()
        && let Some(secondary) = ev.secondary_quota
    {
        snap.secondary_quota = Some(secondary);
        contributed = true;
    }

    if contributed && snap.event_timestamp_epoch.is_none() {
        snap.event_timestamp_epoch = ev.event_ts;
        snap.updated_at_epoch = ev.event_ts;
    }

    contributed
}
