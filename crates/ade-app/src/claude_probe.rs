//! Short-lived, hidden ConPTY `/usage` probe for reading Claude plan quota without sending a
//! model message.
//!
//! Privacy & safety invariants:
//! - NEVER reads `.credentials.json`, OAuth tokens, or any user credential store.
//! - NEVER makes direct Anthropic HTTP/API calls.
//! - NEVER writes into `~/.claude*` or modifies user configuration.
//! - NEVER logs or returns raw screen lines, account names, emails, or org identifiers —
//!   extracts ONLY numeric percentages and reset timestamps via
//!   [`ade_usage::parse_claude_usage_screen`].
//! - If a folder trust prompt appears, aborts honestly with [`ClaudeProbeError::TrustPrompt`]
//!   without auto-accepting trust.
//! - Runs strictly on demand (optional once at startup + manual refresh), NEVER periodically,
//!   and guarantees process-tree termination via `ade_term::Session`'s Windows Job Object.

use std::{
    env, fs,
    path::{Path, PathBuf},
    sync::Arc,
    thread,
    time::{Duration, Instant},
};

use ade_term::{
    Session, SpawnOptions,
    alacritty_terminal::{grid::Dimensions, index::{Column, Line}},
};
use ade_usage::{
    ClaudeProbeError, ClaudeQuotaSummary, ClaudeUsageScreenState,
    detect_claude_probe_screen_state, local_tz_offset_secs, now_epoch_secs,
    parse_claude_usage_screen,
};

/// Default overall wall-clock budget for a single hidden `/usage` probe.
pub const DEFAULT_CLAUDE_PROBE_TIMEOUT: Duration = Duration::from_secs(15);
const READY_POLL_INTERVAL: Duration = Duration::from_millis(100);
const USAGE_POLL_INTERVAL: Duration = Duration::from_millis(120);
const COMMAND_CR_DELAY: Duration = Duration::from_millis(80);
const GRACEFUL_EXIT_WAIT: Duration = Duration::from_millis(450);

/// Configuration for running one hidden ConPTY Claude `/usage` probe.
#[derive(Clone, Debug)]
pub struct ClaudeProbeConfig {
    pub program: String,
    pub args: Vec<String>,
    pub cwd: PathBuf,
    pub total_timeout: Duration,
    pub ready_timeout: Duration,
}

impl ClaudeProbeConfig {
    pub fn for_system_claude(preferred_cwd: Option<&Path>) -> Result<Self, ClaudeProbeError> {
        let program = resolve_claude_probe_bin().ok_or(ClaudeProbeError::NotFound)?;
        let cwd = resolve_probe_cwd(preferred_cwd);
        Ok(Self {
            program: program.to_string_lossy().into_owned(),
            args: Vec::new(),
            cwd,
            total_timeout: DEFAULT_CLAUDE_PROBE_TIMEOUT,
            ready_timeout: Duration::from_secs(10),
        })
    }
}

/// Resolve the `claude` CLI executable without launching it.
pub fn resolve_claude_probe_bin() -> Option<PathBuf> {
    if let Some(override_bin) = env::var_os("MINY_CLAUDE_PROBE_BIN")
        && !override_bin.is_empty()
    {
        let p = PathBuf::from(override_bin);
        return p.is_file().then_some(p);
    }
    let candidates: &[&str] = if cfg!(windows) {
        &["claude.exe", "claude.cmd", "claude.bat"]
    } else {
        &["claude"]
    };
    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            for name in candidates {
                let p = dir.join(name);
                if p.is_file() {
                    return Some(p);
                }
            }
        }
    }
    if let Some(home) = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")) {
        let home = PathBuf::from(home);
        for rel in [
            ".local/bin/claude.exe",
            ".local/bin/claude",
            "AppData/Roaming/npm/claude.cmd",
        ] {
            let p = home.join(rel);
            if p.is_file() {
                return Some(p);
            }
        }
    }
    None
}

/// Pick a safe, preferably already-trusted working directory for the hidden probe.
/// Never writes inside `~/.claude*`.
pub fn resolve_probe_cwd(preferred_cwd: Option<&Path>) -> PathBuf {
    if let Some(dir) = preferred_cwd
        && dir.is_dir()
    {
        return dir.to_path_buf();
    }
    if let Some(home) = env::var_os("USERPROFILE").or_else(|| env::var_os("HOME")) {
        let p = PathBuf::from(home);
        if p.is_dir() {
            return p;
        }
    }
    let fallback = env::temp_dir().join("Miny").join("claude-probe-cwd");
    let _ = fs::create_dir_all(&fallback);
    fallback
}

/// Snapshot visible screen rows from `session`'s `alacritty_terminal` grid as trimmed strings.
fn snapshot_screen_lines(session: &Session) -> Vec<String> {
    let term = session.term.lock();
    let grid = term.grid();
    let cols = term.columns();
    let rows = term.screen_lines();
    let mut lines = Vec::with_capacity(rows);
    for r in 0..rows {
        let mut line = String::with_capacity(cols);
        for c in 0..cols {
            let ch = grid[Line(r as i32)][Column(c)].c;
            line.push(if ch == '\0' { ' ' } else { ch });
        }
        lines.push(line.trim_end().to_owned());
    }
    lines
}

/// Run a single short-lived hidden ConPTY Claude `/usage` probe synchronously (caller runs this
/// on a dedicated on-demand worker thread).
pub fn run_claude_usage_probe(
    config: &ClaudeProbeConfig,
) -> Result<ClaudeQuotaSummary, ClaudeProbeError> {
    let started = Instant::now();
    let deadline = started + config.total_timeout;
    let ready_deadline = started + config.ready_timeout.min(config.total_timeout);

    let session = Session::spawn(
        SpawnOptions {
            program: config.program.clone(),
            args: config.args.clone(),
            cwd: Some(config.cwd.clone()),
            cols: 120,
            lines: 36,
            cell_width: 8,
            cell_height: 16,
            scrollback: 200,
        },
        Arc::new(|| {}),
    )
    .map_err(|_| ClaudeProbeError::SpawnFailed)?;
    // Hidden background session: never wake UI.
    session.set_visible(false);

    // Phase 1: Wait until the CLI prompt is ready (or abort honestly on trust/auth prompts).
    loop {
        let lines = snapshot_screen_lines(&session);
        match detect_claude_probe_screen_state(&lines) {
            ClaudeUsageScreenState::TrustPrompt => {
                shutdown_probe_session(session);
                return Err(ClaudeProbeError::TrustPrompt);
            }
            ClaudeUsageScreenState::AuthPrompt => {
                shutdown_probe_session(session);
                return Err(ClaudeProbeError::AuthRequired);
            }
            ClaudeUsageScreenState::Ready => break,
            ClaudeUsageScreenState::Loading => {
                if session.has_exited() {
                    return Err(ClaudeProbeError::ParseFailed);
                }
                if Instant::now() >= ready_deadline {
                    shutdown_probe_session(session);
                    return Err(ClaudeProbeError::Timeout);
                }
                thread::sleep(READY_POLL_INTERVAL);
            }
        }
    }

    // Phase 2: Send `/usage` followed by a separate `\r` (no model call is made).
    session.write(b"/usage".to_vec());
    thread::sleep(COMMAND_CR_DELAY);
    session.write(b"\r".to_vec());

    // Phase 3: Poll screen grid until numeric quota percentages appear or timeout/abort.
    let tz_offset = local_tz_offset_secs();
    let result = loop {
        let lines = snapshot_screen_lines(&session);
        match detect_claude_probe_screen_state(&lines) {
            ClaudeUsageScreenState::TrustPrompt => break Err(ClaudeProbeError::TrustPrompt),
            ClaudeUsageScreenState::AuthPrompt => break Err(ClaudeProbeError::AuthRequired),
            _ => {}
        }
        let now_epoch = now_epoch_secs();
        if let Some(summary) = parse_claude_usage_screen(&lines, now_epoch, tz_offset) {
            break Ok(summary);
        }
        if session.has_exited() {
            break Err(ClaudeProbeError::ParseFailed);
        }
        if Instant::now() >= deadline {
            break Err(ClaudeProbeError::Timeout);
        }
        thread::sleep(USAGE_POLL_INTERVAL);
    };

    shutdown_probe_session(session);
    result
}

fn shutdown_probe_session(session: Session) {
    if !session.has_exited() {
        // Dismiss `/usage` dialog with Escape, then ask Claude to `/exit` cleanly.
        session.write(b"\x1b".to_vec());
        thread::sleep(Duration::from_millis(40));
        session.write(b"/exit\r".to_vec());
        let wait_until = Instant::now() + GRACEFUL_EXIT_WAIT;
        while !session.has_exited() && Instant::now() < wait_until {
            thread::sleep(Duration::from_millis(25));
        }
    }
    // Dropping `Session` closes the Windows Job Object (`JOB_OBJECT_LIMIT_KILL_ON_JOB_CLOSE`),
    // ensuring any remaining child process or `conhost.exe` is immediately terminated.
    drop(session);
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_probe_dir(tag: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir().join(format!(
            "miny-claude-probe-{tag}-{}-{nanos}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).expect("create probe test dir");
        dir
    }

    #[cfg(windows)]
    #[test]
    fn hidden_conpty_probe_parses_fake_claude_usage_screen_and_aborts_on_trust_and_timeout() {
        let dir = unique_probe_dir("fake-claude");

        // 1. Synthetic fake `claude` TUI that emits a ready prompt, handles `/usage` without
        //    any model call, prints synthetic 5h/7d percentages + canary identity, and exits on `/exit`.
        let fake_ok = dir.join("fake_claude_ok.cmd");
        fs::write(
            &fake_ok,
            "@echo off\r\n\
             chcp 65001 >nul\r\n\
             echo Claude Code Synthetic v2.1.318\r\n\
             echo ^> \r\n\
             echo   ? for shortcuts\r\n\
             set /p cmd=\r\n\
             if /I \"%cmd%\"==\"/usage\" (\r\n\
               echo Settings: Status Config Usage\r\n\
               echo Account: CANARY_FAKE_PROBE_USER@example.invalid\r\n\
               echo.\r\n\
               echo Current session\r\n\
               echo ########........ 38%% used\r\n\
               echo Resets in 2h 10m\r\n\
               echo.\r\n\
               echo Current week ^(all models^)\r\n\
               echo ############.... 74%% used\r\n\
               echo Resets in 3d 2h\r\n\
             )\r\n\
             set /p exitcmd=\r\n\
             exit /b 0\r\n",
        )
        .expect("write fake_ok");

        let cfg_ok = ClaudeProbeConfig {
            program: "cmd.exe".into(),
            args: vec!["/C".into(), fake_ok.to_string_lossy().into_owned()],
            cwd: dir.clone(),
            total_timeout: Duration::from_secs(8),
            ready_timeout: Duration::from_secs(5),
        };
        let summary = run_claude_usage_probe(&cfg_ok).expect("fake /usage probe must succeed");
        assert_eq!(summary.five_hour.as_ref().and_then(|w| w.remaining_pct), Some(62));
        assert_eq!(summary.five_hour.as_ref().and_then(|w| w.used_pct_tenths), Some(380));
        assert_eq!(summary.seven_day.as_ref().and_then(|w| w.remaining_pct), Some(26));
        assert_eq!(summary.seven_day.as_ref().and_then(|w| w.used_pct_tenths), Some(740));
        assert!(summary.five_hour.as_ref().and_then(|w| w.resets_at_epoch).is_some());
        assert!(summary.seven_day.as_ref().and_then(|w| w.resets_at_epoch).is_some());
        let dbg = format!("{summary:?}");
        assert!(
            !dbg.contains("CANARY_FAKE_PROBE_USER"),
            "account info must never leak into summary"
        );

        // 2. Fake `claude` showing a folder trust prompt -> MUST abort honestly with TrustPrompt.
        let fake_trust = dir.join("fake_claude_trust.cmd");
        fs::write(
            &fake_trust,
            "@echo off\r\n\
             echo Quick safety check: Is this a project you created?\r\n\
             echo Do you trust the files in this folder?\r\n\
             echo ^> 1. Yes, proceed\r\n\
             ping -n 6 127.0.0.1 >nul\r\n",
        )
        .expect("write fake_trust");
        let cfg_trust = ClaudeProbeConfig {
            program: "cmd.exe".into(),
            args: vec!["/C".into(), fake_trust.to_string_lossy().into_owned()],
            cwd: dir.clone(),
            total_timeout: Duration::from_secs(5),
            ready_timeout: Duration::from_secs(4),
        };
        let err_trust = run_claude_usage_probe(&cfg_trust).expect_err("trust prompt must abort");
        assert_eq!(err_trust, ClaudeProbeError::TrustPrompt);
        assert_eq!(err_trust.user_hint_tr(), "ilk mesajdan sonra güncellenir");

        // 3. Hanging fake `claude` -> MUST time out cleanly and reap child process.
        let fake_hang = dir.join("fake_claude_hang.cmd");
        fs::write(
            &fake_hang,
            "@echo off\r\n\
             echo Starting Claude...\r\n\
             ping -n 15 127.0.0.1 >nul\r\n",
        )
        .expect("write fake_hang");
        let cfg_hang = ClaudeProbeConfig {
            program: "cmd.exe".into(),
            args: vec!["/C".into(), fake_hang.to_string_lossy().into_owned()],
            cwd: dir.clone(),
            total_timeout: Duration::from_millis(900),
            ready_timeout: Duration::from_millis(700),
        };
        let err_timeout = run_claude_usage_probe(&cfg_hang).expect_err("hang must timeout");
        assert_eq!(err_timeout, ClaudeProbeError::Timeout);

        let _ = fs::remove_dir_all(&dir);
    }
}
