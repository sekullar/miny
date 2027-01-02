//! Lightweight, UI-independent session manager owning ConPTY (`ade_term::Session`)
//! lifecycles and process-tree measurements.

use std::{
    collections::{BTreeMap, HashMap, HashSet},
    env,
    ffi::OsString,
    path::{Path, PathBuf},
    process::Command,
    sync::Arc,
    time::Duration,
};

use ade_term::{Session as TermSession, SpawnOptions};

pub mod room_launch;
pub use room_launch::{RoomLaunch, remove_leftover, resolve_room_bin};

#[derive(Clone, Copy, Debug, Eq, Hash, PartialEq)]
pub struct SessionId(pub u64);

impl SessionId {
    pub fn as_ui_id(self) -> String {
        format!("s{}", self.0)
    }

    pub fn parse_ui_id(id: &str) -> Option<Self> {
        id.strip_prefix('s')?.parse::<u64>().ok().map(Self)
    }
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum AgentKind {
    Claude,
    Codex,
    Agy,
    Shell,
}

impl AgentKind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Claude => "Claude",
            Self::Codex => "Codex",
            Self::Agy => "agy",
            Self::Shell => "Kabuk",
        }
    }

    pub fn command(self) -> Option<(&'static str, &'static str)> {
        match self {
            Self::Claude => Some(("claude", "MINY_CLAUDE_BIN")),
            Self::Codex => Some(("codex", "MINY_CODEX_BIN")),
            Self::Agy => Some(("agy", "MINY_AGY_BIN")),
            Self::Shell => None,
        }
    }

    /// CLI arguments appended to resume the most recent conversation in the same folder, if supported.
    pub fn continue_args(self) -> Option<&'static [&'static str]> {
        match self {
            Self::Claude => Some(&["--continue"]),
            Self::Agy => Some(&["--continue"]),
            Self::Codex => Some(&["resume", "--last"]),
            Self::Shell => None,
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SessionState {
    Running,
    Finished(Option<i32>),
    Error(Option<i32>),
    ClosedTab,
    NotFound,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub struct TerminalConfig {
    pub cols: u16,
    pub lines: u16,
    pub cell_width: u16,
    pub cell_height: u16,
    pub scrollback: usize,
}

impl Default for TerminalConfig {
    fn default() -> Self {
        Self {
            cols: 120,
            lines: 30,
            cell_width: 8,
            cell_height: 16,
            scrollback: 10_000,
        }
    }
}

#[derive(Clone, Debug)]
pub struct SessionInfo {
    pub id: SessionId,
    pub agent: AgentKind,
    pub cwd: PathBuf,
    pub title: String,
    pub state: SessionState,
    pub tab_open: bool,
    pub ram_bytes: Option<u64>,
    pub unread: bool,
}

pub struct ProjectGroup<'a> {
    pub project: String,
    pub sessions: Vec<&'a SessionInfo>,
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum SpawnOutcome {
    Started(SessionId),
    NotFound {
        id: SessionId,
        message: String,
        env_var: String,
    },
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct RamSnapshot {
    pub changed: bool,
    pub total_ram_bytes: Option<u64>,
    pub app_ram_bytes: Option<u64>,
}

pub struct ManagedSession {
    pub info: SessionInfo,
    command: CommandSpec,
    terminal: Option<TermSession>,
    live_pid: Option<u32>,
    temp_settings_file: Option<PathBuf>,
    temp_mcp_file: Option<PathBuf>,
    room_launch: Option<RoomLaunch>,
    selected_mcps: Vec<String>,
    descendant_images: Vec<String>,
    /// Other agent CLIs (`agy`, `codex`, `claude`) running inside this session's process tree,
    /// e.g. a task the agent handed to another agent through its shell. Kind names, deduplicated.
    delegates: Vec<String>,
    launch_notice: Option<String>,
}

impl ManagedSession {
    pub fn terminal(&self) -> Option<&TermSession> {
        self.terminal.as_ref()
    }

    pub fn terminal_mut(&mut self) -> Option<&mut TermSession> {
        self.terminal.as_mut()
    }

    pub fn root_pid(&self) -> Option<u32> {
        self.live_pid
    }

    pub fn launch_notice(&self) -> Option<&str> {
        self.launch_notice.as_deref()
    }

    pub fn command_args(&self) -> &[String] {
        &self.command.args
    }

    pub fn temp_settings_file(&self) -> Option<&Path> {
        self.temp_settings_file.as_deref()
    }

    pub fn temp_mcp_file(&self) -> Option<&Path> {
        self.temp_mcp_file.as_deref()
    }

    pub fn selected_mcps(&self) -> &[String] {
        &self.selected_mcps
    }

    /// Latest ToolHelp32 descendant executable image names (image basenames ONLY; never command lines).
    pub fn descendant_images(&self) -> &[String] {
        &self.descendant_images
    }

    /// Agent CLIs found running under this session (`"agy"`, `"codex"`, `"claude"`), without the
    /// session's own kind. Image names only; never command lines.
    pub fn delegates(&self) -> &[String] {
        &self.delegates
    }

    pub fn is_alive(&self) -> bool {
        matches!(self.info.state, SessionState::Running | SessionState::ClosedTab)
            && self.terminal.as_ref().is_some_and(|t| !t.has_exited())
    }

    fn cleanup_temp_files(&mut self) {
        if let Some(path) = self.temp_settings_file.take() {
            let _ = std::fs::remove_file(path);
        }
        if let Some(path) = self.temp_mcp_file.take() {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[derive(Clone, Debug)]
struct CommandSpec {
    program: String,
    base_args: Vec<String>,
    args: Vec<String>,
    cwd: PathBuf,
    lookup: Option<(String, String)>,
}

/// Returns `true` for inherited environment variable names that must be cleared when Miny
/// launches a Claude Code child process (prevents nested session/identity mixing).
pub fn is_scrubbed_claude_env_key(key: &str) -> bool {
    let upper = key.to_ascii_uppercase();
    upper.starts_with("CLAUDE_CODE_") || upper.starts_with("ORCA_")
}

/// Collect currently inherited `CLAUDE_CODE_*` / `ORCA_*` environment variable names without
/// modifying the parent process environment.
pub fn collect_scrubbed_claude_env_keys() -> Vec<String> {
    let mut keys = Vec::new();
    let mut seen_upper = HashSet::new();
    for (k, _) in env::vars_os() {
        let Some(name) = k.to_str() else {
            continue;
        };
        if !is_scrubbed_claude_env_key(name) {
            continue;
        }
        let dedup_key = if cfg!(windows) {
            name.to_ascii_uppercase()
        } else {
            name.to_owned()
        };
        if seen_upper.insert(dedup_key) {
            keys.push(name.to_owned());
        }
    }
    keys.sort();
    keys
}

/// Strip inherited `CLAUDE_CODE_*` / `ORCA_*` variables from a `std::process::Command` child
/// environment using `Command::env_remove` without ever mutating the parent process environment.
pub fn apply_claude_env_scrub(cmd: &mut Command) {
    for (k, _) in env::vars_os() {
        if is_scrubbed_claude_env_key(&k.to_string_lossy()) {
            cmd.env_remove(&k);
        }
    }
}

#[cfg(windows)]
fn is_windows_cmd_program(program: &str) -> bool {
    Path::new(program)
        .file_name()
        .and_then(|n| n.to_str())
        .is_some_and(|n| n.eq_ignore_ascii_case("cmd.exe") || n.eq_ignore_ascii_case("cmd"))
}

#[cfg(windows)]
fn is_safe_cmd_env_key(key: &str) -> bool {
    !key.is_empty()
        && key
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-' | b'.'))
}

#[cfg(windows)]
fn escape_unquoted_cmd_arg(arg: &str) -> String {
    // `alacritty_terminal`'s Windows `push_escaped_arg` automatically double-quotes arguments
    // containing spaces/tabs (or empty strings), where cmd metacharacters are already literal.
    // Only unquoted arguments need caret-escaping for cmd.exe metacharacters.
    if arg.is_empty() || arg.bytes().any(|b| matches!(b, b' ' | b'\t')) {
        return arg.to_owned();
    }
    let mut out = String::with_capacity(arg.len());
    for ch in arg.chars() {
        if matches!(ch, '&' | '|' | '<' | '>' | '^' | '(' | ')') {
            out.push('^');
        }
        out.push(ch);
    }
    out
}

fn normalize_windows_cmd_args(program: &str, args: Vec<String>) -> Vec<String> {
    #[cfg(windows)]
    {
        if is_windows_cmd_program(program)
            && args.len() >= 3
            && args[0].eq_ignore_ascii_case("/C")
            && !args[1].eq_ignore_ascii_case("call")
            && args[1..].iter().any(|a| a.contains(' ') || a.contains('\t'))
        {
            // Prevent Windows `cmd.exe /C` from stripping the first and last quotes when both
            // the wrapped `.cmd` path and an argument (e.g. `--settings <path>`) contain spaces.
            let mut out = Vec::with_capacity(args.len() + 1);
            out.push(args[0].clone());
            out.push("call".to_owned());
            out.extend_from_slice(&args[1..]);
            return out;
        }
    }
    #[cfg(not(windows))]
    let _ = program;
    args
}

/// Build a child-side clean-environment ConPTY invocation so `CLAUDE_CODE_*` / `ORCA_*` variables
/// are unset inside the spawned child process WITHOUT mutating the parent process environment.
///
/// Why child-side wrapping on ConPTY:
/// - `ade_term::SpawnOptions` (outside write scope) does not expose an environment map.
/// - Even `alacritty_terminal::tty::Options.env` on Windows (`conpty.rs`) only merges additive
///   overrides onto `std::env::vars_os()` and provides no key-removal mechanism.
/// - When no `CLAUDE_CODE_*` / `ORCA_*` variables are present in the parent process, the command
///   is launched directly with zero wrapper overhead.
fn apply_conpty_claude_env_scrub(
    program: String,
    args: Vec<String>,
    scrubbed_keys: &[String],
) -> (String, Vec<String>) {
    if scrubbed_keys.is_empty() {
        let normalized = normalize_windows_cmd_args(&program, args);
        return (program, normalized);
    }

    #[cfg(windows)]
    {
        let safe_keys: Vec<&str> = scrubbed_keys
            .iter()
            .map(String::as_str)
            .filter(|k| is_safe_cmd_env_key(k))
            .collect();
        if safe_keys.is_empty() {
            let normalized = normalize_windows_cmd_args(&program, args);
            return (program, normalized);
        }

        let is_cmd = is_windows_cmd_program(&program);
        let comspec = if is_cmd {
            program.clone()
        } else {
            env::var_os("COMSPEC")
                .map(|s| s.to_string_lossy().into_owned())
                .unwrap_or_else(|| "cmd.exe".to_owned())
        };

        // Preserve inline `cmd.exe /C "<shell command>"` invocations (e.g. SpawnCustom tests).
        if is_cmd
            && args.len() == 2
            && args[0].eq_ignore_ascii_case("/C")
            && !Path::new(&args[1]).is_file()
        {
            if !args[1].contains('"') {
                let mut chain = String::new();
                for key in &safe_keys {
                    chain.push_str("set ");
                    chain.push_str(key);
                    chain.push_str("=&");
                }
                chain.push_str(&args[1]);
                return (comspec, vec!["/D".to_owned(), "/C".to_owned(), chain]);
            }
            let mut out = Vec::with_capacity(safe_keys.len() + 6);
            out.push("/D".to_owned());
            out.push("/C".to_owned());
            out.push("set".to_owned());
            for (idx, key) in safe_keys.iter().enumerate() {
                if idx + 1 < safe_keys.len() {
                    out.push(format!("{key}=&set"));
                } else {
                    out.push(format!("{key}=&{comspec}"));
                }
            }
            out.push("/D".to_owned());
            out.push("/C".to_owned());
            out.push(args[1].clone());
            return (comspec, out);
        }

        // Unwrap an existing `cmd.exe /C [call] <target> [args...]` to avoid double wrapping.
        let (target, rest): (String, Vec<String>) =
            if is_cmd && args.len() >= 2 && args[0].eq_ignore_ascii_case("/C") {
                if args.len() >= 3 && args[1].eq_ignore_ascii_case("call") {
                    (args[2].clone(), args[3..].to_vec())
                } else {
                    (args[1].clone(), args[2..].to_vec())
                }
            } else {
                (program, args)
            };

        let mut out = Vec::with_capacity(safe_keys.len() + rest.len() + 4);
        out.push("/D".to_owned());
        out.push("/C".to_owned());
        out.push("set".to_owned());
        for (idx, key) in safe_keys.iter().enumerate() {
            if idx + 1 < safe_keys.len() {
                out.push(format!("{key}=&set"));
            } else {
                out.push(format!("{key}=&call"));
            }
        }
        out.push(escape_unquoted_cmd_arg(&target));
        for arg in rest {
            out.push(escape_unquoted_cmd_arg(&arg));
        }
        (comspec, out)
    }

    #[cfg(not(windows))]
    {
        let mut out = Vec::with_capacity(scrubbed_keys.len() * 2 + args.len() + 2);
        for key in scrubbed_keys {
            out.push("-u".to_owned());
            out.push(key.clone());
        }
        out.push("--".to_owned());
        out.push(program);
        out.extend(args);
        ("env".to_owned(), out)
    }
}

/// Terminal history kept for Claude sessions. Claude keeps the whole conversation in its own
/// transcript (Ministur reads it from there), so Miny's copy of the scrollback is mostly
/// redundant; a full 10,000-line history costs 30-50 MB per session. Codex, agy and plain shells
/// keep the full history because the terminal is the only place their older output lives.
pub const CLAUDE_SCROLLBACK_LINES: usize = 3_000;

/// Scrollback depth actually used for `agent` when `requested` lines were asked for.
pub fn scrollback_limit(agent: AgentKind, requested: usize) -> usize {
    match agent {
        AgentKind::Claude => requested.min(CLAUDE_SCROLLBACK_LINES),
        _ => requested,
    }
}

fn spawn_term_session(
    agent: AgentKind,
    mut opts: SpawnOptions,
    wake: Arc<dyn Fn() + Send + Sync>,
) -> std::io::Result<TermSession> {
    opts.scrollback = scrollback_limit(agent, opts.scrollback);
    if agent == AgentKind::Claude {
        let scrubbed = collect_scrubbed_claude_env_keys();
        let (program, args) = apply_conpty_claude_env_scrub(opts.program, opts.args, &scrubbed);
        opts.program = program;
        opts.args = args;
    } else {
        opts.args = normalize_windows_cmd_args(&opts.program, opts.args);
    }
    TermSession::spawn(opts, wake)
}

pub struct SessionManager {
    next_id: u64,
    sessions: Vec<ManagedSession>,
    wake: Arc<dyn Fn() + Send + Sync>,
    claude_status_enabled: bool,
    /// Claude conversation id of each session (resumed with `--resume <id>` instead of `--continue`,
    /// which would reopen whatever conversation is newest in the folder).
    resume_ids: std::collections::HashMap<SessionId, String>,
}

impl Default for SessionManager {
    fn default() -> Self {
        Self::with_wake(Arc::new(|| {}))
    }
}

pub fn resolve_agent_executable(name: &str, env_var: &str) -> Option<PathBuf> {
    match explicit_override(env::var_os(env_var)) {
        Ok(Some(path)) => return Some(path),
        Err(()) => return None,
        Ok(None) => {}
    }
    if let Some(path) = env::var_os("PATH") {
        for dir in env::split_paths(&path) {
            for suffix in if cfg!(windows) {
                vec!["exe", "cmd", "bat"]
            } else {
                vec![""]
            } {
                let file_name = if suffix.is_empty() {
                    name.to_owned()
                } else {
                    format!("{name}.{suffix}")
                };
                let candidate = dir.join(file_name);
                if candidate.is_file() {
                    return Some(candidate);
                }
            }
        }
    }
    if name == "agy"
        && let Some(local) = env::var_os("LOCALAPPDATA")
    {
        let p = PathBuf::from(local).join("agy/bin/agy.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if name == "claude"
        && let Some(local) = env::var_os("LOCALAPPDATA")
    {
        let p = PathBuf::from(local).join("Microsoft/WinGet/Links/claude.exe");
        if p.is_file() {
            return Some(p);
        }
    }
    if name == "codex"
        && let Some(appdata) = env::var_os("APPDATA")
    {
        let p = PathBuf::from(appdata).join("npm/codex.cmd");
        if p.is_file() {
            return Some(p);
        }
    }
    None
}

fn explicit_override(value: Option<OsString>) -> Result<Option<PathBuf>, ()> {
    match value {
        None => Ok(None),
        Some(value) => {
            let path = PathBuf::from(value);
            path.is_file().then_some(Some(path)).ok_or(())
        }
    }
}

#[derive(Clone, Debug)]
pub struct PreparedClaudeLaunch {
    pub args: Vec<String>,
    pub temp_settings_file: Option<PathBuf>,
    pub temp_mcp_file: Option<PathBuf>,
    pub launch_notice: Option<String>,
}

/// A Claude conversation id is a UUID-like token; anything else is never put on a command line.
pub fn is_valid_resume_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Build the full Claude CLI argument vector for a single session, combining:
/// 1. Optional `--settings <miny-status tmp>` (when `claude_status_enabled`, respecting user `--settings`)
/// 2. Optional `--continue` (when resuming/continuing the folder's latest conversation)
/// 3. Per-session `--mcp-config <tmp> --strict-mcp-config` (respecting user `--mcp-config`)
pub fn prepare_claude_full_args(
    session_key: &str,
    cwd: &Path,
    base_args: &[String],
    continue_session: bool,
    selected_mcps: &[String],
    claude_status_enabled: bool,
) -> PreparedClaudeLaunch {
    prepare_claude_full_args_resume(
        session_key,
        cwd,
        base_args,
        continue_session,
        None,
        selected_mcps,
        claude_status_enabled,
    )
}

/// Like [`prepare_claude_full_args`], but resumes the exact conversation `resume_id` (when valid)
/// with `--resume <id>`; otherwise falls back to `--continue` (newest conversation in the folder).
pub fn prepare_claude_full_args_resume(
    session_key: &str,
    cwd: &Path,
    base_args: &[String],
    continue_session: bool,
    resume_id: Option<&str>,
    selected_mcps: &[String],
    claude_status_enabled: bool,
) -> PreparedClaudeLaunch {
    let mut notices: Vec<String> = Vec::new();
    let (mut args, temp_settings_file) = if claude_status_enabled {
        let status_bin = ade_usage::resolve_miny_status_bin();
        let temp_dir = ade_usage::default_temp_settings_dir();
        match ade_usage::prepare_claude_launch_settings(
            session_key,
            status_bin.as_deref(),
            &temp_dir,
            base_args,
        ) {
            ade_usage::ClaudeLaunchSettings::Applied { args, temp_file } => (args, Some(temp_file)),
            ade_usage::ClaudeLaunchSettings::HelperMissing { args, reason }
            | ade_usage::ClaudeLaunchSettings::UserSettingsPreserved { args, reason } => {
                notices.push(reason);
                (args, None)
            }
        }
    } else {
        (base_args.to_vec(), None)
    };

    let user_chose_conversation = args
        .iter()
        .any(|a| matches!(a.as_str(), "--continue" | "-c" | "--resume" | "-r"));
    if !user_chose_conversation {
        if let Some(id) = resume_id.filter(|r| is_valid_resume_id(r)) {
            args.push("--resume".to_owned());
            args.push(id.to_owned());
        } else if continue_session {
            args.push("--continue".to_owned());
        }
    }

    let claude_cfg = ade_state::default_claude_config_path();
    let mcp_tmp_dir = ade_state::default_mcp_temp_dir();
    let (args, temp_mcp_file) = match ade_state::prepare_claude_mcp_args(
        session_key,
        claude_cfg.as_deref(),
        Some(cwd),
        &mcp_tmp_dir,
        &args,
        selected_mcps,
    ) {
        ade_state::ClaudeMcpLaunch::Applied {
            args,
            temp_file,
            missing_names,
            ..
        } => {
            if !missing_names.is_empty() {
                notices.push(format!(
                    "Seçilen bazı MCP sunucuları yapılandırmada bulunamadı: {}",
                    missing_names.join(", ")
                ));
            }
            (args, Some(temp_file))
        }
        ade_state::ClaudeMcpLaunch::UserMcpConfigPreserved { args, reason }
        | ade_state::ClaudeMcpLaunch::WriteFailed { args, reason } => {
            notices.push(reason);
            (args, None)
        }
    };

    let launch_notice = (!notices.is_empty()).then(|| notices.join(" · "));
    PreparedClaudeLaunch {
        args,
        temp_settings_file,
        temp_mcp_file,
        launch_notice,
    }
}

fn append_agent_continue_args(agent: AgentKind, base_args: &[String]) -> Vec<String> {
    let mut args = base_args.to_vec();
    let Some(extra) = agent.continue_args() else {
        return args;
    };
    match agent {
        AgentKind::Claude | AgentKind::Agy => {
            if !args.iter().any(|a| a == "--continue" || a == "-c") {
                args.push("--continue".to_owned());
            }
        }
        AgentKind::Codex => {
            let has_resume = args.iter().any(|a| a == "resume");
            if !has_resume {
                for tok in extra {
                    args.push((*tok).to_owned());
                }
            }
        }
        AgentKind::Shell => {}
    }
    args
}

#[cfg(test)]
fn prepare_claude_args(
    session_key: &str,
    base_args: &[String],
) -> (Vec<String>, Option<PathBuf>, Option<String>) {
    let status_bin = ade_usage::resolve_miny_status_bin();
    let temp_dir = ade_usage::default_temp_settings_dir();
    match ade_usage::prepare_claude_launch_settings(
        session_key,
        status_bin.as_deref(),
        &temp_dir,
        base_args,
    ) {
        ade_usage::ClaudeLaunchSettings::Applied { args, temp_file } => {
            (args, Some(temp_file), None)
        }
        ade_usage::ClaudeLaunchSettings::HelperMissing { args, reason }
        | ade_usage::ClaudeLaunchSettings::UserSettingsPreserved { args, reason } => {
            (args, None, Some(reason))
        }
    }
}

fn append_room_args(args: &mut Vec<String>, room_launch: Option<&RoomLaunch>) {
    if let Some(launch) = room_launch {
        args.extend(launch.args().iter().cloned());
    }
}

fn folder_title(cwd: &Path) -> String {
    cwd.file_name()
        .unwrap_or(cwd.as_os_str())
        .to_string_lossy()
        .into_owned()
}

fn resolve_shell_command(shell: Option<&str>) -> (String, Vec<String>) {
    let explicit = shell
        .map(OsString::from)
        .or_else(|| env::var_os("MINY_SHELL").filter(|s| !s.is_empty()));
    let Some(raw) = explicit else {
        if cfg!(windows) {
            return ("powershell.exe".into(), vec!["-NoLogo".into()]);
        }
        return ("sh".into(), Vec::new());
    };
    let (program, args) = command_invocation(PathBuf::from(raw));
    let program_str = program.to_string_lossy().into_owned();
    let mut args_str = args
        .into_iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect::<Vec<_>>();
    #[cfg(windows)]
    if args_str.is_empty() && program_str.to_ascii_lowercase().ends_with("powershell.exe") {
        args_str.push("-NoLogo".into());
    }
    (program_str, args_str)
}

impl SessionManager {
    pub fn with_wake(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        Self {
            next_id: 0,
            sessions: Vec::new(),
            wake,
            claude_status_enabled: true,
            resume_ids: std::collections::HashMap::new(),
        }
    }

    /// Remember (or clear) the conversation id used to resume `id` precisely.
    pub fn set_resume_id(&mut self, id: SessionId, resume_id: Option<String>) {
        match resume_id.filter(|r| is_valid_resume_id(r)) {
            Some(r) => {
                self.resume_ids.insert(id, r);
            }
            None => {
                self.resume_ids.remove(&id);
            }
        }
    }

    pub fn resume_id(&self, id: SessionId) -> Option<&str> {
        self.resume_ids.get(&id).map(String::as_str)
    }

    pub fn set_claude_status_enabled(&mut self, enabled: bool) {
        self.claude_status_enabled = enabled;
    }

    pub fn claude_status_enabled(&self) -> bool {
        self.claude_status_enabled
    }

    /// Sweep stale Miny temporary Claude `--settings` and `--mcp-config` files left over from
    /// crashed instances.
    pub fn cleanup_stale_temp_settings() -> usize {
        Self::cleanup_stale_temp_files()
    }

    /// Sweep stale Miny temporary files (`claude-settings-*.json` and `claude-mcp-*.json`).
    pub fn cleanup_stale_temp_files() -> usize {
        let settings =
            ade_usage::cleanup_stale_temp_settings(&ade_usage::default_temp_settings_dir());
        let mcp = ade_state::cleanup_stale_mcp_configs(&ade_state::default_mcp_temp_dir());
        settings + mcp
    }

    /// The id the next started session gets.
    pub fn next_session_id(&self) -> SessionId {
        SessionId(self.next_id + 1)
    }

    pub fn sessions(&self) -> &[ManagedSession] {
        &self.sessions
    }

    pub fn sessions_mut(&mut self) -> &mut [ManagedSession] {
        &mut self.sessions
    }

    pub fn session(&self, id: SessionId) -> Option<&ManagedSession> {
        self.sessions.iter().find(|s| s.info.id == id)
    }

    pub fn session_mut(&mut self, id: SessionId) -> Option<&mut ManagedSession> {
        self.sessions.iter_mut().find(|s| s.info.id == id)
    }

    pub fn session_index(&self, id: SessionId) -> Option<usize> {
        self.sessions.iter().position(|s| s.info.id == id)
    }

    pub fn has_live_processes(&self) -> bool {
        self.sessions.iter().any(|s| s.live_pid.is_some())
    }

    pub fn set_active_visibility(&self, active: Option<SessionId>) {
        for s in &self.sessions {
            if let Some(terminal) = &s.terminal {
                terminal.set_visible(active == Some(s.info.id) && s.info.tab_open);
            }
        }
    }

    pub fn spawn(
        &mut self,
        agent: AgentKind,
        cwd: impl AsRef<Path>,
        shell: Option<&str>,
    ) -> Result<SessionId, String> {
        match self.spawn_with_config(agent, cwd, shell, TerminalConfig::default())? {
            SpawnOutcome::Started(id) => Ok(id),
            SpawnOutcome::NotFound { message, .. } => Err(message),
        }
    }

    pub fn spawn_with_config(
        &mut self,
        agent: AgentKind,
        cwd: impl AsRef<Path>,
        shell: Option<&str>,
        config: TerminalConfig,
    ) -> Result<SpawnOutcome, String> {
        let cwd = cwd.as_ref().to_path_buf();
        if agent == AgentKind::Shell || shell.is_some() {
            let (program, args) = resolve_shell_command(shell);
            let id = self.spawn_exact(
                agent,
                cwd,
                program,
                args.clone(),
                args,
                None,
                None,
                None,
                None,
                Vec::new(),
                None,
                config,
            )?;
            return Ok(SpawnOutcome::Started(id));
        }
        let (name, env_var) = agent.command().expect("agent has command");
        self.spawn_named_with_config(agent, cwd, name, env_var, config)
    }

    pub fn spawn_named_with_config(
        &mut self,
        agent: AgentKind,
        cwd: PathBuf,
        name: &str,
        env_var: &str,
        config: TerminalConfig,
    ) -> Result<SpawnOutcome, String> {
        self.spawn_named_inner(agent, cwd, None, true, name, env_var, false, None, config)
    }

    /// Starts an agent of an open room. Claude goes on in `resume_id`; everything else starts a new
    /// conversation, because "the last one" of Codex or agy may belong to other work.
    pub fn spawn_in_room(
        &mut self,
        agent: AgentKind,
        cwd: PathBuf,
        resume_id: Option<String>,
        launch: RoomLaunch,
        config: TerminalConfig,
    ) -> Result<SessionId, String> {
        let Some((name, env_var)) = agent.command() else {
            return Err("Kabuk oturumu ortak odaya alınamaz.".to_owned());
        };
        let Some(path) = resolve_agent_executable(name, env_var) else {
            return Err(format!("{} bulunamadı (PATH veya {env_var})", agent.label()));
        };
        let (program, raw_args) = command_invocation(path);
        let base_args: Vec<String> = raw_args
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let is_claude = agent == AgentKind::Claude;
        let resume_id = resume_id.filter(|r| is_claude && is_valid_resume_id(r));
        let mut args = base_args.clone();
        let (mut temp_settings_file, mut temp_mcp_file, mut launch_notice) = (None, None, None);
        if is_claude {
            let prepared = prepare_claude_full_args_resume(
                &self.next_session_id().as_ui_id(),
                &cwd,
                &base_args,
                false,
                resume_id.as_deref(),
                &[],
                self.claude_status_enabled,
            );
            args = prepared.args;
            temp_settings_file = prepared.temp_settings_file;
            temp_mcp_file = prepared.temp_mcp_file;
            launch_notice = prepared.launch_notice;
        }
        append_room_args(&mut args, Some(&launch));

        let id = self.spawn_exact(
            agent,
            cwd,
            program.to_string_lossy().into_owned(),
            base_args,
            args,
            Some((name.to_owned(), env_var.to_owned())),
            temp_settings_file,
            temp_mcp_file,
            Some(launch),
            Vec::new(),
            launch_notice,
            config,
        )?;
        self.set_resume_id(id, resume_id);
        Ok(id)
    }

    /// Restore a previously persisted session on startup using the agent's `--continue` /
    /// `resume --last` mechanism. Never fails fatally: missing folders, missing executables, or
    /// launch errors stay as visible `NotFound` / `Error` records so the app starts cleanly.
    pub fn spawn_restored_with_config(
        &mut self,
        agent: AgentKind,
        cwd: PathBuf,
        title: String,
        tab_open: bool,
        config: TerminalConfig,
    ) -> SpawnOutcome {
        self.spawn_resumed_with_config(agent, cwd, title, tab_open, None, config)
    }

    /// Restore a session; for Claude with a known `resume_id` the exact conversation is resumed.
    pub fn spawn_resumed_with_config(
        &mut self,
        agent: AgentKind,
        cwd: PathBuf,
        title: String,
        tab_open: bool,
        resume_id: Option<String>,
        config: TerminalConfig,
    ) -> SpawnOutcome {
        if !cwd.is_dir() {
            self.next_id += 1;
            let id = SessionId(self.next_id);
            let env_var = agent.command().map_or("", |(_, e)| e).to_owned();
            let lookup = agent
                .command()
                .map(|(n, e)| (n.to_owned(), e.to_owned()));
            self.sessions.push(ManagedSession {
                info: SessionInfo {
                    id,
                    agent,
                    cwd: cwd.clone(),
                    title,
                    state: SessionState::NotFound,
                    tab_open,
                    ram_bytes: None,
                    unread: false,
                },
                command: CommandSpec {
                    program: agent.command().map_or_else(String::new, |(n, _)| n.to_owned()),
                    base_args: Vec::new(),
                    args: Vec::new(),
                    cwd,
                    lookup,
                },
                terminal: None,
                live_pid: None,
                temp_settings_file: None,
                temp_mcp_file: None,
                room_launch: None,
                selected_mcps: Vec::new(),
                descendant_images: Vec::new(),
                delegates: Vec::new(),
                launch_notice: Some("Çalışma klasörü bulunamadı".into()),
            });
            return SpawnOutcome::NotFound {
                id,
                message: "Çalışma klasörü bulunamadı".into(),
                env_var,
            };
        }

        if agent == AgentKind::Shell {
            let (program, args) = resolve_shell_command(None);
            match self.spawn_exact(
                agent,
                cwd.clone(),
                program.clone(),
                args.clone(),
                args.clone(),
                None,
                None,
                None,
                None,
                Vec::new(),
                None,
                config,
            ) {
                Ok(id) => {
                    if let Some(s) = self.session_mut(id) {
                        if !title.trim().is_empty() {
                            s.info.title = title;
                        }
                        if !tab_open {
                            s.info.tab_open = false;
                            if s.info.state == SessionState::Running {
                                s.info.state = SessionState::ClosedTab;
                            }
                            if let Some(t) = &s.terminal {
                                t.set_visible(false);
                            }
                        }
                    }
                    return SpawnOutcome::Started(id);
                }
                Err(msg) => {
                    self.next_id += 1;
                    let id = SessionId(self.next_id);
                    self.sessions.push(ManagedSession {
                        info: SessionInfo {
                            id,
                            agent,
                            cwd: cwd.clone(),
                            title,
                            state: SessionState::Error(None),
                            tab_open,
                            ram_bytes: None,
                            unread: false,
                        },
                        command: CommandSpec {
                            program,
                            base_args: args.clone(),
                            args,
                            cwd,
                            lookup: None,
                        },
                        terminal: None,
                        live_pid: None,
                        temp_settings_file: None,
                        temp_mcp_file: None,
                        room_launch: None,
                        selected_mcps: Vec::new(),
                        descendant_images: Vec::new(),
                        delegates: Vec::new(),
                        launch_notice: Some(msg.clone()),
                    });
                    return SpawnOutcome::NotFound {
                        id,
                        message: msg,
                        env_var: String::new(),
                    };
                }
            }
        }

        let (name, env_var) = agent.command().expect("agent has command");
        match self.spawn_named_inner(
            agent,
            cwd.clone(),
            Some(title.clone()),
            tab_open,
            name,
            env_var,
            true,
            resume_id.clone(),
            config,
        ) {
            Ok(outcome) => outcome,
            Err(msg) => {
                self.next_id += 1;
                let id = SessionId(self.next_id);
                self.sessions.push(ManagedSession {
                    info: SessionInfo {
                        id,
                        agent,
                        cwd: cwd.clone(),
                        title,
                        state: SessionState::Error(None),
                        tab_open,
                        ram_bytes: None,
                        unread: false,
                    },
                    command: CommandSpec {
                        program: name.to_owned(),
                        base_args: Vec::new(),
                        args: Vec::new(),
                        cwd,
                        lookup: Some((name.to_owned(), env_var.to_owned())),
                    },
                    terminal: None,
                    live_pid: None,
                    temp_settings_file: None,
                    temp_mcp_file: None,
                    room_launch: None,
                    selected_mcps: Vec::new(),
                    descendant_images: Vec::new(),
                    delegates: Vec::new(),
                    launch_notice: Some(msg.clone()),
                });
                SpawnOutcome::NotFound {
                    id,
                    message: msg,
                    env_var: env_var.to_owned(),
                }
            }
        }
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_named_inner(
        &mut self,
        agent: AgentKind,
        cwd: PathBuf,
        title_override: Option<String>,
        tab_open: bool,
        name: &str,
        env_var: &str,
        continue_session: bool,
        resume_id: Option<String>,
        config: TerminalConfig,
    ) -> Result<SpawnOutcome, String> {
        if agent == AgentKind::Agy {
            remove_leftover(&cwd);
        }
        let Some(path) = resolve_agent_executable(name, env_var) else {
            self.next_id += 1;
            let id = SessionId(self.next_id);
            let title = title_override
                .filter(|t| !t.trim().is_empty())
                .unwrap_or_else(|| format!("{} bulunamadı", agent.label()));
            let message = format!("{} bulunamadı (PATH veya {env_var})", agent.label());
            self.sessions.push(ManagedSession {
                info: SessionInfo {
                    id,
                    agent,
                    cwd: cwd.clone(),
                    title,
                    state: SessionState::NotFound,
                    tab_open,
                    ram_bytes: None,
                    unread: true,
                },
                command: CommandSpec {
                    program: name.to_owned(),
                    base_args: Vec::new(),
                    args: Vec::new(),
                    cwd,
                    lookup: Some((name.to_owned(), env_var.to_owned())),
                },
                terminal: None,
                live_pid: None,
                temp_settings_file: None,
                temp_mcp_file: None,
                room_launch: None,
                selected_mcps: Vec::new(),
                descendant_images: Vec::new(),
                delegates: Vec::new(),
                launch_notice: None,
            });
            return Ok(SpawnOutcome::NotFound {
                id,
                message,
                env_var: env_var.to_owned(),
            });
        };
        let (program, raw_args) = command_invocation(path);
        let base_args: Vec<String> = raw_args
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        let next_session_id = self.next_session_id();
        let (final_args, temp_settings_file, temp_mcp_file, launch_notice) =
            if agent == AgentKind::Claude {
                let prepared = prepare_claude_full_args_resume(
                    &next_session_id.as_ui_id(),
                    &cwd,
                    &base_args,
                    continue_session,
                    resume_id.as_deref(),
                    &[],
                    self.claude_status_enabled,
                );
                (
                    prepared.args,
                    prepared.temp_settings_file,
                    prepared.temp_mcp_file,
                    prepared.launch_notice,
                )
            } else if continue_session {
                (
                    append_agent_continue_args(agent, &base_args),
                    None,
                    None,
                    None,
                )
            } else {
                (base_args.clone(), None, None, None)
            };
        let id = self.spawn_exact(
            agent,
            cwd,
            program.to_string_lossy().into_owned(),
            base_args,
            final_args,
            Some((name.to_owned(), env_var.to_owned())),
            temp_settings_file,
            temp_mcp_file,
            None,
            Vec::new(),
            launch_notice,
            config,
        )?;
        if agent == AgentKind::Claude {
            self.set_resume_id(id, resume_id);
        }
        if let Some(s) = self.session_mut(id) {
            if let Some(t) = title_override.filter(|t| !t.trim().is_empty()) {
                s.info.title = t;
            }
            if !tab_open {
                s.info.tab_open = false;
                if s.info.state == SessionState::Running {
                    s.info.state = SessionState::ClosedTab;
                }
                if let Some(t) = &s.terminal {
                    t.set_visible(false);
                }
            }
        }
        Ok(SpawnOutcome::Started(id))
    }

    pub fn spawn_fake(
        &mut self,
        agent: AgentKind,
        cwd: impl AsRef<Path>,
        program: impl Into<OsString>,
        args: Vec<OsString>,
    ) -> Result<SessionId, String> {
        self.spawn_fake_with_config(agent, cwd, program, args, TerminalConfig::default())
    }

    pub fn spawn_fake_with_config(
        &mut self,
        agent: AgentKind,
        cwd: impl AsRef<Path>,
        program: impl Into<OsString>,
        args: Vec<OsString>,
        config: TerminalConfig,
    ) -> Result<SessionId, String> {
        let collected: Vec<String> = args
            .into_iter()
            .map(|a| a.to_string_lossy().into_owned())
            .collect();
        self.spawn_exact(
            agent,
            cwd.as_ref().to_path_buf(),
            program.into().to_string_lossy().into_owned(),
            collected.clone(),
            collected,
            None,
            None,
            None,
            None,
            Vec::new(),
            None,
            config,
        )
    }

    #[allow(clippy::too_many_arguments)]
    fn spawn_exact(
        &mut self,
        agent: AgentKind,
        cwd: PathBuf,
        program: String,
        base_args: Vec<String>,
        args: Vec<String>,
        lookup: Option<(String, String)>,
        temp_settings_file: Option<PathBuf>,
        temp_mcp_file: Option<PathBuf>,
        room_launch: Option<RoomLaunch>,
        selected_mcps: Vec<String>,
        launch_notice: Option<String>,
        config: TerminalConfig,
    ) -> Result<SessionId, String> {
        let terminal = spawn_term_session(
            agent,
            SpawnOptions {
                program: program.clone(),
                args: args.clone(),
                cwd: Some(cwd.clone()),
                cols: config.cols.max(1),
                lines: config.lines.max(1),
                cell_width: config.cell_width.max(1),
                cell_height: config.cell_height.max(1),
                scrollback: config.scrollback,
            },
            self.wake.clone(),
        )
        .map_err(|e| {
            if let Some(path) = &temp_settings_file {
                let _ = std::fs::remove_file(path);
            }
            if let Some(path) = &temp_mcp_file {
                let _ = std::fs::remove_file(path);
            }
            format!("{} başlatılamadı: {e}", agent.label())
        })?;
        let live_pid = terminal.process_id();
        self.next_id += 1;
        let id = SessionId(self.next_id);
        let title = folder_title(&cwd);
        self.sessions.push(ManagedSession {
            info: SessionInfo {
                id,
                agent,
                cwd: cwd.clone(),
                title,
                state: SessionState::Running,
                tab_open: true,
                ram_bytes: None,
                unread: false,
            },
            command: CommandSpec {
                program,
                base_args,
                args,
                cwd,
                lookup,
            },
            terminal: Some(terminal),
            live_pid,
            temp_settings_file,
            temp_mcp_file,
            room_launch,
            selected_mcps,
            descendant_images: Vec::new(),
            delegates: Vec::new(),
            launch_notice,
        });
        Ok(id)
    }

    pub fn close_tab(&mut self, id: SessionId) -> bool {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.info.id == id) {
            s.info.tab_open = false;
            if s.info.state == SessionState::Running {
                s.info.state = SessionState::ClosedTab;
            }
            if let Some(terminal) = &s.terminal {
                terminal.set_visible(false);
            }
            true
        } else {
            false
        }
    }

    pub fn reopen_tab(&mut self, id: SessionId) -> bool {
        if let Some(s) = self.sessions.iter_mut().find(|s| s.info.id == id) {
            s.info.tab_open = true;
            s.info.unread = false;
            if s.info.state == SessionState::ClosedTab {
                s.info.state = SessionState::Running;
            }
            true
        } else {
            false
        }
    }

    /// Pure in-memory exit poll over all ConPTY sessions (never calls ToolHelp32).
    pub fn poll(&mut self) -> bool {
        let mut changed = false;
        for s in &mut self.sessions {
            if matches!(s.info.state, SessionState::Running | SessionState::ClosedTab)
                && s.terminal.as_ref().is_some_and(TermSession::has_exited)
            {
                let code = s.terminal.as_ref().and_then(TermSession::exit_code);
                s.info.state = match code {
                    Some(0) => SessionState::Finished(Some(0)),
                    Some(other) => SessionState::Error(Some(other)),
                    None => SessionState::Finished(None),
                };
                s.info.unread = true;
                s.info.ram_bytes = None;
                s.live_pid = None;
                s.descendant_images.clear();
                s.delegates.clear();
                s.cleanup_temp_files();
                changed = true;
            }
        }
        changed
    }

    pub fn restart(&mut self, id: SessionId) -> Result<(), String> {
        self.restart_with_config(id, TerminalConfig::default())
    }

    /// Restart ONLY session `id` using its agent's continue/resume CLI flags (preserving session
    /// ID, list position, cwd, and title; touching NO other sessions). Works for both live
    /// sessions (e.g. MCP save / RAM warning button) and exited sessions.
    pub fn restart_with_continue(
        &mut self,
        id: SessionId,
        config: TerminalConfig,
        selected_mcps: Option<Vec<String>>,
    ) -> Result<Option<String>, String> {
        self.restart_session_keeping_conversation(id, config, selected_mcps, true)
    }

    /// Like [`Self::restart_with_continue`]; with `continue_conversation == false` the agent starts
    /// a fresh conversation (a session that never had one must not pick up the folder's newest
    /// conversation, which belongs to another session).
    pub fn restart_session_keeping_conversation(
        &mut self,
        id: SessionId,
        config: TerminalConfig,
        selected_mcps: Option<Vec<String>>,
        continue_conversation: bool,
    ) -> Result<Option<String>, String> {
        let _ = self.poll();
        let wake = self.wake.clone();
        let claude_status_enabled = self.claude_status_enabled;
        let resume_id = self.resume_ids.get(&id).cloned();
        let s = self
            .sessions
            .iter_mut()
            .find(|s| s.info.id == id)
            .ok_or_else(|| "oturum bulunamadı".to_owned())?;

        if s.info.agent == AgentKind::Shell {
            return Err("Kabuk oturumu devam ettirmeyi desteklemiyor".into());
        }
        if !s.command.cwd.is_dir() {
            return Err("Çalışma klasörü bulunamadı".into());
        }

        // Resolve executable if session was previously NotFound.
        let (program, base_args) = if s.info.state == SessionState::NotFound {
            let (name, env_var) = if let Some((name, env_var)) = &s.command.lookup {
                (name.clone(), env_var.clone())
            } else {
                let (name, env_var) = s
                    .info
                    .agent
                    .command()
                    .ok_or_else(|| "ajan komutu bulunamadı".to_owned())?;
                (name.to_owned(), env_var.to_owned())
            };
            let path = resolve_agent_executable(&name, &env_var).ok_or_else(|| {
                format!("{} bulunamadı (PATH veya {env_var})", s.info.agent.label())
            })?;
            let (prog, raw_args) = command_invocation(path);
            (
                prog.to_string_lossy().into_owned(),
                raw_args
                    .into_iter()
                    .map(|a| a.to_string_lossy().into_owned())
                    .collect::<Vec<_>>(),
            )
        } else {
            (s.command.program.clone(), s.command.base_args.clone())
        };

        let next_mcps = selected_mcps.unwrap_or_else(|| s.selected_mcps.clone());

        let (mut args, temp_settings_file, temp_mcp_file, launch_notice) =
            if s.info.agent == AgentKind::Claude {
                let prepared = prepare_claude_full_args_resume(
                    &s.info.id.as_ui_id(),
                    &s.command.cwd,
                    &base_args,
                    continue_conversation,
                    resume_id.as_deref(),
                    &next_mcps,
                    claude_status_enabled,
                );
                (
                    prepared.args,
                    prepared.temp_settings_file,
                    prepared.temp_mcp_file,
                    prepared.launch_notice,
                )
            } else {
                (
                    if continue_conversation {
                        append_agent_continue_args(s.info.agent, &base_args)
                    } else {
                        base_args.clone()
                    },
                    None,
                    None,
                    None,
                )
            };
        append_room_args(&mut args, s.room_launch.as_ref());

        // Terminate ONLY this session's previous process before spawning replacement.
        s.terminal = None;
        s.live_pid = None;
        s.descendant_images.clear();
        s.delegates.clear();
        s.cleanup_temp_files();

        let terminal = spawn_term_session(
            s.info.agent,
            SpawnOptions {
                program: program.clone(),
                args: args.clone(),
                cwd: Some(s.command.cwd.clone()),
                cols: config.cols.max(1),
                lines: config.lines.max(1),
                cell_width: config.cell_width.max(1),
                cell_height: config.cell_height.max(1),
                scrollback: config.scrollback,
            },
            wake,
        )
        .map_err(|e| {
            if let Some(p) = &temp_settings_file {
                let _ = std::fs::remove_file(p);
            }
            if let Some(p) = &temp_mcp_file {
                let _ = std::fs::remove_file(p);
            }
            s.info.state = SessionState::Error(None);
            format!("{} yeniden başlatılamadı: {e}", s.info.agent.label())
        })?;

        s.command.program = program;
        s.command.base_args = base_args;
        s.command.args = args;
        s.temp_settings_file = temp_settings_file;
        s.temp_mcp_file = temp_mcp_file;
        s.selected_mcps = next_mcps;
        s.launch_notice = launch_notice.clone();
        s.live_pid = terminal.process_id();
        s.terminal = Some(terminal);
        s.info.state = SessionState::Running;
        s.info.tab_open = true;
        s.info.unread = false;
        s.info.ram_bytes = None;
        Ok(launch_notice)
    }

    pub fn restart_with_config(
        &mut self,
        id: SessionId,
        config: TerminalConfig,
    ) -> Result<(), String> {
        let _ = self.poll();
        let wake = self.wake.clone();
        let claude_status_enabled = self.claude_status_enabled;
        let s = self
            .sessions
            .iter_mut()
            .find(|s| s.info.id == id)
            .ok_or_else(|| "oturum bulunamadı".to_owned())?;
        if matches!(s.info.state, SessionState::Running | SessionState::ClosedTab) || s.is_alive()
        {
            return Err("oturum hâlâ çalışıyor".into());
        }
        if s.info.state == SessionState::NotFound {
            let (name, env_var) = if let Some((name, env_var)) = &s.command.lookup {
                (name.clone(), env_var.clone())
            } else {
                let (name, env_var) = s
                    .info
                    .agent
                    .command()
                    .ok_or_else(|| "kabuk komutu bulunamadı".to_owned())?;
                (name.to_owned(), env_var.to_owned())
            };
            let path = resolve_agent_executable(&name, &env_var).ok_or_else(|| {
                format!("{} bulunamadı (PATH veya {env_var})", s.info.agent.label())
            })?;
            let (program, raw_args) = command_invocation(path);
            let program = program.to_string_lossy().into_owned();
            let base_args = raw_args
                .into_iter()
                .map(|a| a.to_string_lossy().into_owned())
                .collect::<Vec<_>>();
            let (mut args, temp_settings_file, temp_mcp_file, launch_notice) =
                if s.info.agent == AgentKind::Claude {
                    let prepared = prepare_claude_full_args(
                        &s.info.id.as_ui_id(),
                        &s.command.cwd,
                        &base_args,
                        false,
                        &s.selected_mcps,
                        claude_status_enabled,
                    );
                    (
                        prepared.args,
                        prepared.temp_settings_file,
                        prepared.temp_mcp_file,
                        prepared.launch_notice,
                    )
                } else {
                    (base_args.clone(), None, None, None)
                };
            append_room_args(&mut args, s.room_launch.as_ref());
            let terminal = spawn_term_session(
                s.info.agent,
                SpawnOptions {
                    program: program.clone(),
                    args: args.clone(),
                    cwd: Some(s.command.cwd.clone()),
                    cols: config.cols.max(1),
                    lines: config.lines.max(1),
                    cell_width: config.cell_width.max(1),
                    cell_height: config.cell_height.max(1),
                    scrollback: config.scrollback,
                },
                wake,
            )
            .map_err(|e| {
                if let Some(p) = &temp_settings_file {
                    let _ = std::fs::remove_file(p);
                }
                if let Some(p) = &temp_mcp_file {
                    let _ = std::fs::remove_file(p);
                }
                e.to_string()
            })?;
            s.cleanup_temp_files();
            s.command.program = program;
            s.command.base_args = base_args;
            s.command.args = args;
            s.temp_settings_file = temp_settings_file;
            s.temp_mcp_file = temp_mcp_file;
            s.launch_notice = launch_notice;
            s.live_pid = terminal.process_id();
            s.terminal = Some(terminal);
            s.info.title = folder_title(&s.info.cwd);
            s.info.state = SessionState::Running;
            s.info.tab_open = true;
            s.info.unread = false;
            s.info.ram_bytes = None;
            return Ok(());
        }
        if s.info.agent == AgentKind::Claude {
            let mut prepared = prepare_claude_full_args(
                &s.info.id.as_ui_id(),
                &s.command.cwd,
                &s.command.base_args,
                false,
                &s.selected_mcps,
                claude_status_enabled,
            );
            append_room_args(&mut prepared.args, s.room_launch.as_ref());
            let terminal = spawn_term_session(
                AgentKind::Claude,
                SpawnOptions {
                    program: s.command.program.clone(),
                    args: prepared.args.clone(),
                    cwd: Some(s.command.cwd.clone()),
                    cols: config.cols.max(1),
                    lines: config.lines.max(1),
                    cell_width: config.cell_width.max(1),
                    cell_height: config.cell_height.max(1),
                    scrollback: config.scrollback,
                },
                wake,
            )
            .map_err(|e| {
                if let Some(p) = &prepared.temp_settings_file {
                    let _ = std::fs::remove_file(p);
                }
                if let Some(p) = &prepared.temp_mcp_file {
                    let _ = std::fs::remove_file(p);
                }
                e.to_string()
            })?;
            s.cleanup_temp_files();
            s.command.args = prepared.args;
            s.temp_settings_file = prepared.temp_settings_file;
            s.temp_mcp_file = prepared.temp_mcp_file;
            s.launch_notice = prepared.launch_notice;
            s.live_pid = terminal.process_id();
            s.terminal = Some(terminal);
        } else if let Some(terminal) = s.terminal.as_mut() {
            terminal
                .restart_with_size(config.cols.max(1), config.lines.max(1))
                .map_err(|e| e.to_string())?;
            s.live_pid = terminal.process_id();
        } else {
            let terminal = spawn_term_session(
                s.info.agent,
                SpawnOptions {
                    program: s.command.program.clone(),
                    args: s.command.args.clone(),
                    cwd: Some(s.command.cwd.clone()),
                    cols: config.cols.max(1),
                    lines: config.lines.max(1),
                    cell_width: config.cell_width.max(1),
                    cell_height: config.cell_height.max(1),
                    scrollback: config.scrollback,
                },
                wake,
            )
            .map_err(|e| e.to_string())?;
            s.live_pid = terminal.process_id();
            s.terminal = Some(terminal);
        }
        s.info.state = SessionState::Running;
        s.info.tab_open = true;
        s.info.unread = false;
        s.info.ram_bytes = None;
        Ok(())
    }

    /// Remove and terminate a single session (works for both live ConPTY and `NotFound` records).
    pub fn remove(&mut self, id: SessionId) -> bool {
        let Some(index) = self.session_index(id) else {
            return false;
        };
        let mut removed = self.sessions.remove(index);
        removed.terminal = None;
        removed.live_pid = None;
        removed.room_launch = None;
        removed.cleanup_temp_files();
        true
    }

    pub fn sample_ram(&mut self) -> RamSnapshot {
        let mut changed = self.poll();
        let live: Vec<(SessionId, u32)> = self
            .sessions
            .iter()
            .filter_map(|s| s.live_pid.map(|pid| (s.info.id, pid)))
            .collect();
        let current_pid = current_process_id();
        let app_ram_bytes = private_usage_process(current_pid);
        if live.is_empty() {
            for s in &mut self.sessions {
                if s.info.ram_bytes.take().is_some() {
                    changed = true;
                }
            }
            return RamSnapshot {
                changed,
                total_ram_bytes: app_ram_bytes,
                app_ram_bytes,
            };
        }
        let mut roots: Vec<u32> = live.iter().map(|&(_, pid)| pid).collect();
        roots.push(current_pid);
        let want_images: Vec<bool> = live
            .iter()
            .map(|&(id, _)| {
                self.sessions
                    .iter()
                    .find(|s| s.info.id == id)
                    .is_some_and(|s| s.info.agent != AgentKind::Shell || !s.selected_mcps.is_empty())
            })
            .chain(std::iter::once(false))
            .collect();
        // The job object also knows processes whose parent chain is broken (Git Bash `exec`).
        let mut members: Vec<Vec<u32>> = live
            .iter()
            .map(|&(id, _)| {
                self.session(id)
                    .and_then(|s| s.terminal.as_ref())
                    .map(TermSession::job_process_ids)
                    .unwrap_or_default()
            })
            .collect();
        members.push(members.iter().flatten().copied().collect());
        let (metrics, images) = private_usage_trees_with_images(&roots, &want_images, &members);
        let by_session: HashMap<SessionId, (Option<u64>, Vec<String>)> = live
            .iter()
            .enumerate()
            .map(|(idx, &(id, _))| {
                let ram = metrics.get(idx).copied().flatten();
                let imgs = images.get(idx).cloned().unwrap_or_default();
                (id, (ram, imgs))
            })
            .collect();
        for s in &mut self.sessions {
            let (next_ram, next_imgs) = by_session
                .get(&s.info.id)
                .cloned()
                .unwrap_or((None, Vec::new()));
            if s.info.ram_bytes != next_ram {
                s.info.ram_bytes = next_ram;
                changed = true;
            }
            let next_delegates = delegated_agents(s.info.agent, &next_imgs);
            if s.delegates != next_delegates {
                s.delegates = next_delegates;
                changed = true;
            }
            // MCP matching reads the full image list; keep it only for sessions that selected MCPs.
            let next_imgs = if s.selected_mcps.is_empty() { Vec::new() } else { next_imgs };
            if s.descendant_images != next_imgs {
                s.descendant_images = next_imgs;
                changed = true;
            }
        }
        let total_ram_bytes = metrics.get(live.len()).copied().flatten();
        RamSnapshot {
            changed,
            total_ram_bytes,
            app_ram_bytes,
        }
    }

    pub fn refresh_ram(&mut self) -> bool {
        self.sample_ram().changed
    }

    pub fn terminate_all(&mut self) {
        for s in &mut self.sessions {
            s.terminal = None;
            s.live_pid = None;
            s.info.ram_bytes = None;
            s.descendant_images.clear();
            s.delegates.clear();
            s.room_launch = None;
            s.cleanup_temp_files();
        }
    }

    pub fn clear(&mut self) {
        self.terminate_all();
        self.sessions.clear();
    }

    pub fn total_ram(&self) -> Option<u64> {
        self.sessions
            .iter()
            .try_fold(0u64, |sum, s| sum.checked_add(s.info.ram_bytes?))
    }

    pub fn filter(&self, query: &str) -> Vec<&SessionInfo> {
        let query = query.trim().to_lowercase();
        self.sessions
            .iter()
            .map(|s| &s.info)
            .filter(|i| {
                query.is_empty()
                    || i.title.to_lowercase().contains(&query)
                    || i.cwd.to_string_lossy().to_lowercase().contains(&query)
            })
            .collect()
    }

    pub fn grouped_by_project(&self, query: &str) -> Vec<ProjectGroup<'_>> {
        let mut groups: BTreeMap<String, Vec<&SessionInfo>> = BTreeMap::new();
        for info in self.filter(query) {
            let project = folder_title(&info.cwd);
            groups.entry(project).or_default().push(info);
        }
        groups
            .into_iter()
            .map(|(project, sessions)| ProjectGroup { project, sessions })
            .collect()
    }

    pub fn attention_count(&self) -> usize {
        self.sessions
            .iter()
            .filter(|s| {
                s.info.unread
                    && matches!(
                        s.info.state,
                        SessionState::Finished(_) | SessionState::Error(_) | SessionState::NotFound
                    )
            })
            .count()
    }

    /// Flags a session whose agent finished a turn while nobody was looking at it.
    pub fn mark_unread(&mut self, id: SessionId) {
        if let Some(session) = self.sessions.iter_mut().find(|s| s.info.id == id) {
            session.info.unread = true;
        }
    }

    pub fn mark_read(&mut self, id: SessionId) {
        if let Some(session) = self.sessions.iter_mut().find(|s| s.info.id == id) {
            session.info.unread = false;
        }
    }
}

pub fn command_invocation(path: PathBuf) -> (OsString, Vec<OsString>) {
    #[cfg(windows)]
    if matches!(
        path.extension()
            .and_then(|e| e.to_str())
            .map(str::to_ascii_lowercase)
            .as_deref(),
        Some("cmd" | "bat")
    ) {
        let shell = env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into());
        return (shell, vec!["/C".into(), path.into_os_string()]);
    }
    (path.into_os_string(), Vec::new())
}

impl Drop for SessionManager {
    fn drop(&mut self) {
        self.terminate_all();
    }
}

/// Enumerate the direct child processes owned by a process.
#[cfg(windows)]
pub fn direct_children(pid: u32) -> Vec<u32> {
    windows::direct_children(pid)
}
#[cfg(not(windows))]
pub fn direct_children(_pid: u32) -> Vec<u32> {
    Vec::new()
}

/// Enumerate direct children of `pid` whose image name matches `exe_name` (case-insensitive).
#[cfg(windows)]
pub fn direct_children_named(pid: u32, exe_name: &str) -> Vec<u32> {
    windows::direct_children_named(pid, exe_name)
}
#[cfg(not(windows))]
pub fn direct_children_named(_pid: u32, _exe_name: &str) -> Vec<u32> {
    Vec::new()
}

/// Enumerate all descendant PIDs of `root`.
#[cfg(windows)]
pub fn descendant_pids(root: u32) -> Vec<u32> {
    windows::descendants(root)
}
#[cfg(not(windows))]
pub fn descendant_pids(_root: u32) -> Vec<u32> {
    Vec::new()
}

/// Check if a process is still actively running (not exited).
#[cfg(windows)]
pub fn process_is_running(pid: u32) -> bool {
    windows::is_running(pid)
}
#[cfg(not(windows))]
pub fn process_is_running(_pid: u32) -> bool {
    false
}

/// PrivateUsage for one process tree, including the root. Returns `None` off Windows.
#[cfg(windows)]
pub fn private_usage_tree(pid: u32) -> Option<u64> {
    Some(windows::tree_metric(pid))
}
#[cfg(not(windows))]
pub fn private_usage_tree(_pid: u32) -> Option<u64> {
    None
}

/// Measure several process trees from one ToolHelp snapshot.
#[cfg(windows)]
pub fn private_usage_trees(roots: &[u32]) -> Vec<Option<u64>> {
    windows::tree_metrics(roots)
}
#[cfg(not(windows))]
pub fn private_usage_trees(roots: &[u32]) -> Vec<Option<u64>> {
    vec![None; roots.len()]
}

/// Measure several process trees and optionally collect descendant executable image names
/// from the exact same single ToolHelp32 snapshot (never reads command lines or arguments).
/// `members` holds extra PIDs known to belong to each root (its job object), whatever their
/// parent chain says; a missing entry means none.
#[cfg(windows)]
pub fn private_usage_trees_with_images(
    roots: &[u32],
    want_images: &[bool],
    members: &[Vec<u32>],
) -> (Vec<Option<u64>>, Vec<Vec<String>>) {
    windows::tree_metrics_with_images(roots, want_images, members)
}
#[cfg(not(windows))]
pub fn private_usage_trees_with_images(
    roots: &[u32],
    _want_images: &[bool],
    _members: &[Vec<u32>],
) -> (Vec<Option<u64>>, Vec<Vec<String>>) {
    (vec![None; roots.len()], vec![Vec::new(); roots.len()])
}

/// Enumerate executable image names (`szExeFile`) of all verified lineage descendants of `root`.
/// Privacy invariant: returns image basenames ONLY; never reads process command lines or args.
#[cfg(windows)]
pub fn descendant_image_names(root: u32) -> Vec<String> {
    windows::descendant_image_names(root)
}
#[cfg(not(windows))]
pub fn descendant_image_names(_root: u32) -> Vec<String> {
    Vec::new()
}

/// Verification state of one selected MCP server matched against a session's process tree.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum McpProcessProbeState {
    /// Matching local descendant process confirmed in the session's ToolHelp32 process tree.
    Active,
    /// No matching local descendant process currently found.
    NotFound,
    /// Remote HTTP/SSE MCP server (no local stdio child process to verify via ToolHelp32).
    Remote,
}

/// Per-server verification outcome produced by [`match_mcp_servers_to_processes`].
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct McpServerMatchResult {
    pub name: String,
    pub state: McpProcessProbeState,
}

fn normalize_exe_stem(raw: &str) -> String {
    let base = raw
        .rsplit(['\\', '/'])
        .next()
        .unwrap_or(raw)
        .trim()
        .to_ascii_lowercase();
    base.strip_suffix(".exe")
        .or_else(|| base.strip_suffix(".cmd"))
        .or_else(|| base.strip_suffix(".bat"))
        .unwrap_or(&base)
        .to_owned()
}

fn candidate_image_stems(hint: &ade_state::McpRuntimeHint) -> Vec<String> {
    let primary = hint
        .command_basename
        .as_deref()
        .map(normalize_exe_stem)
        .filter(|s| !s.is_empty());
    let arg_stem = hint
        .first_arg_basename
        .as_deref()
        .map(normalize_exe_stem)
        .filter(|s| !s.is_empty());

    let effective = match (primary.as_deref(), arg_stem.as_deref()) {
        (Some("cmd" | "powershell" | "pwsh"), Some(inner)) => Some(inner.to_owned()),
        (Some(cmd), _) => Some(cmd.to_owned()),
        (None, Some(inner)) => Some(inner.to_owned()),
        (None, None) => None,
    };

    let Some(stem) = effective else {
        return Vec::new();
    };
    match stem.as_str() {
        "npx" | "npm" | "pnpm" | "yarn" => vec!["node".into(), "npx".into(), "npm".into()],
        "bunx" | "bun" => vec!["bun".into(), "node".into()],
        "uvx" | "uv" => vec!["python".into(), "python3".into(), "uv".into(), "uvx".into()],
        "python" | "python3" | "py" => vec!["python".into(), "python3".into(), "py".into()],
        "node" => vec!["node".into()],
        "deno" => vec!["deno".into()],
        other => vec![other.to_owned()],
    }
}

/// Agent CLIs among a session's descendant process images, other than the session's own kind.
/// A Claude session that runs `agy` or `codex` through its shell shows up here as a delegate.
pub fn delegated_agents(own: AgentKind, images: &[String]) -> Vec<String> {
    let mut found: Vec<String> = Vec::new();
    for image in images {
        let stem = normalize_exe_stem(image);
        let kind = if stem == "agy" {
            "agy"
        } else if stem == "codex" || stem.starts_with("codex-") {
            "codex"
        } else if stem == "claude" {
            "claude"
        } else {
            continue;
        };
        let own_kind = match own {
            AgentKind::Claude => "claude",
            AgentKind::Codex => "codex",
            AgentKind::Agy => "agy",
            AgentKind::Shell => "",
        };
        if kind != own_kind && !found.iter().any(|k| k == kind) {
            found.push(kind.to_owned());
        }
    }
    found.sort();
    found
}

/// Match selected MCP servers against a session's ToolHelp32 descendant executable image names.
///
/// - Uses ONLY process image names and allowlisted command/first-arg basenames (never command lines).
/// - Ignores terminal/host scaffolding (`conhost`, `openconsole`, `cmd`, `claude`).
/// - Each distinct matching child process satisfies at most one selected stdio MCP server.
pub fn match_mcp_servers_to_processes(
    selected_names: &[String],
    hints: &[ade_state::McpRuntimeHint],
    descendant_images: &[String],
) -> Vec<McpServerMatchResult> {
    let mut pool: Vec<String> = descendant_images
        .iter()
        .map(|img| normalize_exe_stem(img))
        .filter(|stem| {
            !stem.is_empty()
                && !matches!(
                    stem.as_str(),
                    "conhost" | "openconsole" | "cmd" | "claude" | "miny-status" | "miny-room"
                )
        })
        .collect();

    let hint_map: HashMap<&str, &ade_state::McpRuntimeHint> =
        hints.iter().map(|h| (h.name.as_str(), h)).collect();

    let mut results = Vec::with_capacity(selected_names.len());
    for name in selected_names {
        let Some(&hint) = hint_map.get(name.as_str()) else {
            results.push(McpServerMatchResult {
                name: name.clone(),
                state: McpProcessProbeState::NotFound,
            });
            continue;
        };
        if matches!(
            hint.transport,
            ade_state::McpTransport::Http
                | ade_state::McpTransport::Sse
                | ade_state::McpTransport::StreamableHttp
        ) && hint.command_basename.is_none()
        {
            results.push(McpServerMatchResult {
                name: name.clone(),
                state: McpProcessProbeState::Remote,
            });
            continue;
        }
        let allowed = candidate_image_stems(hint);
        if let Some(pos) = pool.iter().position(|img| allowed.iter().any(|a| a == img)) {
            pool.remove(pos);
            results.push(McpServerMatchResult {
                name: name.clone(),
                state: McpProcessProbeState::Active,
            });
        } else {
            results.push(McpServerMatchResult {
                name: name.clone(),
                state: McpProcessProbeState::NotFound,
            });
        }
    }
    results
}

/// PrivateUsage for a single process. Returns `None` off Windows or when the process cannot be queried.
#[cfg(windows)]
pub fn private_usage_process(pid: u32) -> Option<u64> {
    windows::process_private_bytes(pid)
}
#[cfg(not(windows))]
pub fn private_usage_process(_pid: u32) -> Option<u64> {
    None
}

#[cfg(windows)]
pub fn process_exists(pid: u32) -> bool {
    windows::process_exists(pid)
}
#[cfg(not(windows))]
pub fn process_exists(_pid: u32) -> bool {
    false
}

/// Current process identifier, available on all platforms.
pub fn current_process_id() -> u32 {
    std::process::id()
}

#[cfg(windows)]
mod windows {
    use super::*;
    use std::{ffi::c_void, mem::size_of};
    const TH32CS_SNAPPROCESS: u32 = 2;
    #[repr(C)]
    struct Entry {
        size: u32,
        usage: u32,
        pid: u32,
        heap: usize,
        module: u32,
        threads: u32,
        parent: u32,
        priority: i32,
        flags: u32,
        exe: [u16; 260],
    }
    #[repr(C)]
    struct Counters {
        cb: u32,
        page_faults: u32,
        peak_working: usize,
        working: usize,
        quota_peak_paged: usize,
        quota_paged: usize,
        quota_peak_nonpaged: usize,
        quota_nonpaged: usize,
        pagefile: usize,
        peak_pagefile: usize,
        private_usage: usize,
    }
    #[repr(C)]
    #[derive(Clone, Copy, Default)]
    struct FileTime {
        low: u32,
        high: u32,
    }
    impl FileTime {
        fn as_u64(self) -> u64 {
            (u64::from(self.high) << 32) | u64::from(self.low)
        }
    }
    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn CreateToolhelp32Snapshot(flags: u32, pid: u32) -> *mut c_void;
        fn Process32FirstW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
        fn Process32NextW(snapshot: *mut c_void, entry: *mut Entry) -> i32;
        fn CloseHandle(handle: *mut c_void) -> i32;
        fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
        fn GetProcessTimes(
            process: *mut c_void,
            creation_time: *mut FileTime,
            exit_time: *mut FileTime,
            kernel_time: *mut FileTime,
            user_time: *mut FileTime,
        ) -> i32;
        fn WaitForSingleObject(handle: *mut c_void, milliseconds: u32) -> u32;
    }
    #[link(name = "psapi")]
    unsafe extern "system" {
        fn GetProcessMemoryInfo(process: *mut c_void, counters: *mut Counters, size: u32) -> i32;
    }

    fn snapshot_detailed() -> Vec<(u32, u32, String)> {
        unsafe {
            let h = CreateToolhelp32Snapshot(TH32CS_SNAPPROCESS, 0);
            if h as isize == -1 {
                return Vec::new();
            }
            let mut e: Entry = std::mem::zeroed();
            e.size = size_of::<Entry>() as u32;
            let mut out = Vec::new();
            if Process32FirstW(h, &mut e) != 0 {
                loop {
                    let end = e.exe.iter().position(|&c| c == 0).unwrap_or(e.exe.len());
                    let name = String::from_utf16_lossy(&e.exe[..end]);
                    out.push((e.pid, e.parent, name));
                    e.size = size_of::<Entry>() as u32;
                    if Process32NextW(h, &mut e) == 0 {
                        break;
                    }
                }
            }
            CloseHandle(h);
            out
        }
    }

    fn snapshot() -> Vec<(u32, u32)> {
        snapshot_detailed()
            .into_iter()
            .map(|(pid, parent, _)| (pid, parent))
            .collect()
    }

    fn process_creation_time(pid: u32) -> Option<u64> {
        const PROCESS_QUERY_LIMITED_INFORMATION: u32 = 0x1000;
        unsafe {
            let handle = OpenProcess(PROCESS_QUERY_LIMITED_INFORMATION, 0, pid);
            if handle.is_null() {
                return None;
            }
            let mut creation = FileTime::default();
            let mut exit = FileTime::default();
            let mut kernel = FileTime::default();
            let mut user = FileTime::default();
            let ok =
                GetProcessTimes(handle, &mut creation, &mut exit, &mut kernel, &mut user) != 0;
            CloseHandle(handle);
            ok.then_some(creation.as_u64())
        }
    }

    pub fn descendants(root: u32) -> Vec<u32> {
        let rows = snapshot();
        descendants_from(&rows, root)
    }

    fn descendants_from(rows: &[(u32, u32)], root: u32) -> Vec<u32> {
        descendants_from_with_times(rows, root, process_creation_time)
    }

    pub(super) fn descendants_from_with_times(
        rows: &[(u32, u32)],
        root: u32,
        mut lookup_time: impl FnMut(u32) -> Option<u64>,
    ) -> Vec<u32> {
        let mut times: HashMap<u32, Option<u64>> = HashMap::new();
        let mut get_time = |pid: u32| -> Option<u64> {
            *times.entry(pid).or_insert_with(|| lookup_time(pid))
        };
        let mut found = HashSet::from([root]);
        let _ = get_time(root);
        loop {
            let n = found.len();
            for &(pid, parent) in rows {
                if pid == root || found.contains(&pid) || !found.contains(&parent) {
                    continue;
                }
                let parent_created = get_time(parent);
                let child_created = get_time(pid);
                let valid_lineage = match (parent_created, child_created) {
                    (Some(pt), Some(ct)) => ct >= pt,
                    (Some(_), None) => false,
                    (None, _) => true,
                };
                if valid_lineage {
                    found.insert(pid);
                }
            }
            if found.len() == n {
                break;
            }
        }
        found.remove(&root);
        found.into_iter().collect()
    }

    /// Whether the process that started `pid` is still running (and is not a reused PID).
    /// A command run through a shell keeps its launcher alive; a background server that outlives
    /// its launcher (`agy server`) does not, so it is not mistaken for a running task.
    pub(super) fn has_live_parent(
        rows: &[(u32, u32)],
        pid: u32,
        mut lookup_time: impl FnMut(u32) -> Option<u64>,
    ) -> bool {
        let Some(&(_, parent)) = rows.iter().find(|(p, _)| *p == pid) else {
            return false;
        };
        if !rows.iter().any(|(p, _)| *p == parent) {
            return false;
        }
        match (lookup_time(parent), lookup_time(pid)) {
            (Some(parent_created), Some(child_created)) => child_created >= parent_created,
            _ => false,
        }
    }

    pub fn direct_children(root: u32) -> Vec<u32> {
        snapshot()
            .into_iter()
            .filter_map(|(pid, parent)| (parent == root).then_some(pid))
            .collect()
    }

    pub fn direct_children_named(root: u32, exe_name: &str) -> Vec<u32> {
        snapshot_detailed()
            .into_iter()
            .filter_map(|(pid, parent, name)| {
                (parent == root && name.eq_ignore_ascii_case(exe_name)).then_some(pid)
            })
            .collect()
    }

    pub fn process_private_bytes(pid: u32) -> Option<u64> {
        unsafe {
            let p = OpenProcess(0x1000 | 0x0010, 0, pid);
            if p.is_null() {
                return None;
            }
            let mut c: Counters = std::mem::zeroed();
            c.cb = size_of::<Counters>() as u32;
            let ok = GetProcessMemoryInfo(p, &mut c, c.cb) != 0;
            CloseHandle(p);
            ok.then_some(c.private_usage as u64)
        }
    }

    pub fn process_exists(pid: u32) -> bool {
        snapshot().iter().any(|(candidate, _)| *candidate == pid)
    }

    pub fn tree_metric(root: u32) -> u64 {
        let mut ids = descendants(root);
        ids.push(root);
        ids.into_iter().filter_map(process_private_bytes).sum()
    }

    pub fn tree_metrics(roots: &[u32]) -> Vec<Option<u64>> {
        let want = vec![false; roots.len()];
        tree_metrics_with_images(roots, &want, &[]).0
    }

    pub fn tree_metrics_with_images(
        roots: &[u32],
        want_images: &[bool],
        members: &[Vec<u32>],
    ) -> (Vec<Option<u64>>, Vec<Vec<String>>) {
        let detailed = snapshot_detailed();
        let rows: Vec<(u32, u32)> = detailed.iter().map(|&(pid, parent, _)| (pid, parent)).collect();
        let image_by_pid: HashMap<u32, &str> = detailed
            .iter()
            .map(|(pid, _, name)| (*pid, name.as_str()))
            .collect();
        let mut metrics = Vec::with_capacity(roots.len());
        let mut images = Vec::with_capacity(roots.len());
        for (idx, root) in roots.iter().enumerate() {
            if !rows.iter().any(|(pid, _)| pid == root) {
                metrics.push(None);
                images.push(Vec::new());
                continue;
            }
            let mut desc = descendants_from(&rows, *root);
            let known: HashSet<u32> = desc.iter().copied().collect();
            let detached: Vec<u32> = members
                .get(idx)
                .into_iter()
                .flatten()
                .copied()
                .filter(|pid| pid != root && !known.contains(pid) && image_by_pid.contains_key(pid))
                .collect();
            if want_images.get(idx).copied().unwrap_or(false) {
                let mut imgs: Vec<String> = desc
                    .iter()
                    .chain(
                        detached
                            .iter()
                            .filter(|&&pid| has_live_parent(&rows, pid, process_creation_time)),
                    )
                    .filter_map(|pid| image_by_pid.get(pid).map(|s| (*s).to_owned()))
                    .collect();
                imgs.sort_unstable();
                images.push(imgs);
            } else {
                images.push(Vec::new());
            }
            desc.extend(detached);
            let mut ids = desc;
            ids.push(*root);
            metrics.push(Some(ids.into_iter().filter_map(process_private_bytes).sum()));
        }
        (metrics, images)
    }

    pub fn descendant_image_names(root: u32) -> Vec<String> {
        let detailed = snapshot_detailed();
        let rows: Vec<(u32, u32)> = detailed.iter().map(|&(pid, parent, _)| (pid, parent)).collect();
        let image_by_pid: HashMap<u32, &str> = detailed
            .iter()
            .map(|(pid, _, name)| (*pid, name.as_str()))
            .collect();
        let mut imgs: Vec<String> = descendants_from(&rows, root)
            .into_iter()
            .filter_map(|pid| image_by_pid.get(&pid).map(|s| (*s).to_owned()))
            .collect();
        imgs.sort_unstable();
        imgs
    }

    pub fn is_running(pid: u32) -> bool {
        const SYNCHRONIZE: u32 = 0x0010_0000;
        const WAIT_OBJECT_0: u32 = 0;
        const WAIT_TIMEOUT: u32 = 0x0000_0102;
        unsafe {
            let process = OpenProcess(SYNCHRONIZE, 0, pid);
            if process.is_null() {
                return false;
            }
            let state = WaitForSingleObject(process, 0);
            CloseHandle(process);
            state == WAIT_TIMEOUT || (state != WAIT_OBJECT_0 && state != u32::MAX)
        }
    }
}

/// Sleep duration used by the app's visible session-list RAM sampler.
pub const RAM_SAMPLE_INTERVAL: Duration = Duration::from_secs(2);

#[cfg(test)]
pub(crate) static CONPTY_TEST_LOCK: std::sync::Mutex<()> = std::sync::Mutex::new(());

#[cfg(test)]
mod tests {
    #[cfg(windows)]
    #[test]
    fn a_detached_process_counts_as_running_only_while_its_launcher_lives() {
        // 20 <- 10 (alive), 21 <- 99 (gone), 22 <- 11 (PID reused by a younger process).
        let rows = [(10, 1), (11, 1), (20, 10), (21, 99), (22, 11)];
        let created = |pid: u32| Some(match pid { 10 => 5, 11 => 90, _ => 50 });
        assert!(windows::has_live_parent(&rows, 20, created));
        assert!(!windows::has_live_parent(&rows, 21, created));
        assert!(!windows::has_live_parent(&rows, 22, created));
        assert!(!windows::has_live_parent(&rows, 77, created));
    }

    #[test]
    fn delegated_agents_lists_other_agent_clis_once_and_never_the_sessions_own() {
        let imgs = |v: &[&str]| v.iter().map(|s| (*s).to_owned()).collect::<Vec<_>>();
        let tree = imgs(&["agy.exe", "agy.exe", "node.exe", "conhost.exe", "codex-x86_64-pc-windows-msvc.exe"]);
        assert_eq!(delegated_agents(AgentKind::Claude, &tree), vec!["agy", "codex"]);
        assert_eq!(delegated_agents(AgentKind::Codex, &tree), vec!["agy"]);
        // A plain Codex session that hands a task to Claude shows Claude as its child.
        assert_eq!(delegated_agents(AgentKind::Codex, &imgs(&["claude.exe", "node.exe", "codex.exe"])), vec!["claude"]);
        assert_eq!(delegated_agents(AgentKind::Agy, &imgs(&["agy.exe"])), Vec::<String>::new());
        assert!(delegated_agents(AgentKind::Claude, &imgs(&["claude.exe", "cmd.exe"])).is_empty());
        assert_eq!(delegated_agents(AgentKind::Shell, &imgs(&["Claude.EXE"])), vec!["claude"]);
    }

    #[test]
    fn only_claude_scrollback_is_capped() {
        assert_eq!(scrollback_limit(AgentKind::Claude, 10_000), CLAUDE_SCROLLBACK_LINES);
        assert_eq!(scrollback_limit(AgentKind::Claude, 200), 200);
        assert_eq!(scrollback_limit(AgentKind::Codex, 10_000), 10_000);
        assert_eq!(scrollback_limit(AgentKind::Agy, 10_000), 10_000);
        assert_eq!(scrollback_limit(AgentKind::Shell, 10_000), 10_000);
    }

    use super::*;
    use std::time::Instant;

    #[test]
    fn source_files_have_no_utf8_mojibake_or_bom() {
        let crates_root = PathBuf::from(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .expect("crates directory")
            .to_path_buf();
        let targets = [
            crates_root.join("ade-app").join("src"),
            crates_root.join("ade-room").join("src"),
            crates_root.join("ade-sessions").join("src"),
            crates_root.join("ade-state").join("src"),
            crates_root.join("ade-term").join("src"),
            crates_root.join("ade-ui").join("src"),
            crates_root.join("ade-usage").join("src"),
            crates_root.join("miny-room").join("src"),
            crates_root.join("miny-status").join("src"),
        ];
        // Double-encoded UTF-8 mojibake lead characters (Latin-1 A-tilde, A-diaeresis, A-ring).
        let mojibake_chars = ['\u{00C3}', '\u{00C4}', '\u{00C5}'];
        let mut scanned_files = 0usize;
        let mut violations = Vec::new();

        fn collect_rs(dir: &Path, out: &mut Vec<PathBuf>) {
            for entry in std::fs::read_dir(dir).expect("read src dir") {
                let path = entry.expect("dir entry").path();
                if path.is_dir() {
                    collect_rs(&path, out);
                } else if path.extension().and_then(|e| e.to_str()) == Some("rs") {
                    out.push(path);
                }
            }
        }

        for dir in &targets {
            assert!(dir.is_dir(), "expected source directory missing: {dir:?}");
            let mut files = Vec::new();
            collect_rs(dir, &mut files);
            assert!(!files.is_empty(), "no .rs files found in {dir:?}");
            for file in files {
                scanned_files += 1;
                let bytes = std::fs::read(&file).expect("read source file");
                if bytes.starts_with(&[0xEF, 0xBB, 0xBF]) {
                    violations.push(format!("{}: UTF-8 BOM detected", file.display()));
                }
                let text = String::from_utf8(bytes)
                    .unwrap_or_else(|e| panic!("invalid UTF-8 in {}: {e}", file.display()));
                for (idx, line) in text.lines().enumerate() {
                    if line.chars().any(|ch| mojibake_chars.contains(&ch)) {
                        violations.push(format!(
                            "{}:{}: mojibake marker found: {}",
                            file.display(),
                            idx + 1,
                            line.trim()
                        ));
                    }
                }
            }
        }

        assert!(
            scanned_files >= 5,
            "expected to scan all crate sources, scanned only {scanned_files}"
        );
        assert!(
            violations.is_empty(),
            "UTF-8 mojibake/BOM violations:\n{}",
            violations.join("\n")
        );
    }

    #[test]
    #[cfg(windows)]
    fn descendants_from_rejects_recycled_pid_older_than_parent() {
        // Reproduces audit 4a.3 live case: our conhost (20456, t=200) reuses the dead parent PID
        // of an older unrelated process (19536, t=100). Real children (30001, t=210) and
        // grandchildren (30002, t=220) are included; older or inaccessible processes are excluded.
        let rows = [
            (24600, 1000),  // ade-app root
            (20456, 24600), // our conhost
            (19536, 20456), // unrelated older process with recycled parent PID
            (19537, 19536), // child of unrelated process
            (30001, 24600), // our cmd.exe
            (30002, 30001), // our ping.exe
            (40001, 30001), // protected/inaccessible process with recycled parent PID
        ];
        let times: HashMap<u32, u64> = HashMap::from([
            (24600, 190),
            (20456, 200),
            (19536, 100),
            (19537, 105),
            (30001, 210),
            (30002, 220),
        ]);
        let mut result = windows::descendants_from_with_times(&rows, 24600, |pid| {
            times.get(&pid).copied()
        });
        result.sort_unstable();
        assert_eq!(result, vec![20456, 30001, 30002]);
    }

    #[test]
    fn explicit_agent_override_wins_and_invalid_override_fails_closed() {
        let temp = env::temp_dir().join(format!("miny-agent-override-{}.exe", std::process::id()));
        std::fs::write(&temp, b"test").unwrap();
        assert_eq!(
            explicit_override(Some(temp.clone().into_os_string())),
            Ok(Some(temp.clone()))
        );
        let invalid = temp.with_extension("missing");
        assert_eq!(explicit_override(Some(invalid.into_os_string())), Err(()));
        assert_eq!(explicit_override(None), Ok(None));
        let _ = std::fs::remove_file(temp);
    }

    #[test]
    #[cfg(windows)]
    fn command_invocation_wraps_cmd_files_through_comspec() {
        let path = PathBuf::from(r"C:\fake\agent.cmd");
        let (program, args) = command_invocation(path.clone());
        assert_eq!(
            program,
            env::var_os("COMSPEC").unwrap_or_else(|| "cmd.exe".into())
        );
        assert_eq!(args.len(), 2);
        assert_eq!(args[0], "/C");
        assert_eq!(args[1], path.into_os_string());
    }

    #[cfg(windows)]
    fn fake_short() -> (OsString, Vec<OsString>) {
        (
            "cmd.exe".into(),
            vec!["/C".into(), "ping -n 2 127.0.0.1 >NUL".into()],
        )
    }

    #[cfg(windows)]
    fn fake_long() -> (OsString, Vec<OsString>) {
        (
            "cmd.exe".into(),
            vec!["/C".into(), "ping -n 30 127.0.0.1 >NUL".into()],
        )
    }

    #[cfg(not(windows))]
    fn fake_short() -> (OsString, Vec<OsString>) {
        ("sh".into(), vec!["-c".into(), "sleep 1".into()])
    }

    #[cfg(not(windows))]
    fn fake_long() -> (OsString, Vec<OsString>) {
        ("sh".into(), vec!["-c".into(), "sleep 30".into()])
    }

    #[test]
    fn tab_close_does_not_terminate_child_and_filter_matches_project() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (p, a) = fake_long();
        let mut m = SessionManager::default();
        let id = m
            .spawn_fake(AgentKind::Agy, env::current_dir().unwrap(), p, a)
            .unwrap();
        #[cfg(windows)]
        let child_pid = m.sessions()[0].root_pid().expect("ConPTY root pid");
        #[cfg(windows)]
        assert!(direct_children(std::process::id()).contains(&child_pid));
        m.close_tab(id);
        assert_eq!(m.sessions()[0].info.state, SessionState::ClosedTab);
        assert!(m.sessions()[0].is_alive());
        assert_eq!(m.filter("ade-sessions").len(), 1);
        assert_eq!(m.grouped_by_project("").len(), 1);
        m.terminate_all();
    }

    #[test]
    fn a_closed_tab_session_is_still_polled_to_completion() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (p, a) = fake_short();
        let mut manager = SessionManager::default();
        let id = manager
            .spawn_fake(AgentKind::Shell, env::current_dir().unwrap(), p, a)
            .unwrap();
        manager.close_tab(id);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            manager.poll();
            if matches!(
                manager.sessions()[0].info.state,
                SessionState::Finished(_) | SessionState::Error(_)
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(matches!(
            manager.sessions()[0].info.state,
            SessionState::Finished(_) | SessionState::Error(_)
        ));
        assert!(!manager.sessions()[0].info.tab_open);
    }

    #[test]
    fn owned_process_tree_memory_is_measured() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let (p, a) = fake_long();
        let mut m = SessionManager::default();
        m.spawn_fake(AgentKind::Shell, env::current_dir().unwrap(), p, a)
            .unwrap();
        #[cfg(windows)]
        {
            assert!(m.refresh_ram());
            assert!(m.sessions()[0].info.ram_bytes.unwrap_or(0) > 0);
        }
        m.terminate_all();
    }

    #[test]
    #[cfg(windows)]
    fn terminate_all_reaps_owned_root_and_grandchild_and_conhost() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let before_conhosts: HashSet<u32> =
            direct_children_named(current_process_id(), "conhost.exe")
                .into_iter()
                .collect();
        let (p, a) = fake_long();
        let mut manager = SessionManager::default();
        manager
            .spawn_fake(AgentKind::Shell, env::current_dir().unwrap(), p, a)
            .unwrap();
        let pid = manager.sessions()[0].root_pid().expect("root pid");
        let mut descendants = Vec::new();
        let wait_child = Instant::now() + Duration::from_secs(5);
        while Instant::now() < wait_child {
            descendants = windows::descendants(pid);
            if !descendants.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert!(!descendants.is_empty(), "grandchild ping.exe did not start");
        let new_conhosts: Vec<u32> = direct_children_named(current_process_id(), "conhost.exe")
            .into_iter()
            .filter(|c| !before_conhosts.contains(c))
            .collect();
        manager.terminate_all();
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            let root_alive = windows::is_running(pid);
            let child_alive = descendants.iter().any(|&c| windows::is_running(c));
            let conhost_alive = new_conhosts.iter().any(|&c| windows::is_running(c));
            if !root_alive && !child_alive && !conhost_alive {
                break;
            }
            std::thread::sleep(Duration::from_millis(20));
        }
        assert!(!windows::is_running(pid), "root process remained alive");
        assert!(
            descendants.iter().all(|&c| !windows::is_running(c)),
            "grandchild process remained alive: {descendants:?}"
        );
        assert!(
            new_conhosts.iter().all(|&c| !windows::is_running(c)),
            "conhost.exe remained alive: {new_conhosts:?}"
        );
    }

    #[test]
    fn exit_code_and_restart_are_tracked() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut m = SessionManager::default();
        #[cfg(windows)]
        let args = vec!["/C".into(), "exit /b 7".into()];
        #[cfg(not(windows))]
        let args = vec!["-c".into(), "exit 7".into()];
        let id = m
            .spawn_fake(
                AgentKind::Shell,
                env::current_dir().unwrap(),
                if cfg!(windows) { "cmd.exe" } else { "sh" },
                args,
            )
            .unwrap();
        m.close_tab(id);
        let deadline = Instant::now() + Duration::from_secs(5);
        while Instant::now() < deadline {
            if m.poll() {
                break;
            }
            std::thread::sleep(Duration::from_millis(10));
        }
        assert_eq!(m.sessions()[0].info.state, SessionState::Error(Some(7)));
        assert!(!m.sessions()[0].info.tab_open);
        assert_eq!(m.attention_count(), 1);
        m.mark_read(id);
        assert_eq!(m.attention_count(), 0);
        m.reopen_tab(id);
        assert!(m.sessions()[0].info.tab_open);
        m.restart(id).unwrap();
        m.terminate_all();
    }

    #[test]
    fn unknown_agent_is_friendly() {
        let mut manager = SessionManager::default();
        let outcome = manager
            .spawn_named_with_config(
                AgentKind::Agy,
                env::current_dir().unwrap(),
                "miny-agent-that-is-not-installed-3f2a",
                "MINY_TEST_MISSING_AGENT",
                TerminalConfig::default(),
            )
            .unwrap();
        match outcome {
            SpawnOutcome::NotFound { id, message, .. } => {
                assert!(message.contains("agy bulunamadı"));
                assert_eq!(manager.session(id).unwrap().info.state, SessionState::NotFound);
            }
            SpawnOutcome::Started(_) => panic!("missing agent unexpectedly started"),
        }
    }

    #[cfg(windows)]
    struct TestEnvGuard {
        key: String,
        prev: Option<OsString>,
    }

    #[cfg(windows)]
    impl TestEnvGuard {
        fn set(key: &str, val: &std::ffi::OsStr) -> Self {
            let prev = env::var_os(key);
            unsafe {
                env::set_var(key, val);
            }
            Self {
                key: key.to_owned(),
                prev,
            }
        }
    }

    #[cfg(windows)]
    impl Drop for TestEnvGuard {
        fn drop(&mut self) {
            unsafe {
                if let Some(prev) = &self.prev {
                    env::set_var(&self.key, prev);
                } else {
                    env::remove_var(&self.key);
                }
            }
        }
    }

    #[test]
    #[cfg(windows)]
    fn claude_spawn_injects_session_settings_when_helper_present_and_falls_back_when_missing() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = env::temp_dir().join(format!("miny-claude-args-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let fake_claude = dir.join("fake_claude.cmd");
        let fake_helper = dir.join("miny-status.exe");
        let tmp_settings_dir = dir.join("tmp");
        std::fs::write(&fake_claude, "@echo off\r\nping -n 15 127.0.0.1 >NUL\r\n").unwrap();
        std::fs::write(&fake_helper, b"fake").unwrap();

        let _tmp_env = TestEnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_settings_dir.as_os_str());
        let _claude_env = TestEnvGuard::set("MINY_TEST_CLAUDE_BIN", fake_claude.as_os_str());

        // 1. Helper present -> injects --settings <temp_file> and cleans it up on terminate.
        {
            let _helper_env = TestEnvGuard::set("MINY_STATUS_BIN", fake_helper.as_os_str());
            let mut manager = SessionManager::default();
            let outcome = manager
                .spawn_named_with_config(
                    AgentKind::Claude,
                    dir.clone(),
                    "claude",
                    "MINY_TEST_CLAUDE_BIN",
                    TerminalConfig::default(),
                )
                .unwrap();
            let id = match outcome {
                SpawnOutcome::Started(id) => id,
                SpawnOutcome::NotFound { .. } => panic!("expected fake claude to start"),
            };
            let session = manager.session(id).unwrap();
            assert!(session.launch_notice().is_none());
            let temp_file = session
                .temp_settings_file()
                .expect("temp settings file should be created")
                .to_path_buf();
            assert!(temp_file.is_file());
            assert!(session.command_args().iter().any(|a| a == "--settings"));
            let content = std::fs::read_to_string(&temp_file).unwrap();
            assert!(content.contains("statusLine"));
            assert!(content.contains("--session s1"));
            manager.terminate_all();
            assert!(!temp_file.exists(), "temp settings file must be cleaned up");
        }

        // 2. Helper missing -> starts without --settings and records launch_notice.
        {
            let missing_helper = dir.join("does-not-exist-miny-status.exe");
            let _helper_env = TestEnvGuard::set("MINY_STATUS_BIN", missing_helper.as_os_str());
            let mut manager = SessionManager::default();
            let outcome = manager
                .spawn_named_with_config(
                    AgentKind::Claude,
                    dir.clone(),
                    "claude",
                    "MINY_TEST_CLAUDE_BIN",
                    TerminalConfig::default(),
                )
                .unwrap();
            let id = match outcome {
                SpawnOutcome::Started(id) => id,
                SpawnOutcome::NotFound { .. } => panic!("expected fake claude to start without helper"),
            };
            let session = manager.session(id).unwrap();
            assert!(session.temp_settings_file().is_none());
            assert!(!session.command_args().iter().any(|a| a == "--settings"));
            assert!(
                session
                    .launch_notice()
                    .is_some_and(|m| m.contains("miny-status"))
            );
            manager.terminate_all();
        }

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn claude_spawn_scrubs_env_handles_spaced_windows_paths_and_cleans_up_on_exit_and_crash() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = env::temp_dir().join(format!(
            "miny-claude-hardening-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let claude_dir = dir.join("Program Files").join("Fake Claude");
        let helper_dir = dir.join("Users").join("Ad Soyad").join("bin");
        let tmp_settings_dir = dir.join("Users").join("Ad Soyad").join("tmp");
        std::fs::create_dir_all(&claude_dir).unwrap();
        std::fs::create_dir_all(&helper_dir).unwrap();
        std::fs::create_dir_all(&tmp_settings_dir).unwrap();

        let report_file = dir.join("child_report.txt");
        let fake_claude = claude_dir.join("claude.cmd");
        let fake_helper = helper_dir.join("miny-status.exe");
        std::fs::write(&fake_helper, b"fake").unwrap();

        // Fake Claude records its arguments and env vars (proving CLAUDE_CODE_*/ORCA_* are UNSET)
        // and exits immediately with code 0.
        let script = format!(
            "@echo off\r\n(\r\necho ARG1=%~1\r\necho ARG2=%~2\r\necho CC_SID=%CLAUDE_CODE_SESSION_ID%\r\necho CC_ENTRY=%CLAUDE_CODE_ENTRYPOINT%\r\necho ORCA_PORT=%ORCA_AGENT_HOOK_PORT%\r\necho ORCA_SID=%ORCA_SESSION_ID%\r\nif defined CLAUDE_CODE_SESSION_ID (echo CC_SID_DEF=1) else (echo CC_SID_DEF=0)\r\nif defined CLAUDE_CODE_ENTRYPOINT (echo CC_ENTRY_DEF=1) else (echo CC_ENTRY_DEF=0)\r\nif defined ORCA_AGENT_HOOK_PORT (echo ORCA_PORT_DEF=1) else (echo ORCA_PORT_DEF=0)\r\nif defined ORCA_SESSION_ID (echo ORCA_SID_DEF=1) else (echo ORCA_SID_DEF=0)\r\necho KEEP=%MINY_KEEP_TEST_VAR%\r\n) > \"{}\"\r\nexit /b 0\r\n",
            report_file.display()
        );
        std::fs::write(&fake_claude, script).unwrap();

        // Simulate a leftover temp settings file from a crashed Miny instance (dead PID).
        let stale_leftover = tmp_settings_dir.join("claude-settings-s9-pid99999998-0.json");
        std::fs::write(&stale_leftover, b"{\"statusLine\":{}}").unwrap();

        let _tmp_env = TestEnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_settings_dir.as_os_str());
        let _helper_env = TestEnvGuard::set("MINY_STATUS_BIN", fake_helper.as_os_str());
        let _claude_env = TestEnvGuard::set("MINY_TEST_CLAUDE_BIN", fake_claude.as_os_str());
        let _cc1 = TestEnvGuard::set("CLAUDE_CODE_SESSION_ID", std::ffi::OsStr::new("CANARY_CC_SID"));
        let _cc2 = TestEnvGuard::set("CLAUDE_CODE_ENTRYPOINT", std::ffi::OsStr::new("orca"));
        let _orca1 = TestEnvGuard::set("ORCA_AGENT_HOOK_PORT", std::ffi::OsStr::new("55123"));
        let _orca2 = TestEnvGuard::set("ORCA_SESSION_ID", std::ffi::OsStr::new("CANARY_ORCA_SID"));
        let _keep = TestEnvGuard::set("MINY_KEEP_TEST_VAR", std::ffi::OsStr::new("still_here"));

        // 1. Startup sweep removes crashed leftover file.
        let swept = SessionManager::cleanup_stale_temp_settings();
        assert!(swept >= 1, "expected stale crash file to be swept");
        assert!(!stale_leftover.exists(), "stale leftover must be deleted");

        // 2. Spawn fake Claude while a concurrent thread continuously reads parent env vars.
        //    Proves parent environment is NEVER mutated during spawn (zero race window).
        let stop_reader = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let reader_reads = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reader_mismatches = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let reader_handle = {
            let stop = stop_reader.clone();
            let reads = reader_reads.clone();
            let mismatches = reader_mismatches.clone();
            std::thread::spawn(move || {
                while !stop.load(std::sync::atomic::Ordering::Relaxed) {
                    if env::var("CLAUDE_CODE_SESSION_ID").as_deref() != Ok("CANARY_CC_SID")
                        || env::var("ORCA_AGENT_HOOK_PORT").as_deref() != Ok("55123")
                    {
                        mismatches.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    }
                    reads.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
                    std::thread::yield_now();
                }
            })
        };

        let mut manager = SessionManager::default();
        let outcome = manager
            .spawn_named_with_config(
                AgentKind::Claude,
                dir.clone(),
                "claude",
                "MINY_TEST_CLAUDE_BIN",
                TerminalConfig::default(),
            )
            .unwrap();
        let id = match outcome {
            SpawnOutcome::Started(id) => id,
            SpawnOutcome::NotFound { .. } => panic!("expected fake claude to start"),
        };

        stop_reader.store(true, std::sync::atomic::Ordering::Relaxed);
        reader_handle.join().expect("reader thread joined");
        assert!(
            reader_reads.load(std::sync::atomic::Ordering::Relaxed) > 0,
            "concurrent reader must have observed parent env during spawn"
        );
        assert_eq!(
            reader_mismatches.load(std::sync::atomic::Ordering::Relaxed),
            0,
            "parent environment MUST NEVER be mutated while spawning Claude"
        );

        // Parent environment MUST remain intact after spawn returns.
        assert_eq!(
            env::var("CLAUDE_CODE_SESSION_ID").as_deref(),
            Ok("CANARY_CC_SID")
        );
        assert_eq!(env::var("ORCA_AGENT_HOOK_PORT").as_deref(), Ok("55123"));

        let temp_file = manager
            .session(id)
            .unwrap()
            .temp_settings_file()
            .expect("temp settings file present")
            .to_path_buf();
        assert!(temp_file.is_file());

        // Wait for fake claude to finish and `poll()` to observe exit + clean up temp file.
        let deadline = std::time::Instant::now() + Duration::from_secs(10);
        while std::time::Instant::now() < deadline {
            manager.poll();
            if matches!(
                manager.session(id).unwrap().info.state,
                SessionState::Finished(_) | SessionState::Error(_)
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }

        assert!(
            matches!(
                manager.session(id).unwrap().info.state,
                SessionState::Finished(Some(0))
            ),
            "fake claude should exit cleanly, state={:?}",
            manager.session(id).unwrap().info.state
        );
        assert!(
            !temp_file.exists(),
            "temp settings file must be cleaned up automatically on session exit"
        );

        let report = std::fs::read_to_string(&report_file).expect("child report written");
        assert!(
            report.contains("ARG1=--settings"),
            "fake claude must receive --settings arg: {report}"
        );
        assert!(
            report.contains(&format!("ARG2={}", temp_file.display())),
            "fake claude must receive intact spaced temp settings path: {report}"
        );
        assert!(
            report.contains("CC_SID=\r\n") || report.contains("CC_SID=\n"),
            "CLAUDE_CODE_SESSION_ID must be cleared in child: {report}"
        );
        assert!(
            report.contains("CC_ENTRY=\r\n") || report.contains("CC_ENTRY=\n"),
            "CLAUDE_CODE_ENTRYPOINT must be cleared in child: {report}"
        );
        assert!(
            report.contains("ORCA_PORT=\r\n") || report.contains("ORCA_PORT=\n"),
            "ORCA_AGENT_HOOK_PORT must be cleared in child: {report}"
        );
        assert!(
            report.contains("ORCA_SID=\r\n") || report.contains("ORCA_SID=\n"),
            "ORCA_SESSION_ID must be cleared in child: {report}"
        );
        assert!(
            report.contains("CC_SID_DEF=0")
                && report.contains("CC_ENTRY_DEF=0")
                && report.contains("ORCA_PORT_DEF=0")
                && report.contains("ORCA_SID_DEF=0"),
            "CLAUDE_CODE_*/ORCA_* must be genuinely UNSET (not empty strings) in child: {report}"
        );
        assert!(
            report.contains("KEEP=still_here"),
            "unrelated env var must remain intact in child: {report}"
        );

        // 3. Restarting the finished Claude session regenerates a fresh temp settings file.
        manager.restart(id).expect("restart claude session");
        let restarted_temp = manager
            .session(id)
            .unwrap()
            .temp_settings_file()
            .expect("restarted session has fresh temp settings")
            .to_path_buf();
        assert!(restarted_temp.is_file());
        assert_ne!(restarted_temp, temp_file);
        manager.terminate_all();
        assert!(!restarted_temp.exists());

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn command_env_remove_scrubs_claude_and_orca_without_mutating_parent() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let _cc = TestEnvGuard::set("CLAUDE_CODE_SESSION_ID", std::ffi::OsStr::new("CANARY_PARENT_CC"));
        let _orca = TestEnvGuard::set("ORCA_SESSION_ID", std::ffi::OsStr::new("CANARY_PARENT_ORCA"));
        let _keep = TestEnvGuard::set("MINY_KEEP_CMD_VAR", std::ffi::OsStr::new("keep_ok"));

        use std::os::windows::process::CommandExt;
        const CREATE_NO_WINDOW: u32 = 0x0800_0000;
        let mut cmd = Command::new("cmd.exe");
        cmd.args([
            "/D",
            "/C",
            "if defined CLAUDE_CODE_SESSION_ID (echo CC=DEF) else (echo CC=UNSET)&if defined ORCA_SESSION_ID (echo ORCA=DEF) else (echo ORCA=UNSET)&echo KEEP=%MINY_KEEP_CMD_VAR%",
        ])
        .creation_flags(CREATE_NO_WINDOW);
        apply_claude_env_scrub(&mut cmd);

        // Parent environment is NEVER altered before, during, or after Command::output.
        assert_eq!(
            env::var("CLAUDE_CODE_SESSION_ID").as_deref(),
            Ok("CANARY_PARENT_CC")
        );
        assert_eq!(
            env::var("ORCA_SESSION_ID").as_deref(),
            Ok("CANARY_PARENT_ORCA")
        );

        let output = cmd.output().expect("spawn scrubbed cmd.exe");
        assert!(output.status.success());
        let stdout = String::from_utf8_lossy(&output.stdout);
        assert!(stdout.contains("CC=UNSET"), "unexpected stdout: {stdout}");
        assert!(stdout.contains("ORCA=UNSET"), "unexpected stdout: {stdout}");
        assert!(stdout.contains("KEEP=keep_ok"), "unexpected stdout: {stdout}");
        assert_eq!(
            env::var("CLAUDE_CODE_SESSION_ID").as_deref(),
            Ok("CANARY_PARENT_CC")
        );
        assert_eq!(
            env::var("ORCA_SESSION_ID").as_deref(),
            Ok("CANARY_PARENT_ORCA")
        );
    }

    #[test]
    #[cfg(windows)]
    fn conpty_claude_env_scrub_wrapper_skips_wrapping_when_clean_and_unwraps_cmd_when_dirty() {
        // 1. Clean parent env -> zero wrapper overhead.
        let (prog_clean, args_clean) = apply_conpty_claude_env_scrub(
            r"C:\Program Files\Anthropic\claude.exe".into(),
            vec!["--settings".into(), r"C:\Users\Ad Soyad\tmp\s1.json".into()],
            &[],
        );
        assert_eq!(prog_clean, r"C:\Program Files\Anthropic\claude.exe");
        assert_eq!(
            args_clean,
            vec!["--settings", r"C:\Users\Ad Soyad\tmp\s1.json"]
        );

        // 2. Dirty parent env with `.cmd` wrapper -> single cmd.exe /D /C set ...&call (no double wrap).
        let keys = vec![
            "CLAUDE_CODE_SESSION_ID".to_owned(),
            "ORCA_AGENT_HOOK_PORT".to_owned(),
        ];
        let (prog_cmd, args_cmd) = apply_conpty_claude_env_scrub(
            r"C:\Windows\System32\cmd.exe".into(),
            vec![
                "/C".into(),
                r"C:\Program Files\Fake Claude\claude.cmd".into(),
                "--settings".into(),
                r"C:\Users\Ad Soyad\tmp\s1.json".into(),
            ],
            &keys,
        );
        assert_eq!(prog_cmd, r"C:\Windows\System32\cmd.exe");
        assert_eq!(
            args_cmd,
            vec![
                "/D",
                "/C",
                "set",
                "CLAUDE_CODE_SESSION_ID=&set",
                "ORCA_AGENT_HOOK_PORT=&call",
                r"C:\Program Files\Fake Claude\claude.cmd",
                "--settings",
                r"C:\Users\Ad Soyad\tmp\s1.json",
            ]
        );

        // 3. Dirty parent env with direct `.exe` -> wrapped via COMSPEC with `set ...&call`.
        let (prog_exe, args_exe) = apply_conpty_claude_env_scrub(
            r"C:\Program Files\Anthropic\claude.exe".into(),
            vec!["--settings".into(), r"C:\Users\Ad Soyad\tmp\s1.json".into()],
            &keys,
        );
        assert!(is_windows_cmd_program(&prog_exe));
        assert_eq!(args_exe[0], "/D");
        assert_eq!(args_exe[1], "/C");
        assert_eq!(args_exe[5], r"C:\Program Files\Anthropic\claude.exe");
        assert_eq!(args_exe[6], "--settings");
        assert_eq!(args_exe[7], r"C:\Users\Ad Soyad\tmp\s1.json");
    }

    #[test]
    fn scrubbed_claude_env_key_matching_is_case_insensitive() {
        assert!(is_scrubbed_claude_env_key("CLAUDE_CODE_SESSION_ID"));
        assert!(is_scrubbed_claude_env_key("claude_code_entrypoint"));
        assert!(is_scrubbed_claude_env_key("ORCA_AGENT_HOOK_PORT"));
        assert!(is_scrubbed_claude_env_key("orca_session"));
        assert!(!is_scrubbed_claude_env_key("MINY_STATUS_BIN"));
        assert!(!is_scrubbed_claude_env_key("PATH"));
    }

    #[test]
    #[cfg(windows)]
    fn windows_cmd_normalization_preserves_spaced_claude_and_settings_paths() {
        let normalized = normalize_windows_cmd_args(
            r"C:\Windows\System32\cmd.exe",
            vec![
                "/C".into(),
                r"C:\Program Files\Claude\claude.cmd".into(),
                "--settings".into(),
                r"C:\Users\Ad Soyad\AppData\Local\Miny\tmp\claude-settings-s1.json".into(),
            ],
        );
        assert_eq!(normalized[0], "/C");
        assert_eq!(normalized[1], "call");
        assert_eq!(normalized[2], r"C:\Program Files\Claude\claude.cmd");
        assert_eq!(normalized[3], "--settings");
        assert_eq!(
            normalized[4],
            r"C:\Users\Ad Soyad\AppData\Local\Miny\tmp\claude-settings-s1.json"
        );

        // Direct `.exe` invocation is NOT modified (alacritty_terminal quotes args directly).
        let direct = normalize_windows_cmd_args(
            r"C:\Program Files\Anthropic\claude.exe",
            vec![
                "--settings".into(),
                r"C:\Users\Ad Soyad\tmp\claude-settings-s1.json".into(),
            ],
        );
        assert_eq!(direct.len(), 2);
        assert_eq!(direct[0], "--settings");

        // Conflict case: caller's existing `--settings` argument is preserved without temp file.
        let user_args = vec![
            "--settings".into(),
            r"C:\Users\Ad Soyad\my-settings.json".into(),
        ];
        let (final_args, temp_file, notice) = prepare_claude_args("s5", &user_args);
        assert_eq!(final_args, user_args);
        assert!(temp_file.is_none());
        assert!(notice.is_some());
    }

    #[test]
    #[cfg(windows)]
    fn claude_full_args_handles_spaced_paths_conflicts_and_strict_mcp_config_order() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = env::temp_dir().join(format!(
            "miny-claude-mcp-cli-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let tmp_dir = dir.join("Ad Soyad").join("tmp dir");
        let helper = dir.join("Ad Soyad").join("miny-status.exe");
        let claude_cfg = dir.join("fake-claude.json");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        std::fs::write(&helper, b"fake").unwrap();
        std::fs::write(
            &claude_cfg,
            r#"{"mcpServers":{"fs":{"type":"stdio","command":"npx.cmd","env":{"KEY":"SECRET"}}}}"#,
        )
        .unwrap();

        let _tmp_env = TestEnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _mcp_tmp = TestEnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _helper_env = TestEnvGuard::set("MINY_STATUS_BIN", helper.as_os_str());
        let _cfg_env = TestEnvGuard::set("MINY_CLAUDE_CONFIG_PATH", claude_cfg.as_os_str());

        // 1. Normal continue + selected MCP: --settings <tmp> --continue --mcp-config <tmp> --strict-mcp-config
        let prep = prepare_claude_full_args("s1", &dir, &[], true, &["fs".into()], true);
        let settings_file = prep.temp_settings_file.expect("settings temp");
        let mcp_file = prep.temp_mcp_file.expect("mcp temp");
        assert_eq!(prep.args.len(), 6);
        assert_eq!(prep.args[0], "--settings");
        assert_eq!(prep.args[1], settings_file.to_string_lossy());
        assert_eq!(prep.args[2], "--continue");
        assert_eq!(prep.args[3], "--mcp-config");
        assert_eq!(prep.args[4], mcp_file.to_string_lossy());
        assert_eq!(prep.args[5], "--strict-mcp-config");
        assert!(prep.args[4].contains("Ad Soyad"));
        assert!(std::fs::read_to_string(&mcp_file).unwrap().contains("\"fs\""));
        let _ = std::fs::remove_file(&settings_file);
        let _ = std::fs::remove_file(&mcp_file);

        // 2. Conflict with user --settings AND user --mcp-config: both preserved untouched.
        let user_args = vec![
            "--settings".into(),
            r"C:\User Dir\settings.json".into(),
            "--mcp-config".into(),
            r"C:\User Dir\mcp.json".into(),
        ];
        let conflict = prepare_claude_full_args("s2", &dir, &user_args, true, &["fs".into()], true);
        assert!(conflict.temp_settings_file.is_none());
        assert!(conflict.temp_mcp_file.is_none());
        assert!(conflict.launch_notice.is_some());
        assert_eq!(&conflict.args[..4], &user_args[..]);
        assert_eq!(conflict.args[4], "--continue");

        // 3. Claude status disabled -> no --settings, still passes --continue + --mcp-config + --strict-mcp-config.
        let no_status = prepare_claude_full_args("s3", &dir, &[], true, &[], false);
        assert!(no_status.temp_settings_file.is_none());
        let mcp_empty = no_status.temp_mcp_file.expect("empty mcp config written");
        assert!(!no_status.args.iter().any(|a| a == "--settings"));
        assert_eq!(no_status.args[0], "--continue");
        assert_eq!(no_status.args[1], "--mcp-config");
        assert_eq!(no_status.args[3], "--strict-mcp-config");
        assert_eq!(
            std::fs::read_to_string(&mcp_empty).unwrap(),
            r#"{"mcpServers":{}}"#
        );
        let _ = std::fs::remove_file(&mcp_empty);

        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn restart_with_continue_restarts_only_target_claude_codex_and_agy_with_expected_args() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = env::temp_dir().join(format!(
            "miny-continue-restart-test-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .map_or(0, |d| d.as_nanos())
        ));
        let tmp_dir = dir.join("tmp");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let fake_claude = dir.join("fake_claude.cmd");
        let fake_codex = dir.join("fake_codex.cmd");
        let fake_agy = dir.join("fake_agy.cmd");
        let fake_helper = dir.join("miny-status.exe");
        let claude_cfg = dir.join("fake-claude.json");
        let sleep_script = "@echo off\r\nping -n 20 127.0.0.1 >NUL\r\n";
        std::fs::write(&fake_claude, sleep_script).unwrap();
        std::fs::write(&fake_codex, sleep_script).unwrap();
        std::fs::write(&fake_agy, sleep_script).unwrap();
        std::fs::write(&fake_helper, b"fake").unwrap();
        std::fs::write(
            &claude_cfg,
            r#"{"mcpServers":{"git":{"type":"stdio","command":"git-mcp.exe"}}}"#,
        )
        .unwrap();

        let _tmp_env = TestEnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _mcp_tmp = TestEnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _helper_env = TestEnvGuard::set("MINY_STATUS_BIN", fake_helper.as_os_str());
        let _cfg_env = TestEnvGuard::set("MINY_CLAUDE_CONFIG_PATH", claude_cfg.as_os_str());
        let _claude_env = TestEnvGuard::set("MINY_CLAUDE_BIN", fake_claude.as_os_str());
        let _codex_env = TestEnvGuard::set("MINY_CODEX_BIN", fake_codex.as_os_str());
        let _agy_env = TestEnvGuard::set("MINY_AGY_BIN", fake_agy.as_os_str());

        let mut manager = SessionManager::default();
        let s_claude = manager.spawn(AgentKind::Claude, &dir, None).unwrap();
        let s_codex = manager.spawn(AgentKind::Codex, &dir, None).unwrap();
        let s_agy = manager.spawn(AgentKind::Agy, &dir, None).unwrap();

        // Initial Claude launch must start MCP-free (--mcp-config <empty> --strict-mcp-config).
        let init_mcp = manager
            .session(s_claude)
            .unwrap()
            .temp_mcp_file()
            .expect("initial empty mcp config")
            .to_path_buf();
        assert_eq!(
            std::fs::read_to_string(&init_mcp).unwrap(),
            r#"{"mcpServers":{}}"#
        );

        let orig_claude_pid = manager.session(s_claude).unwrap().root_pid().unwrap();
        let orig_codex_pid = manager.session(s_codex).unwrap().root_pid().unwrap();
        let orig_agy_pid = manager.session(s_agy).unwrap().root_pid().unwrap();

        // Restart ONLY Claude with selected MCP ["git"]: Codex & agy keep exact same PIDs!
        manager
            .restart_with_continue(s_claude, TerminalConfig::default(), Some(vec!["git".into()]))
            .expect("claude continue restart");
        assert_ne!(
            manager.session(s_claude).unwrap().root_pid().unwrap(),
            orig_claude_pid
        );
        assert_eq!(
            manager.session(s_codex).unwrap().root_pid().unwrap(),
            orig_codex_pid,
            "sibling Codex session must remain untouched"
        );
        assert_eq!(
            manager.session(s_agy).unwrap().root_pid().unwrap(),
            orig_agy_pid,
            "sibling agy session must remain untouched"
        );
        assert!(!init_mcp.exists(), "previous temp MCP file must be deleted on restart");
        let new_mcp = manager
            .session(s_claude)
            .unwrap()
            .temp_mcp_file()
            .expect("new mcp config")
            .to_path_buf();
        assert!(std::fs::read_to_string(&new_mcp).unwrap().contains("\"git\""));
        let claude_args = manager.session(s_claude).unwrap().command_args();
        assert!(claude_args.iter().any(|a| a == "--continue"));
        assert!(claude_args.iter().any(|a| a == "--mcp-config"));
        assert!(claude_args.iter().any(|a| a == "--strict-mcp-config"));

        // Restart Codex -> receives `resume --last`.
        manager
            .restart_with_continue(s_codex, TerminalConfig::default(), None)
            .expect("codex continue restart");
        let codex_args = manager.session(s_codex).unwrap().command_args();
        assert!(
            codex_args.windows(2).any(|w| w == ["resume", "--last"]),
            "expected Codex `resume --last`, got {codex_args:?}"
        );

        // Restart agy -> receives `--continue`.
        manager
            .restart_with_continue(s_agy, TerminalConfig::default(), None)
            .expect("agy continue restart");
        let agy_args = manager.session(s_agy).unwrap().command_args();
        assert!(
            agy_args.iter().any(|a| a == "--continue"),
            "expected agy `--continue`, got {agy_args:?}"
        );

        // Restoring a session whose folder does not exist stays NotFound without crashing.
        let missing_dir = dir.join("does-not-exist-folder");
        let restored_missing = manager.spawn_restored_with_config(
            AgentKind::Claude,
            missing_dir,
            "kayip-proje".into(),
            true,
            TerminalConfig::default(),
        );
        assert!(matches!(restored_missing, SpawnOutcome::NotFound { .. }));

        manager.terminate_all();
        assert!(!new_mcp.exists(), "temp MCP file must be cleaned up on terminate_all");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn mcp_process_matcher_handles_launchers_counts_duplicates_and_ignores_scaffolding() {
        let hints = vec![
            ade_state::McpRuntimeHint {
                name: "fs".into(),
                transport: ade_state::McpTransport::Stdio,
                command_basename: Some("npx.cmd".into()),
                first_arg_basename: None,
            },
            ade_state::McpRuntimeHint {
                name: "git".into(),
                transport: ade_state::McpTransport::Stdio,
                command_basename: Some("cmd.exe".into()),
                first_arg_basename: Some("npx.cmd".into()),
            },
            ade_state::McpRuntimeHint {
                name: "py-tool".into(),
                transport: ade_state::McpTransport::Stdio,
                command_basename: Some("uvx.exe".into()),
                first_arg_basename: None,
            },
            ade_state::McpRuntimeHint {
                name: "remote".into(),
                transport: ade_state::McpTransport::Http,
                command_basename: None,
                first_arg_basename: None,
            },
        ];
        let selected = vec!["fs".into(), "git".into(), "py-tool".into(), "remote".into()];

        // Scaffolding only -> 0 stdio active, remote stays Remote.
        let res0 = match_mcp_servers_to_processes(
            &selected,
            &hints,
            &["conhost.exe".into(), "cmd.exe".into(), "claude.exe".into()],
        );
        assert_eq!(res0[0].state, McpProcessProbeState::NotFound);
        assert_eq!(res0[1].state, McpProcessProbeState::NotFound);
        assert_eq!(res0[2].state, McpProcessProbeState::NotFound);
        assert_eq!(res0[3].state, McpProcessProbeState::Remote);

        // One node.exe -> satisfies ONLY 1 of the 2 npx servers (honest 1/2!).
        let res1 = match_mcp_servers_to_processes(
            &selected,
            &hints,
            &["conhost.exe".into(), "node.exe".into(), "python.exe".into()],
        );
        assert_eq!(res1[0].state, McpProcessProbeState::Active);
        assert_eq!(res1[1].state, McpProcessProbeState::NotFound);
        assert_eq!(res1[2].state, McpProcessProbeState::Active);
        assert_eq!(res1[3].state, McpProcessProbeState::Remote);

        // Two node.exe processes -> satisfies both npx servers!
        let res2 = match_mcp_servers_to_processes(
            &selected,
            &hints,
            &["node.exe".into(), "node.exe".into(), "python3.exe".into()],
        );
        assert_eq!(res2[0].state, McpProcessProbeState::Active);
        assert_eq!(res2[1].state, McpProcessProbeState::Active);
        assert_eq!(res2[2].state, McpProcessProbeState::Active);
        assert_eq!(res2[3].state, McpProcessProbeState::Remote);
    }

    #[test]
    #[cfg(windows)]
    fn fake_claude_e2e_verifies_mcp_config_strict_continue_and_live_child_process() {
        let _guard = CONPTY_TEST_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = env::temp_dir().join(format!(
            "miny-fake-claude-mcp-e2e-{}-{nanos}",
            std::process::id()
        ));
        let tmp_dir = dir.join("tmp");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let args_dump = dir.join("captured_args.txt");
        let cfg_dump = dir.join("captured_mcp_config.json");
        let fake_claude = dir.join("fake_claude_e2e.cmd");
        let fake_helper = dir.join("miny-status.exe");
        let claude_cfg = dir.join("claude.json");

        // Synthetic claude executable: logs all args to `captured_args.txt`, copies the
        // `--mcp-config <path>` file to `captured_mcp_config.json`, then spawns `ping.exe`
        // as a live child process so ToolHelp32 descendant matching can verify it!
        let script = format!(
            "@echo off\r\n\
             setlocal enabledelayedexpansion\r\n\
             echo %* > \"{}\"\r\n\
             :parse\r\n\
             if \"%~1\"==\"\" goto after\r\n\
             if \"%~1\"==\"--mcp-config\" (\r\n\
               copy /Y \"%~2\" \"{}\" >NUL\r\n\
               shift\r\n\
             )\r\n\
             shift\r\n\
             goto parse\r\n\
             :after\r\n\
             ping -n 20 127.0.0.1 >NUL\r\n",
            args_dump.display(),
            cfg_dump.display()
        );
        std::fs::write(&fake_claude, script).unwrap();
        std::fs::write(&fake_helper, b"fake").unwrap();
        std::fs::write(
            &claude_cfg,
            r#"{
                "mcpServers": {
                    "alpha-ping": {
                        "type": "stdio",
                        "command": "C:\\Windows\\System32\\ping.exe",
                        "args": ["-n", "20", "127.0.0.1"]
                    },
                    "beta-unselected": {
                        "type": "stdio",
                        "command": "beta-unselected.exe"
                    }
                }
            }"#,
        )
        .unwrap();

        let _tmp_env = TestEnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _mcp_tmp = TestEnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _helper_env = TestEnvGuard::set("MINY_STATUS_BIN", fake_helper.as_os_str());
        let _cfg_env = TestEnvGuard::set("MINY_CLAUDE_CONFIG_PATH", claude_cfg.as_os_str());
        let _claude_env = TestEnvGuard::set("MINY_CLAUDE_BIN", fake_claude.as_os_str());

        let mut manager = SessionManager::default();
        let id = manager.spawn(AgentKind::Claude, &dir, None).unwrap();

        // Restart with ONLY ["alpha-ping"] selected.
        manager
            .restart_with_continue(
                id,
                TerminalConfig::default(),
                Some(vec!["alpha-ping".into()]),
            )
            .expect("restart with continue");

        // Wait up to 5s for fake claude to write args + copy mcp config + spawn ping.exe.
        let deadline = Instant::now() + Duration::from_secs(5);
        let mut matched_active = false;
        while Instant::now() < deadline {
            manager.sample_ram();
            if args_dump.is_file() && cfg_dump.is_file() {
                let hints = ade_state::read_claude_mcp_runtime_hints(&claude_cfg, Some(&dir))
                    .expect("hints");
                let imgs = manager.session(id).unwrap().descendant_images();
                let res = match_mcp_servers_to_processes(&["alpha-ping".into()], &hints, imgs);
                if res.first().is_some_and(|r| r.state == McpProcessProbeState::Active) {
                    matched_active = true;
                    break;
                }
            }
            std::thread::sleep(Duration::from_millis(60));
        }

        let captured_args = std::fs::read_to_string(&args_dump).expect("args dump exists");
        assert!(
            captured_args.contains("--continue"),
            "missing --continue in captured args: {captured_args}"
        );
        assert!(
            captured_args.contains("--mcp-config"),
            "missing --mcp-config in captured args: {captured_args}"
        );
        assert!(
            captured_args.contains("--strict-mcp-config"),
            "missing --strict-mcp-config in captured args: {captured_args}"
        );

        let captured_cfg = std::fs::read_to_string(&cfg_dump).expect("mcp config copy exists");
        assert!(
            captured_cfg.contains("\"mcpServers\""),
            "missing mcpServers wrapper: {captured_cfg}"
        );
        assert!(
            captured_cfg.contains("\"alpha-ping\""),
            "selected server missing from temp config: {captured_cfg}"
        );
        assert!(
            !captured_cfg.contains("\"beta-unselected\""),
            "unselected server leaked into temp config: {captured_cfg}"
        );
        assert!(
            matched_active,
            "expected ToolHelp32 tree matcher to detect live ping.exe child process, saw {:?}",
            manager.session(id).unwrap().descendant_images()
        );

        manager.terminate_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn claude_resumes_the_exact_conversation_when_the_id_is_known() {
        let dir = std::env::temp_dir();
        let id = "0f8fad5b-d9cb-469f-a165-70867728950e";
        let exact = prepare_claude_full_args_resume("r1", &dir, &[], true, Some(id), &[], false);
        let pos = exact.args.iter().position(|a| a == "--resume").expect("--resume");
        assert_eq!(exact.args[pos + 1], id);
        assert!(!exact.args.iter().any(|a| a == "--continue"), "never both: {:?}", exact.args);
        // Without an id the old "newest conversation in the folder" behaviour is the fallback.
        let latest = prepare_claude_full_args_resume("r2", &dir, &[], true, None, &[], false);
        assert!(latest.args.iter().any(|a| a == "--continue"));
        // Ids that could smuggle shell syntax are never put on the command line.
        for bad in ["a b", "x;rm", "id&calc", "../../x", "short", "1\n2"] {
            let r = prepare_claude_full_args_resume("r3", &dir, &[], true, Some(bad), &[], false);
            assert!(!r.args.iter().any(|a| a == "--resume"), "{bad:?}: {:?}", r.args);
        }
        // An explicit user choice is respected.
        let user = vec!["--resume".to_owned(), "mine-12345678".to_owned()];
        let r = prepare_claude_full_args_resume("r4", &dir, &user, true, Some(id), &[], false);
        assert_eq!(r.args.iter().filter(|a| *a == "--resume").count(), 1);
        assert!(!is_valid_resume_id(""));
        assert!(is_valid_resume_id(id));
    }
}
