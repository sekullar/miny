//! agy (`agy usage --json`) field-selective streaming parser and bounded subprocess runner.
//!
//! Privacy invariant: ONLY quota fields (bounded group classification/name, window kind,
//! remaining/used percentage, reset timestamp, and plan classification) are extracted via a
//! zero-allocation streaming `JsonScanner`. `conversation_id`, `response`, emails, account/user
//! identifiers, and all unknown strings/containers are skipped in-place without allocating `String`.
//!
//! Phase 4b intentionally does NOT read agy's SQLite/protobuf conversation stores (zero new
//! dependencies): context ring and runtime session status remain `Unknown`.

use std::{
    env, fmt,
    io::Read,
    path::{Path, PathBuf},
    process::{Command, Stdio},
    thread,
    time::{Duration, Instant},
};

use crate::{
    json::{JsonError, JsonScanner, ScanStats},
    time::now_epoch_secs,
    types::{AgyGroupKind, AgyGroupQuota, AgyPlanKind, AgyQuotaSnapshot, QuotaWindow},
};

const FIVE_HOUR_MINUTES: u32 = 300;
const WEEKLY_MINUTES: u32 = 10_080;
const MAX_AGY_STDOUT_BYTES: usize = 512 * 1024;
const MAX_AGY_STDERR_BYTES: usize = 16 * 1024;
const MAX_AGY_GROUP_NAME_CHARS: usize = 48;

/// Default timeout for a manual or startup `agy usage --json` call.
pub const DEFAULT_AGY_TIMEOUT: Duration = Duration::from_secs(20);

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgyFetchError {
    BinaryNotFound,
    SpawnFailed(String),
    Timeout,
    Unauthorized,
    QuotaReached,
    NonZeroExit(Option<i32>),
    NoData,
    InvalidOutput(String),
    UnexpectedConversation,
}

impl AgyFetchError {
    /// Static, privacy-safe Turkish guidance. Never includes subprocess output or paths.
    pub const fn user_hint_tr(&self) -> &'static str {
        match self {
            Self::BinaryNotFound => "agy bulunamadı · PATH ayarını kontrol et",
            Self::Timeout => "agy zaman aşımına uğradı · sonra yeniden dene",
            Self::Unauthorized | Self::UnexpectedConversation => {
                "agy oturumu açılmamış · agy ile giriş yap"
            }
            Self::QuotaReached => "agy kotası doldu · yenilenmesini bekle",
            Self::NoData | Self::InvalidOutput(_) => "agy kota verisi yok · agy sürümünü kontrol et",
            Self::SpawnFailed(_) | Self::NonZeroExit(_) => "agy kota okunamadı · agy durumunu kontrol et",
        }
    }
}

impl fmt::Display for AgyFetchError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::BinaryNotFound => write!(f, "agy executable not found"),
            Self::SpawnFailed(e) => write!(f, "failed to start agy: {e}"),
            Self::Timeout => write!(f, "agy usage timed out"),
            Self::Unauthorized => write!(f, "agy session is not authorized"),
            Self::QuotaReached => write!(f, "agy quota reached (HTTP 429)"),
            Self::NonZeroExit(code) => write!(f, "agy usage exited with status {code:?}"),
            Self::NoData => write!(f, "agy usage returned no quota data"),
            Self::InvalidOutput(msg) => write!(f, "invalid agy usage output: {msg}"),
            Self::UnexpectedConversation => {
                write!(f, "agy treated usage command as a conversation turn")
            }
        }
    }
}

impl std::error::Error for AgyFetchError {}

/// Resolve the user's `agy` CLI executable (never Orca's bundled copy).
pub fn resolve_agy_bin() -> Option<PathBuf> {
    if let Some(override_val) = env::var_os("MINY_AGY_BIN") {
        let p = PathBuf::from(override_val);
        return p.is_file().then_some(p);
    }

    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            for name in if cfg!(windows) {
                ["agy.exe", "agy.cmd"].as_slice()
            } else {
                ["agy"].as_slice()
            } {
                let candidate = dir.join(name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }

    #[cfg(windows)]
    if let Some(local) = env::var_os("LOCALAPPDATA") {
        let p = PathBuf::from(local).join("agy").join("bin").join("agy.exe");
        if p.is_file() {
            return Some(p);
        }
    }

    None
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
enum WorkspaceHint {
    #[default]
    None,
    NonEmpty,
    Teams,
    Payg,
}

impl WorkspaceHint {
    fn merge(&mut self, other: Self) {
        let rank = |h: Self| match h {
            Self::None => 0,
            Self::NonEmpty => 1,
            Self::Teams => 2,
            Self::Payg => 3,
        };
        if rank(other) > rank(*self) {
            *self = other;
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum AgyWindowKind {
    FiveHour,
    Weekly,
}

#[derive(Default)]
struct ScannedAgyObject {
    num_turns: Option<u64>,
    status_ok: Option<bool>,
    has_command: bool,
    command_name_ok: Option<bool>,
    has_data: bool,
    groups: Vec<AgyGroupQuota>,
    saw_5h: bool,
    saw_weekly: bool,
    workspace_hint: WorkspaceHint,
}

fn contains_ascii_ignore_case(haystack: &str, needle: &str) -> bool {
    let h = haystack.as_bytes();
    let n = needle.as_bytes();
    if n.is_empty() {
        return true;
    }
    h.windows(n.len()).any(|w| w.eq_ignore_ascii_case(n))
}

fn classify_workspace_hint(raw: &str) -> WorkspaceHint {
    if contains_ascii_ignore_case(raw, "payg")
        || contains_ascii_ignore_case(raw, "pay-as-you-go")
        || contains_ascii_ignore_case(raw, "ai credits")
    {
        return WorkspaceHint::Payg;
    }
    if contains_ascii_ignore_case(raw, "team")
        || contains_ascii_ignore_case(raw, "workspace")
        || contains_ascii_ignore_case(raw, "enterprise")
        || contains_ascii_ignore_case(raw, "shared")
    {
        return WorkspaceHint::Teams;
    }
    if !raw.trim().is_empty() {
        return WorkspaceHint::NonEmpty;
    }
    WorkspaceHint::None
}

fn classify_agy_group(raw_name: &str) -> (AgyGroupKind, String, bool) {
    let trimmed = raw_name.trim();
    if contains_ascii_ignore_case(trimmed, "gemini") {
        (AgyGroupKind::Gemini, "Gemini".to_owned(), false)
    } else if contains_ascii_ignore_case(trimmed, "claude")
        || contains_ascii_ignore_case(trimmed, "gpt")
        || contains_ascii_ignore_case(trimmed, "3p")
    {
        (
            AgyGroupKind::ClaudeAndGpt,
            "Claude ve GPT".to_owned(),
            false,
        )
    } else if trimmed.is_empty() {
        (
            AgyGroupKind::Other("Diğer".to_owned()),
            "Diğer".to_owned(),
            false,
        )
    } else {
        let mut clean = String::new();
        for ch in trimmed.chars() {
            if clean.chars().count() >= MAX_AGY_GROUP_NAME_CHARS {
                break;
            }
            if !ch.is_control() {
                clean.push(ch);
            }
        }
        if clean.is_empty() {
            (
                AgyGroupKind::Other("Diğer".to_owned()),
                "Diğer".to_owned(),
                false,
            )
        } else {
            (AgyGroupKind::Other(clean.clone()), clean, true)
        }
    }
}

fn scan_match_small_ascii_eq(
    scanner: &mut JsonScanner<'_>,
    depth: usize,
    expected: &str,
) -> Result<Option<bool>, JsonError> {
    scanner.skip_ws();
    if scanner.peek() != Some(b'"') {
        scanner.skip_value(depth)?;
        return Ok(None);
    }
    let mut buf = [0u8; 32];
    match scanner.read_small_str_or_skip(depth, &mut buf)? {
        Some(len) => match std::str::from_utf8(&buf[..len]) {
            Ok(s) => Ok(Some(s.trim().eq_ignore_ascii_case(expected))),
            Err(_) => Ok(Some(false)),
        },
        // Valid JSON string that exceeded the 32-byte stack buffer cannot equal `expected`.
        None => Ok(Some(false)),
    }
}

fn scan_agy_bucket(
    scanner: &mut JsonScanner<'_>,
    depth: usize,
) -> Result<Option<(AgyWindowKind, QuotaWindow)>, JsonError> {
    let mut disabled = false;
    let mut rem_frac: Option<f64> = None;
    let mut rem_pct: Option<f64> = None;
    let mut used_pct: Option<f64> = None;
    let mut reset_epoch: Option<i64> = None;
    let mut window_kind: Option<AgyWindowKind> = None;

    scanner.scan_object(depth, |key, s| match key {
        Some("disabled") => {
            if let Some(b) = s.read_bool_or_skip(depth + 1)? {
                disabled = b;
            }
            Ok(true)
        }
        Some("remaining_fraction") => {
            if let Some(v) = s.read_f64_or_skip(depth + 1)? {
                rem_frac = Some(v);
            }
            Ok(true)
        }
        Some("remaining_percentage") => {
            if let Some(v) = s.read_f64_or_skip(depth + 1)? {
                rem_pct = Some(v);
            }
            Ok(true)
        }
        Some("used_percentage") | Some("used_percent") => {
            if let Some(v) = s.read_f64_or_skip(depth + 1)? {
                used_pct = Some(v);
            }
            Ok(true)
        }
        Some("reset_time") | Some("resetTime") | Some("resets_at") | Some("resetsAt") => {
            if let Some(ts) = s.read_timestamp_epoch_or_skip(depth + 1)? {
                reset_epoch = Some(ts);
            }
            Ok(true)
        }
        Some("window") => {
            let mut buf = [0u8; 32];
            if let Some(len) = s.read_small_str_or_skip(depth + 1, &mut buf)?
                && let Ok(raw) = std::str::from_utf8(&buf[..len])
            {
                let trimmed = raw.trim();
                window_kind = if trimmed.eq_ignore_ascii_case("5h")
                    || trimmed.eq_ignore_ascii_case("five_hour")
                    || trimmed.eq_ignore_ascii_case("5_hour")
                {
                    Some(AgyWindowKind::FiveHour)
                } else if trimmed.eq_ignore_ascii_case("weekly")
                    || trimmed.eq_ignore_ascii_case("7d")
                    || trimmed.eq_ignore_ascii_case("seven_day")
                {
                    Some(AgyWindowKind::Weekly)
                } else {
                    None
                };
            }
            Ok(true)
        }
        // Strictly skip bucket id, model identifiers, and all other fields without allocation.
        _ => Ok(false),
    })?;

    if disabled {
        return Ok(None);
    }
    let Some(kind) = window_kind else {
        return Ok(None);
    };
    let window_minutes = match kind {
        AgyWindowKind::FiveHour => FIVE_HOUR_MINUTES,
        AgyWindowKind::Weekly => WEEKLY_MINUTES,
    };
    let quota = if let Some(frac) = rem_frac {
        QuotaWindow::from_remaining_fraction(frac, reset_epoch, Some(window_minutes))
    } else if let Some(pct) = rem_pct {
        QuotaWindow::from_remaining_fraction(pct / 100.0, reset_epoch, Some(window_minutes))
    } else if let Some(used) = used_pct {
        QuotaWindow::from_used_pct(used, reset_epoch, Some(window_minutes))
    } else {
        return Ok(None);
    };
    Ok(Some((kind, quota)))
}

fn scan_agy_group(
    scanner: &mut JsonScanner<'_>,
    depth: usize,
    out: &mut ScannedAgyObject,
) -> Result<(), JsonError> {
    let mut group_kind: Option<AgyGroupKind> = None;
    let mut group_display: Option<String> = None;
    let mut five_hour: Option<QuotaWindow> = None;
    let mut weekly: Option<QuotaWindow> = None;

    scanner.scan_object(depth, |key, s| match key {
        Some("name") => {
            let mut buf = [0u8; 192];
            if let Some(len) = s.read_prefix_str_or_skip(depth + 1, &mut buf)?
                && let Ok(raw) = std::str::from_utf8(&buf[..len])
            {
                let (kind, display, allocated_custom) = classify_agy_group(raw);
                if allocated_custom {
                    s.record_allocated_string();
                }
                group_kind = Some(kind);
                group_display = Some(display);
            }
            Ok(true)
        }
        Some("buckets") => {
            s.skip_ws();
            if s.peek() == Some(b'[') {
                s.scan_array(depth + 1, |bs| {
                    bs.skip_ws();
                    if bs.peek() == Some(b'{') {
                        if let Some((wk, qw)) = scan_agy_bucket(bs, depth + 2)? {
                            match wk {
                                AgyWindowKind::FiveHour => {
                                    five_hour = Some(qw);
                                    out.saw_5h = true;
                                }
                                AgyWindowKind::Weekly => {
                                    weekly = Some(qw);
                                    out.saw_weekly = true;
                                }
                            }
                        }
                        Ok(true)
                    } else {
                        Ok(false)
                    }
                })?;
            } else {
                s.skip_value(depth + 1)?;
            }
            Ok(true)
        }
        _ => Ok(false),
    })?;

    if five_hour.is_some() || weekly.is_some() {
        let (kind, display_name) = match (group_kind, group_display) {
            (Some(k), Some(d)) => (k, d),
            _ => (AgyGroupKind::Other("Diğer".to_owned()), "Diğer".to_owned()),
        };
        out.groups.push(AgyGroupQuota {
            kind,
            display_name,
            five_hour,
            weekly,
        });
    }
    Ok(())
}

fn scan_agy_object(input: &str) -> Result<(ScannedAgyObject, ScanStats), JsonError> {
    let mut scanner = JsonScanner::new(input);
    let mut out = ScannedAgyObject::default();

    scanner.scan_object(0, |key, s| match key {
        Some("num_turns") => {
            out.num_turns = s.read_u64_or_skip(1)?;
            Ok(true)
        }
        Some("status") => {
            if let Some(ok) = scan_match_small_ascii_eq(s, 1, "SUCCESS")? {
                out.status_ok = Some(ok);
            }
            Ok(true)
        }
        Some("command") => {
            s.skip_ws();
            if s.peek() == Some(b'{') {
                out.has_command = true;
                s.scan_object(1, |ck, cs| match ck {
                    Some("name") => {
                        if let Some(ok) = scan_match_small_ascii_eq(cs, 2, "usage")? {
                            out.command_name_ok = Some(ok);
                        }
                        Ok(true)
                    }
                    Some("data") => {
                        cs.skip_ws();
                        if cs.peek() == Some(b'{') {
                            out.has_data = true;
                            cs.scan_object(2, |dk, ds| match dk {
                                Some("description") | Some("plan") | Some("plan_type") => {
                                    let mut buf = [0u8; 256];
                                    if let Some(len) = ds.read_prefix_str_or_skip(3, &mut buf)?
                                        && let Ok(raw) = std::str::from_utf8(&buf[..len])
                                    {
                                        out.workspace_hint.merge(classify_workspace_hint(raw));
                                    }
                                    Ok(true)
                                }
                                Some("groups") => {
                                    ds.skip_ws();
                                    if ds.peek() == Some(b'[') {
                                        ds.scan_array(3, |gs| {
                                            gs.skip_ws();
                                            if gs.peek() == Some(b'{') {
                                                scan_agy_group(gs, 4, &mut out)?;
                                                Ok(true)
                                            } else {
                                                Ok(false)
                                            }
                                        })?;
                                    } else {
                                        ds.skip_value(3)?;
                                    }
                                    Ok(true)
                                }
                                // Strictly skip email, account, user, and any unknown data fields.
                                _ => Ok(false),
                            })?;
                        } else {
                            cs.skip_value(2)?;
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
            } else {
                s.skip_value(1)?;
            }
            Ok(true)
        }
        // Strictly skip conversation_id, response, email/account/identity, and all unknown fields
        // without allocating Strings.
        _ => Ok(false),
    })?;

    scanner.finish()?;
    Ok((out, scanner.stats()))
}

fn finalize_agy_object(
    obj: ScannedAgyObject,
    now_epoch: Option<i64>,
) -> Result<AgyQuotaSnapshot, AgyFetchError> {
    // Guard against pre-1.1.11 CLI interpreting `/usage` as a prompt turn without reading
    // or allocating `conversation_id` or `response`.
    if obj.num_turns.is_some_and(|n| n > 0) {
        return Err(AgyFetchError::UnexpectedConversation);
    }

    if obj.status_ok == Some(false) {
        return Err(AgyFetchError::InvalidOutput(
            "unexpected status value".into(),
        ));
    }

    if !obj.has_command {
        return Err(AgyFetchError::InvalidOutput("missing command field".into()));
    }
    if obj.command_name_ok == Some(false) {
        return Err(AgyFetchError::InvalidOutput(
            "unexpected command name".into(),
        ));
    }
    if !obj.has_data {
        return Err(AgyFetchError::InvalidOutput("missing command.data".into()));
    }

    let plan = if obj.saw_5h && obj.saw_weekly {
        AgyPlanKind::ProOrUltra
    } else if obj.saw_weekly {
        AgyPlanKind::FreeOrPlus
    } else if obj.saw_5h {
        AgyPlanKind::ProOrUltra
    } else {
        match obj.workspace_hint {
            WorkspaceHint::Payg => AgyPlanKind::WorkspaceOrPayg {
                info_text: "Workspace / PAYG · kullanım başına".to_owned(),
            },
            WorkspaceHint::Teams => AgyPlanKind::WorkspaceOrPayg {
                info_text: "Teams kotası · kalan miktar paylaşılmıyor".to_owned(),
            },
            WorkspaceHint::NonEmpty => AgyPlanKind::WorkspaceOrPayg {
                info_text: "Sayaç paylaşılmıyor".to_owned(),
            },
            WorkspaceHint::None => AgyPlanKind::Unknown,
        }
    };

    Ok(AgyQuotaSnapshot {
        plan,
        groups: obj.groups,
        updated_at_epoch: now_epoch,
        context_remaining_pct: None,
        session_status_known: false,
    })
}

/// Parse `agy usage --json` stdout (single JSON or NDJSON) into `AgyQuotaSnapshot` using a
/// field-selective streaming scanner (never builds a generic `JsonValue` DOM tree).
pub fn parse_agy_usage_json(
    input: &str,
    now_epoch: Option<i64>,
) -> Result<AgyQuotaSnapshot, AgyFetchError> {
    parse_agy_usage_json_with_stats(input, now_epoch).map(|(snap, _)| snap)
}

pub(crate) fn parse_agy_usage_json_with_stats(
    input: &str,
    now_epoch: Option<i64>,
) -> Result<(AgyQuotaSnapshot, ScanStats), AgyFetchError> {
    let trimmed = input.trim();
    if trimmed.is_empty() {
        return Err(AgyFetchError::InvalidOutput("empty output".into()));
    }

    match scan_agy_object(trimmed) {
        Ok((obj, stats)) => finalize_agy_object(obj, now_epoch).map(|snap| (snap, stats)),
        Err(_) => {
            // Streaming NDJSON fallback: scan lines in reverse without building a DOM tree.
            let mut total_stats = ScanStats::default();
            for line in trimmed.lines().rev() {
                let l = line.trim();
                if l.is_empty() || !l.starts_with('{') {
                    continue;
                }
                if let Ok((obj, line_stats)) = scan_agy_object(l) {
                    total_stats.accumulate(line_stats);
                    let is_candidate = obj.command_name_ok == Some(true)
                        || obj.status_ok == Some(true)
                        || obj.num_turns.is_some_and(|n| n > 0);
                    if is_candidate {
                        return finalize_agy_object(obj, now_epoch)
                            .map(|snap| (snap, total_stats));
                    }
                }
            }
            Err(AgyFetchError::InvalidOutput(
                "no valid JSON object found".into(),
            ))
        }
    }
}

/// Run `agy usage --json` once with `AGY_CLI_DISABLE_AUTO_UPDATE=true` and a strict timeout.
pub fn fetch_agy_usage(timeout: Duration) -> Result<AgyQuotaSnapshot, AgyFetchError> {
    let bin = resolve_agy_bin().ok_or(AgyFetchError::BinaryNotFound)?;
    fetch_agy_usage_with_command(&bin, &["usage", "--json"], timeout, Some(now_epoch_secs()))
}

/// Run an arbitrary command (used by `fetch_agy_usage` and unit tests with fake/fixture commands)
/// enforcing `AGY_CLI_DISABLE_AUTO_UPDATE=true`, output byte caps, and child termination on timeout.
pub fn fetch_agy_usage_with_command(
    program: &Path,
    args: &[&str],
    timeout: Duration,
    now_epoch: Option<i64>,
) -> Result<AgyQuotaSnapshot, AgyFetchError> {
    let mut cmd = Command::new(program);
    cmd.args(args)
        .env("AGY_CLI_DISABLE_AUTO_UPDATE", "true")
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());

    #[cfg(windows)]
    {
        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        cmd.creation_flags(CREATE_NO_WINDOW);
    }

    let mut child = cmd
        .spawn()
        .map_err(|e| if e.kind() == std::io::ErrorKind::NotFound {
            AgyFetchError::BinaryNotFound
        } else {
            AgyFetchError::SpawnFailed(e.to_string())
        })?;

    #[cfg(windows)]
    let job = win_job::JobTree::attach(&child);

    let mut stdout_pipe = child.stdout.take();
    let mut stderr_pipe = child.stderr.take();

    let stdout_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = stdout_pipe.as_mut() {
            let _ = pipe
                .take((MAX_AGY_STDOUT_BYTES + 1) as u64)
                .read_to_end(&mut buf);
        }
        buf
    });
    let stderr_handle = thread::spawn(move || {
        let mut buf = Vec::new();
        if let Some(pipe) = stderr_pipe.as_mut() {
            let _ = pipe
                .take((MAX_AGY_STDERR_BYTES + 1) as u64)
                .read_to_end(&mut buf);
        }
        buf
    });

    let deadline = Instant::now() + timeout;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => {
                if Instant::now() >= deadline {
                    #[cfg(windows)]
                    if let Some(j) = job {
                        j.terminate_and_close();
                    }
                    let _ = child.kill();
                    let _ = child.wait();
                    let _ = stdout_handle.join();
                    let _ = stderr_handle.join();
                    return Err(AgyFetchError::Timeout);
                }
                thread::sleep(Duration::from_millis(20));
            }
            Err(e) => {
                #[cfg(windows)]
                if let Some(j) = job {
                    j.terminate_and_close();
                }
                let _ = child.kill();
                let _ = child.wait();
                let _ = stdout_handle.join();
                let _ = stderr_handle.join();
                return Err(AgyFetchError::SpawnFailed(e.to_string()));
            }
        }
    };

    #[cfg(windows)]
    drop(job);

    let stdout = stdout_handle.join().unwrap_or_default();
    let stderr = stderr_handle.join().unwrap_or_default();

    let is_quota_reached = |text: &str| {
        [
            "individual quota reached",
            "quota reached",
            "quota exceeded",
            "resource_exhausted",
            "http 429",
            "status 429",
            "error 429",
            "429 too many requests",
        ]
        .iter()
        .any(|marker| contains_ascii_ignore_case(text, marker))
    };
    let is_unauthorized = |text: &str| {
        [
            "unauthorized",
            "not logged in",
            "login required",
            "authentication",
        ]
        .iter()
        .any(|marker| contains_ascii_ignore_case(text, marker))
    };

    if !status.success() {
        let stderr_str = String::from_utf8_lossy(&stderr);
        let stdout_str = String::from_utf8_lossy(&stdout);
        if is_quota_reached(&stderr_str) || is_quota_reached(&stdout_str) {
            return Err(AgyFetchError::QuotaReached);
        }
        if is_unauthorized(&stderr_str) || is_unauthorized(&stdout_str) {
            return Err(AgyFetchError::Unauthorized);
        }
        return Err(AgyFetchError::NonZeroExit(status.code()));
    }

    let text = std::str::from_utf8(&stdout)
        .map_err(|_| AgyFetchError::InvalidOutput("stdout is not valid UTF-8".into()))?;
    let snapshot = match parse_agy_usage_json(text, now_epoch) {
        Ok(snap) => snap,
        Err(err) => {
            let stderr_str = String::from_utf8_lossy(&stderr);
            if is_quota_reached(text) || is_quota_reached(&stderr_str) {
                return Err(AgyFetchError::QuotaReached);
            }
            return Err(err);
        }
    };
    if snapshot.groups.is_empty() && matches!(snapshot.plan, crate::types::AgyPlanKind::Unknown) {
        return Err(AgyFetchError::NoData);
    }
    Ok(snapshot)
}

#[cfg(windows)]
mod win_job {
    use std::{ffi::c_void, mem::size_of, os::windows::io::AsRawHandle, process::Child, ptr};

    const JOB_OBJECT_EXTENDED_LIMIT_INFORMATION: u32 = 9;
    const JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE: u32 = 0x2000;

    #[repr(C)]
    #[derive(Default)]
    struct BasicLimitInfo {
        per_process_user_time_limit: i64,
        per_job_user_time_limit: i64,
        limit_flags: u32,
        minimum_working_set_size: usize,
        maximum_working_set_size: usize,
        active_process_limit: u32,
        affinity: usize,
        priority_class: u32,
        scheduling_class: u32,
    }

    #[repr(C)]
    #[derive(Default)]
    struct IoCounters {
        read_op: u64,
        write_op: u64,
        other_op: u64,
        read_bytes: u64,
        write_bytes: u64,
        other_bytes: u64,
    }

    #[repr(C)]
    #[derive(Default)]
    struct ExtendedLimitInfo {
        basic: BasicLimitInfo,
        io: IoCounters,
        process_memory_limit: usize,
        job_memory_limit: usize,
        peak_process_memory_used: usize,
        peak_job_memory_used: usize,
    }

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateJobObjectW(attrs: *mut c_void, name: *const u16) -> *mut c_void;
        fn SetInformationJobObject(
            job: *mut c_void,
            info_class: u32,
            info: *const c_void,
            len: u32,
        ) -> i32;
        fn AssignProcessToJobObject(job: *mut c_void, process: *mut c_void) -> i32;
        fn TerminateJobObject(job: *mut c_void, exit_code: u32) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
    }

    pub struct JobTree(*mut c_void);

    impl JobTree {
        pub fn attach(child: &Child) -> Option<Self> {
            unsafe {
                let job = CreateJobObjectW(ptr::null_mut(), ptr::null());
                if job.is_null() {
                    return None;
                }
                let mut info = ExtendedLimitInfo::default();
                info.basic.limit_flags = JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE;
                if SetInformationJobObject(
                    job,
                    JOB_OBJECT_EXTENDED_LIMIT_INFORMATION,
                    (&raw const info).cast(),
                    size_of::<ExtendedLimitInfo>() as u32,
                ) == 0
                {
                    CloseHandle(job);
                    return None;
                }
                if AssignProcessToJobObject(job, child.as_raw_handle()) == 0 {
                    CloseHandle(job);
                    return None;
                }
                Some(Self(job))
            }
        }

        pub fn terminate_and_close(self) {
            unsafe {
                TerminateJobObject(self.0, 1);
            }
            drop(self);
        }
    }

    impl Drop for JobTree {
        fn drop(&mut self) {
            if !self.0.is_null() {
                unsafe {
                    CloseHandle(self.0);
                }
                self.0 = ptr::null_mut();
            }
        }
    }
}
