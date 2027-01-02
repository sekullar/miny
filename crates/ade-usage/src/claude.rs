//! Claude Code usage, context, runtime status, and per-session `--settings` helpers.
//!
//! Privacy invariant: ONLY numeric, quota, model display name, PID, and runtime status fields
//! are extracted via a zero-allocation streaming JSON scanner. Chat content, prompt text,
//! transcripts, session IDs, credentials, user settings, and paths are never read or stored.

use std::{
    collections::BTreeMap,
    env,
    fs::{self, File},
    io::Read,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
};

use crate::{
    json::{self, JsonError, JsonScanner, ScanStats},
    time::system_time_to_epoch,
    types::{
        ClaudeContext, ClaudeQuotaSummary, ClaudeRuntimeStatus, ClaudeSessionState,
        ClaudeSessionUsage, ClaudeStatusSnapshot, QuotaWindow,
    },
};

const FIVE_HOUR_MINUTES: u32 = 300;
const SEVEN_DAY_MINUTES: u32 = 10_080;
const MAX_MODEL_DISPLAY_NAME_CHARS: usize = 96;

/// Maximum permitted size for a `~/.claude/sessions/<pid>.json` file (256 KiB).
/// Larger files are ignored ("veri yok") without reading them into memory.
pub const MAX_CLAUDE_SESSION_FILE_BYTES: usize = 256 * 1024;

/// Maximum permitted size for a projected statusLine file in Miny's status directory (512 KiB).
pub const MAX_STATUSLINE_FILE_BYTES: usize = 512 * 1024;

static SETTINGS_FILE_SEQ: AtomicU64 = AtomicU64::new(0);

/// Default directory where `miny-status` writes per-session projected statusLine JSON files.
pub fn default_status_dir() -> PathBuf {
    if let Some(dir) = env::var_os("MINY_STATUS_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    if let Some(local) = env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("Miny").join("status");
    }
    if let Some(xdg) = env::var_os("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("Miny").join("status");
    }
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("Miny")
            .join("status");
    }
    env::temp_dir().join("Miny").join("status")
}

/// Default directory for Miny's temporary per-session Claude `--settings` files.
pub fn default_temp_settings_dir() -> PathBuf {
    if let Some(dir) = env::var_os("MINY_SETTINGS_TMP_DIR")
        && !dir.is_empty()
    {
        return PathBuf::from(dir);
    }
    #[cfg(windows)]
    if let Some(local) = env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("Miny").join("tmp");
    }
    env::temp_dir().join("Miny").join("tmp")
}

/// Default read-only directory containing Claude's live `~/.claude/sessions/<pid>.json` files.
pub fn default_claude_sessions_dir() -> Option<PathBuf> {
    if let Some(dir) = env::var_os("MINY_CLAUDE_SESSIONS_DIR")
        && !dir.is_empty()
    {
        return Some(PathBuf::from(dir));
    }
    let home = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME"))?;
    Some(PathBuf::from(home).join(".claude").join("sessions"))
}

/// Locate a Miny helper executable (`name`, with `.exe` appended on Windows) without
/// downloading or modifying user files.
pub fn resolve_helper_bin(name: &str, env_var: &str) -> Option<PathBuf> {
    if let Some(override_val) = env::var_os(env_var) {
        let p = PathBuf::from(override_val);
        return p.is_file().then_some(p);
    }

    let bin_name = if cfg!(windows) {
        format!("{name}.exe")
    } else {
        name.to_owned()
    };

    if let Ok(exe) = env::current_exe()
        && let Some(parent) = exe.parent()
    {
        let sibling = parent.join(&bin_name);
        if sibling.is_file() {
            return Some(sibling);
        }
        // Installed layout: helpers live in a `bin` subfolder next to the main executable so the
        // install folder contains a single top-level executable.
        let in_bin = parent.join("bin").join(&bin_name);
        if in_bin.is_file() {
            return Some(in_bin);
        }
        // During `cargo test`, test binaries live in `target/.../deps/`; check parent dir too.
        if let Some(grandparent) = parent.parent() {
            let up_sibling = grandparent.join(&bin_name);
            if up_sibling.is_file() {
                return Some(up_sibling);
            }
        }
    }

    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            let candidate = dir.join(&bin_name);
            if candidate.is_file() {
                return Some(candidate);
            }
        }
    }
    None
}

/// Locate the `miny-status` helper executable without downloading or modifying user files.
pub fn resolve_miny_status_bin() -> Option<PathBuf> {
    resolve_helper_bin("miny-status", "MINY_STATUS_BIN")
}

fn read_bounded_utf8(path: &Path, max_bytes: usize) -> Option<String> {
    let meta = fs::metadata(path).ok()?;
    if meta.len() > max_bytes as u64 {
        return None;
    }
    let file = File::open(path).ok()?;
    let mut buf = Vec::with_capacity((meta.len() as usize).min(max_bytes));
    file.take((max_bytes + 1) as u64).read_to_end(&mut buf).ok()?;
    if buf.len() > max_bytes {
        return None;
    }
    String::from_utf8(buf).ok()
}

fn scan_rate_limit_window(
    scanner: &mut JsonScanner<'_>,
    depth: usize,
    window_minutes: u32,
) -> Result<Option<QuotaWindow>, JsonError> {
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        scanner.skip_value(depth)?;
        return Ok(None);
    }
    let mut used: Option<f64> = None;
    let mut resets_at: Option<i64> = None;
    scanner.scan_object(depth, |key, s| match key {
        Some("used_percentage") | Some("utilization") => {
            if let Some(v) = s.read_f64_or_skip(depth + 1)? {
                used = Some(v);
            }
            Ok(true)
        }
        Some("resets_at") | Some("resetsAt") => {
            if let Some(ts) = s.read_timestamp_epoch_or_skip(depth + 1)? {
                resets_at = Some(ts);
            }
            Ok(true)
        }
        _ => Ok(false),
    })?;
    Ok(used.map(|u| QuotaWindow::from_used_pct(u, resets_at, Some(window_minutes))))
}

/// Parse a projected Claude statusLine JSON payload using a field-selective streaming scanner.
/// Missing or null fields stay `None`; disallowed fields are skipped without allocation.
pub fn parse_statusline_json(
    input: &str,
    fallback_updated_at_epoch: Option<i64>,
) -> Result<ClaudeStatusSnapshot, JsonError> {
    parse_statusline_json_with_stats(input, fallback_updated_at_epoch).map(|(snap, _)| snap)
}

pub(crate) fn parse_statusline_json_with_stats(
    input: &str,
    fallback_updated_at_epoch: Option<i64>,
) -> Result<(ClaudeStatusSnapshot, ScanStats), JsonError> {
    if input.len() > MAX_STATUSLINE_FILE_BYTES {
        return Err(JsonError {
            offset: 0,
            message: "statusLine payload exceeds size limit",
        });
    }
    let mut scanner = JsonScanner::new(input);
    let mut model_display_name: Option<String> = None;
    let mut context = ClaudeContext::default();
    let mut used_f: Option<f64> = None;
    let mut rem_f: Option<f64> = None;
    let mut five_hour: Option<QuotaWindow> = None;
    let mut seven_day: Option<QuotaWindow> = None;
    let mut json_updated_at: Option<i64> = None;

    scanner.scan_object(0, |key, s| match key {
        Some("updated_at") => {
            json_updated_at = s.read_timestamp_epoch_or_skip(1)?;
            Ok(true)
        }
        Some("model") => {
            s.skip_ws();
            if s.peek() == Some(b'{') {
                s.scan_object(1, |mk, ms| match mk {
                    Some("display_name") => {
                        model_display_name =
                            ms.read_bounded_string_or_skip(2, MAX_MODEL_DISPLAY_NAME_CHARS)?;
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
            } else {
                s.skip_value(1)?;
            }
            Ok(true)
        }
        Some("exceeds_200k_tokens") => {
            context.exceeds_200k_tokens = s.read_bool_or_skip(1)?;
            Ok(true)
        }
        Some("context_window") => {
            s.skip_ws();
            if s.peek() == Some(b'{') {
                s.scan_object(1, |ck, cs| match ck {
                    Some("context_window_size") => {
                        context.context_window_size = cs.read_u64_or_skip(2)?;
                        Ok(true)
                    }
                    Some("total_input_tokens") => {
                        context.total_input_tokens = cs.read_u64_or_skip(2)?;
                        Ok(true)
                    }
                    Some("total_output_tokens") => {
                        context.total_output_tokens = cs.read_u64_or_skip(2)?;
                        Ok(true)
                    }
                    Some("used_percentage") => {
                        used_f = cs.read_f64_or_skip(2)?;
                        Ok(true)
                    }
                    Some("remaining_percentage") => {
                        rem_f = cs.read_f64_or_skip(2)?;
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
            } else {
                s.skip_value(1)?;
            }
            Ok(true)
        }
        Some("rate_limits") => {
            s.skip_ws();
            if s.peek() == Some(b'{') {
                s.scan_object(1, |rk, rs| match rk {
                    Some("five_hour") => {
                        five_hour = scan_rate_limit_window(rs, 2, FIVE_HOUR_MINUTES)?;
                        Ok(true)
                    }
                    Some("seven_day") => {
                        seven_day = scan_rate_limit_window(rs, 2, SEVEN_DAY_MINUTES)?;
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
            } else {
                s.skip_value(1)?;
            }
            Ok(true)
        }
        // Strictly skip session_id, transcript_path, cwd, workspace, cost, and any other field.
        _ => Ok(false),
    })?;

    scanner.finish()?;

    context.used_pct = used_f.map(|v| v.round().clamp(0.0, 100.0) as u8);
    context.remaining_pct = rem_f
        .map(|v| v.round().clamp(0.0, 100.0) as u8)
        .or_else(|| used_f.map(|u| (100.0 - u).round().clamp(0.0, 100.0) as u8));

    Ok((
        ClaudeStatusSnapshot {
            model_display_name,
            context,
            five_hour,
            seven_day,
            updated_at_epoch: json_updated_at.or(fallback_updated_at_epoch),
        },
        scanner.stats(),
    ))
}

/// Parse `~/.claude/sessions/<pid>.json` via a zero-allocation streaming scanner, extracting ONLY
/// `pid`, `status`, and numeric timestamp while skipping all other strings/containers in-place.
pub fn parse_claude_session_file(input: &str) -> Result<ClaudeSessionState, JsonError> {
    parse_claude_session_file_with_stats(input).map(|(state, _)| state)
}

pub(crate) fn parse_claude_session_file_with_stats(
    input: &str,
) -> Result<(ClaudeSessionState, ScanStats), JsonError> {
    if input.len() > MAX_CLAUDE_SESSION_FILE_BYTES {
        return Err(JsonError {
            offset: 0,
            message: "Claude session file exceeds size limit",
        });
    }
    let mut scanner = JsonScanner::new(input);
    let mut pid_u64: Option<u64> = None;
    let mut status = ClaudeRuntimeStatus::Unknown;
    let mut status_updated_at: Option<i64> = None;
    let mut fallback_updated_at: Option<i64> = None;

    scanner.scan_object(0, |key, s| match key {
        Some("pid") => {
            pid_u64 = s.read_u64_or_skip(1)?;
            Ok(true)
        }
        Some("status") => {
            let mut buf = [0u8; 32];
            if let Some(len) = s.read_small_str_or_skip(1, &mut buf)?
                && let Ok(raw) = std::str::from_utf8(&buf[..len])
            {
                let t = raw.trim();
                status = if t.eq_ignore_ascii_case("busy") {
                    ClaudeRuntimeStatus::Busy
                } else if t.eq_ignore_ascii_case("idle") {
                    ClaudeRuntimeStatus::Idle
                } else if t.eq_ignore_ascii_case("waiting") {
                    ClaudeRuntimeStatus::Waiting
                } else {
                    ClaudeRuntimeStatus::Unknown
                };
            }
            Ok(true)
        }
        Some("statusUpdatedAt") => {
            status_updated_at = s.read_timestamp_epoch_or_skip(1)?;
            Ok(true)
        }
        Some("updatedAt") => {
            fallback_updated_at = s.read_timestamp_epoch_or_skip(1)?;
            Ok(true)
        }
        // Skip sessionId, cwd, name, waitingFor, and all other fields without allocating strings.
        _ => Ok(false),
    })?;

    scanner.finish()?;

    let pid_val = pid_u64.ok_or(JsonError {
        offset: 0,
        message: "missing numeric pid",
    })?;
    let pid = u32::try_from(pid_val).map_err(|_| JsonError {
        offset: 0,
        message: "pid out of range",
    })?;

    Ok((
        ClaudeSessionState {
            pid,
            status,
            status_updated_at_epoch: status_updated_at.or(fallback_updated_at),
        },
        scanner.stats(),
    ))
}

/// Read all `<pid>.json` files in a Claude sessions directory (strictly ignoring `.key`,
/// non-PID filenames, and files exceeding `MAX_CLAUDE_SESSION_FILE_BYTES`).
pub fn read_claude_sessions_dir(dir: &Path) -> BTreeMap<u32, ClaudeSessionState> {
    let mut out = BTreeMap::new();
    let Ok(entries) = fs::read_dir(dir) else {
        return out;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit()) {
            continue;
        }
        let Some(content) = read_bounded_utf8(&path, MAX_CLAUDE_SESSION_FILE_BYTES) else {
            continue;
        };
        if let Ok(state) = parse_claude_session_file(&content) {
            out.insert(state.pid, state);
        }
    }
    out
}

/// Read all `*.json` projected statusLine files in Miny's status directory, returning per-session
/// usage and the freshest account-level Claude quota summary.
pub fn read_status_dir(
    dir: &Path,
) -> (Option<ClaudeQuotaSummary>, BTreeMap<String, ClaudeSessionUsage>) {
    let mut sessions = BTreeMap::new();
    let mut newest_quota: Option<ClaudeQuotaSummary> = None;

    let Ok(entries) = fs::read_dir(dir) else {
        return (None, sessions);
    };

    for entry in entries.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.starts_with('.') {
            continue;
        }
        let mtime = fs::metadata(&path)
            .ok()
            .and_then(|m| m.modified().ok())
            .and_then(system_time_to_epoch);
        let Some(content) = read_bounded_utf8(&path, MAX_STATUSLINE_FILE_BYTES) else {
            continue;
        };
        let Ok(snap) = parse_statusline_json(&content, mtime) else {
            continue;
        };

        sessions.insert(
            stem.to_owned(),
            ClaudeSessionUsage {
                context_remaining_pct: snap.context.remaining_pct,
                model_display_name: snap.model_display_name.clone(),
                updated_at_epoch: snap.updated_at_epoch,
            },
        );

        if snap.has_quota() {
            let replace = match &newest_quota {
                None => true,
                Some(prev) => {
                    snap.updated_at_epoch.unwrap_or(0) >= prev.updated_at_epoch.unwrap_or(0)
                }
            };
            if replace {
                newest_quota = Some(ClaudeQuotaSummary {
                    five_hour: snap.five_hour,
                    seven_day: snap.seven_day,
                    updated_at_epoch: snap.updated_at_epoch,
                });
            }
        }
    }

    (newest_quota, sessions)
}

/// Outcome of preparing per-session `--settings` arguments for launching `claude`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ClaudeLaunchSettings {
    /// Miny-only temp JSON file (containing ONLY `statusLine`) written and `--settings <temp>`
    /// appended. User settings files are NEVER read or copied.
    Applied {
        args: Vec<String>,
        temp_file: PathBuf,
    },
    /// Helper binary `miny-status` was not found; launch Claude without `--settings` and report.
    HelperMissing {
        args: Vec<String>,
        reason: String,
    },
    /// Caller/user already supplied `--settings`; preserve user's arguments untouched without
    /// reading, copying, or overriding their settings file.
    UserSettingsPreserved {
        args: Vec<String>,
        reason: String,
    },
}

/// Format the `statusLine.command` string with proper quoting for Windows paths containing spaces.
pub fn format_statusline_command(status_bin: &Path, session_key: &str) -> String {
    let normalized = status_bin.to_string_lossy().replace('\\', "/");
    let escaped = normalized.replace('"', "\\\"");
    let safe_key: String = session_key
        .chars()
        .filter(|c| c.is_ascii_alphanumeric() || matches!(c, '-' | '_' | '.'))
        .collect();
    if safe_key.is_empty() {
        format!("\"{escaped}\"")
    } else {
        format!("\"{escaped}\" --session {safe_key}")
    }
}

/// Quote a single CLI argument using Win32 `CommandLineToArgvW` rules (quotes paths with spaces
/// or tabs, escaping embedded quotes and trailing backslashes).
pub fn quote_windows_arg(arg: &str) -> String {
    if !arg.is_empty() && !arg.chars().any(|c| matches!(c, ' ' | '\t' | '"')) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len() + 2);
    out.push('"');
    let mut backslashes = 0usize;
    for ch in arg.chars() {
        match ch {
            '\\' => backslashes += 1,
            '"' => {
                for _ in 0..(backslashes * 2 + 1) {
                    out.push('\\');
                }
                out.push('"');
                backslashes = 0;
            }
            _ => {
                for _ in 0..backslashes {
                    out.push('\\');
                }
                backslashes = 0;
                out.push(ch);
            }
        }
    }
    for _ in 0..(backslashes * 2) {
        out.push('\\');
    }
    out.push('"');
    out
}

/// Format a full Windows command line for a program and its arguments (useful for diagnostics/tests).
pub fn format_windows_command_line(program: &str, args: &[String]) -> String {
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push(quote_windows_arg(program));
    for arg in args {
        parts.push(quote_windows_arg(arg));
    }
    parts.join(" ")
}

fn has_existing_settings_arg(args: &[String]) -> bool {
    args.iter()
        .any(|a| a == "--settings" || a.starts_with("--settings="))
}

/// Prepare Claude CLI arguments with a Miny-only temporary `--settings <temp_json>` pointing to
/// `miny-status`.
///
/// Privacy rule:
/// - NEVER modifies `~/.claude/settings.json`.
/// - NEVER reads or copies any user `--settings` file into Miny's temp directory.
/// - If `existing_args` already includes `--settings`, preserves user arguments intact and
///   reports the conflict explicitly via `ClaudeLaunchSettings::UserSettingsPreserved`.
pub fn prepare_claude_launch_settings(
    session_key: &str,
    status_bin: Option<&Path>,
    temp_dir: &Path,
    existing_args: &[String],
) -> ClaudeLaunchSettings {
    if has_existing_settings_arg(existing_args) {
        return ClaudeLaunchSettings::UserSettingsPreserved {
            args: existing_args.to_vec(),
            reason: "Mevcut --settings argümanı tespit edildi; kullanıcı ayar dosyası okunmadan ve kopyalanmadan kullanıcı argümanı korundu".to_owned(),
        };
    }

    let Some(bin) = status_bin.filter(|p| p.is_file()) else {
        return ClaudeLaunchSettings::HelperMissing {
            args: existing_args.to_vec(),
            reason: "miny-status yardımcı ikilisi bulunamadı; Claude statusLine ayarsız başlatıldı"
                .to_owned(),
        };
    };

    if fs::create_dir_all(temp_dir).is_err() {
        return ClaudeLaunchSettings::HelperMissing {
            args: existing_args.to_vec(),
            reason: "Geçici --settings klasörü oluşturulamadı; Claude ayarsız başlatıldı"
                .to_owned(),
        };
    }

    let command = format_statusline_command(bin, session_key);
    let payload = format!(
        "{{\"statusLine\":{{\"type\":\"command\",\"command\":{}}}}}",
        json::quote_string(&command)
    );

    let safe_key: String = session_key
        .chars()
        .map(|c| {
            if c.is_ascii_alphanumeric() || matches!(c, '-' | '_') {
                c
            } else {
                '_'
            }
        })
        .collect();
    let stem = if safe_key.is_empty() {
        "session".to_owned()
    } else {
        safe_key
    };
    let seq = SETTINGS_FILE_SEQ.fetch_add(1, Ordering::Relaxed);
    let temp_file = temp_dir.join(format!(
        "claude-settings-{stem}-pid{}-{seq}.json",
        std::process::id()
    ));

    if fs::write(&temp_file, payload.as_bytes()).is_err() {
        return ClaudeLaunchSettings::HelperMissing {
            args: existing_args.to_vec(),
            reason: "Geçici --settings dosyası yazılamadı; Claude ayarsız başlatıldı".to_owned(),
        };
    }

    let mut final_args = Vec::with_capacity(existing_args.len() + 2);
    final_args.extend_from_slice(existing_args);
    final_args.push("--settings".to_owned());
    final_args.push(temp_file.to_string_lossy().into_owned());

    ClaudeLaunchSettings::Applied {
        args: final_args,
        temp_file,
    }
}

/// Extract the owning PID from a Miny temporary Claude settings filename:
/// - `claude-settings-<stem>-pid<PID>-<seq>.json`
/// - legacy `claude-settings-<stem>-<PID>.json`
fn parse_temp_settings_pid(file_name: &str) -> Option<u32> {
    let body = file_name
        .strip_prefix("claude-settings-")?
        .strip_suffix(".json")?;
    if let Some(idx) = body.rfind("-pid") {
        let after = &body[idx + 4..];
        let pid_part = after.split('-').next()?;
        return pid_part.parse::<u32>().ok();
    }
    let last = body.rsplit('-').next()?;
    last.parse::<u32>().ok()
}

/// Sweep leftover `claude-settings-*.json` files left behind by crashed Miny processes.
/// Only removes files whose owning PID is no longer alive (never touches unrelated files or
/// active Miny instances).
pub fn cleanup_stale_temp_settings(temp_dir: &Path) -> usize {
    cleanup_stale_temp_settings_with(temp_dir, is_process_alive)
}

/// Testable stale temp-settings sweeper accepting a custom PID-liveness predicate.
pub fn cleanup_stale_temp_settings_with<F>(temp_dir: &Path, is_pid_alive: F) -> usize
where
    F: Fn(u32) -> bool,
{
    let Ok(entries) = fs::read_dir(temp_dir) else {
        return 0;
    };
    let current_pid = std::process::id();
    let mut removed = 0usize;
    for entry in entries.flatten() {
        let Ok(ft) = entry.file_type() else {
            continue;
        };
        if !ft.is_file() {
            continue;
        }
        let name = entry.file_name();
        let Some(name_str) = name.to_str() else {
            continue;
        };
        if !name_str.starts_with("claude-settings-") || !name_str.ends_with(".json") {
            continue;
        }
        let is_live = match parse_temp_settings_pid(name_str) {
            Some(pid) if pid == current_pid => true,
            Some(pid) => is_pid_alive(pid),
            None => false,
        };
        if !is_live && fs::remove_file(entry.path()).is_ok() {
            removed += 1;
        }
    }
    removed
}

#[cfg(windows)]
fn is_process_alive(pid: u32) -> bool {
    use std::ffi::c_void;
    const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
    const STILL_ACTIVE: u32 = 259;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetExitCodeProcess(handle: *mut c_void, exit_code: *mut u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    if pid == 0 {
        return false;
    }
    unsafe {
        let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
        if handle.is_null() {
            return false;
        }
        let mut code = 0u32;
        let ok = GetExitCodeProcess(handle, &mut code) != 0;
        let _ = CloseHandle(handle);
        ok && code == STILL_ACTIVE
    }
}

#[cfg(not(windows))]
fn is_process_alive(pid: u32) -> bool {
    pid == std::process::id()
}
