//! Winit-independent application state machine (`AppModel`) and effect reducer.
//!
//! All session ownership lives in `ade_sessions::SessionManager`.
//! `TerminalView` holds only per-session viewport/render state (`selection`, `hashes`, `scroll`, `cols`, `rows`).

mod room_bridge;

use std::{
    collections::{HashMap, HashSet, VecDeque},
    path::PathBuf,
    sync::Arc,
    time::{Duration, Instant},
};

use ade_sessions::{
    AgentKind as ProcessAgent, McpProcessProbeState, SessionId, SessionManager, SessionState,
    SpawnOutcome, TerminalConfig, match_mcp_servers_to_processes,
};
use ade_state::{
    AppSettings, AppState, FONT_SCALE_OPTIONS_PCT, McpRuntimeHint, PersistedAgent,
    PersistedColorTheme, PersistedQuotaDisplayMode, PersistedSession, PersistedViewMode,
    RAM_THRESHOLD_OPTIONS_MB, RecentSession, SCROLL_SPEED_OPTIONS_PCT, STATE_SCHEMA_VERSION,
    WindowPlacement,
};
use ade_term::alacritty_terminal::{
    grid::Dimensions,
    index::{Column, Line},
    term::TermMode,
};
use ade_ui::{
    AgentKind, Banner, BannerTone, ColorTheme, Confirm, ContextMenu, FeatureEntry, FolderValidation, HitTarget,
    MASCOT_ACTIVE_STEP_SECS, MainContent, MascotMood, MascotWalker, McpBadgeState, McpBadgeTone,
    MotionDamage, PickerFocus, QuotaDisplayMode, QuotaProviderState, ScrollMetrics, SessionEntry,
    SessionStatus, SettingsPanelData, SpringSpec, SpringState, Theme, Toast, ToastTone,
    UiMotionController,
    UiState, WelcomeSession, WindowLayout, compute_mascot_hit_rect, compute_scrollbar_geometry,
    format_ram_bytes,
    ministur::{compute_ministur_scroll_metrics_approx, ministur_mascot_stage_rect},
    sample::{
        McpPanelData, McpServerOption, McpServerStatus, MinisturBlock, SpanKind, StyledSpan, ViewMode,
    },
    scrollbar_offset_from_pointer,
    sidebar::active_sidebar_row_y,
    tabs::active_tab_rect,
};
use ade_usage::{
    CLAUDE_STALE_SECS, CODEX_STALE_SECS, ClaudeRuntimeStatus, UsageSnapshot, local_tz_offset_secs,
    now_epoch_secs,
};

use crate::folder_path::{
    FolderCheck, normalize_windows_folder_path, pick_initial_folder, resolve_dropped_folder,
    validate_folder_path,
};
use crate::folder_picker::FolderPickOutcome;
use crate::type_guard::TypeBlock;
use crate::usage_bridge::{
    agy_popover_equal, concise_agy_error_label, persisted_quota_cache_to_usage, quota_states_equal,
    usage_to_agy_popover, usage_to_claude_popover, usage_to_codex_popover,
    usage_to_persisted_quota_cache,
    usage_to_ui_quota_full,
};

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub enum DamageKind {
    #[default]
    None,
    Terminal,
    Header,
    Chrome,
}

#[derive(Clone, Debug, Default, Eq, PartialEq)]
pub struct Effects {
    pub damage: DamageKind,
    pub exit_app: bool,
    pub minimize_window: bool,
    pub toggle_maximize: bool,
    pub drag_window: bool,
    pub copy_text: Option<String>,
    pub request_paste: bool,
    pub forward_terminal_key: bool,
    pub refresh_agy_quota: bool,
    pub refresh_claude_quota: bool,
    pub rescan_local_usage: bool,
    pub claude_status_changed: Option<bool>,
    pub terminal_font_scale_changed: bool,
    /// When `Some(initial_dir)`, requests opening the native OS folder picker once on a worker thread.
    pub open_folder_dialog: Option<Option<PathBuf>>,
    /// Download, verify and stage this update (worker thread), then ask to close Miny.
    pub start_update: Option<crate::updater::UpdateOffer>,
    /// Open this official release page in the browser.
    pub open_url: Option<String>,
}

impl Effects {
    pub fn damage(damage: DamageKind) -> Self {
        Self {
            damage,
            ..Self::default()
        }
    }
}

#[derive(Clone, Debug, Eq, PartialEq)]
pub enum AppKey {
    Enter,
    Escape,
    Backspace,
    Delete,
    Space,
    Left,
    Right,
    Up,
    Down,
    Home,
    End,
    PageUp,
    PageDown,
    Tab,
    Char(String),
    Other,
}

#[derive(Clone, Copy, Debug, Default, Eq, PartialEq)]
pub struct KeyMods {
    pub ctrl: bool,
    pub shift: bool,
    pub alt: bool,
}

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum SearchAction {
    Enter,
    Escape,
    Backspace,
    Space,
    Text,
    Ignore,
}

pub fn search_action(key: &AppKey) -> SearchAction {
    match key {
        AppKey::Enter => SearchAction::Enter,
        AppKey::Escape => SearchAction::Escape,
        AppKey::Backspace => SearchAction::Backspace,
        AppKey::Space => SearchAction::Space,
        AppKey::Char(_) => SearchAction::Text,
        AppKey::Tab
        | AppKey::Other
        | AppKey::Left
        | AppKey::Right
        | AppKey::Up
        | AppKey::Down
        | AppKey::Delete
        | AppKey::Home
        | AppKey::End
        | AppKey::PageUp
        | AppKey::PageDown => SearchAction::Ignore,
    }
}

#[derive(Clone, Debug)]
pub enum AppEvent {
    #[cfg(test)]
    SpawnInitial {
        agent: ProcessAgent,
        cwd: PathBuf,
        shell: Option<String>,
    },
    #[cfg(test)]
    WindowHover {
        target: Option<usize>,
        at: Instant,
    },
    PointerHover {
        target: Option<HitTarget>,
        rect: Option<ade_core::Rect>,
    },
    PointerPress {
        target: Option<HitTarget>,
        rect: Option<ade_core::Rect>,
    },
    CursorLeft,
    #[cfg(test)]
    WindowPress {
        target: Option<usize>,
        pressed: bool,
    },
    #[cfg(test)]
    SpawnCustom {
        agent: ProcessAgent,
        cwd: PathBuf,
        program: String,
        args: Vec<String>,
    },
    #[cfg(test)]
    SpawnNamed {
        agent: ProcessAgent,
        cwd: PathBuf,
        name: String,
        env_var: String,
    },
    Hit {
        target: HitTarget,
        pointer_logical: (f32, f32),
    },
    RowRightClick {
        session_id: String,
        pointer_logical: (f32, f32),
    },
    TerminalLeftPress {
        cell: (usize, usize),
    },
    TerminalLeftRelease,
    #[allow(dead_code)]
    TerminalDrag {
        cell: (usize, usize),
    },
    /// Pointer drag inside/outside terminal bounds with optional edge auto-scroll speed (lines/sec;
    /// positive = scroll up into history, negative = scroll down toward bottom).
    TerminalDragEdge {
        cell: (usize, usize),
        edge_lines_per_sec: f32,
    },
    /// Pointer move while dragging the Code or Ministür scrollbar thumb.
    ScrollbarDrag {
        pointer_y: f32,
    },
    /// Pointer crossed the middle of tab `over` while a tab is being dragged.
    TabDragMove {
        over: usize,
        pointer_x: f32,
    },
    /// Left button released: ends a tab drag.
    TabDragEnd,
    #[allow(dead_code)]
    TerminalWheel {
        delta: i32,
        cell: (usize, usize),
    },
    /// Continuous fractional wheel / precision-touchpad scroll gesture.
    /// `delta_lines` is in logical lines (Code view); `delta_px` is in logical pixels (Ministür);
    /// `discrete_steps` is integer notches for `ALT_SCREEN` / `MOUSE_MODE` PTY forwarding.
    SmoothWheel {
        delta_lines: f32,
        delta_px: f32,
        discrete_steps: i32,
        cell: (usize, usize),
    },
    KeyPress {
        key: AppKey,
        text: Option<String>,
        mods: KeyMods,
    },
    /// Clipboard text pasted via `Ctrl+V` / `Ctrl+Shift+V` (routed to Picker folder field, Ministür, or terminal).
    #[allow(dead_code)]
    PasteText(String),
    /// Structured clipboard content (text, image, too-large, or empty) from [`crate::clipboard::ClipboardProvider`].
    PasteContent(crate::clipboard::ClipboardContent),
    /// Result returned asynchronously from the OS folder picker thread.
    FolderPicked(FolderPickOutcome),
    /// A file or folder is currently dragged over the Miny window.
    FileHovered(PathBuf),
    /// Drag-and-drop hover left the window or was cancelled.
    FileHoverCancelled,
    /// A file or folder was dropped onto the Miny window.
    FileDropped(PathBuf),
    TerminalWake,
    SampleTick,
    UsageUpdated(Box<UsageSnapshot>),
    /// A newer official release was found by the background update check.
    UpdateAvailable(crate::updater::UpdateOffer),
    /// Result of downloading + verifying + staging the installer.
    UpdateStaged(Result<(), String>),
    /// Whether this copy runs from an installed folder (self-update possible).
    SetUpdateInstallable(bool),
    UsageError(&'static str),
    ClaudeProbeError(&'static str),
    WindowGeometryChanged(WindowPlacement),
    /// Event-driven fake RAM measurement update (used by tests and diagnostics).
    #[cfg(test)]
    ApplySessionRam {
        session_id: SessionId,
        ram_bytes: Option<u64>,
    },
    CloseRequested,
    ViewportResized {
        cols: u16,
        rows: u16,
        cell_width: u16,
        cell_height: u16,
    },
}

/// Critically-damped scroll spring for Code terminal line offsets (zero overshoot, ~170ms settle,
/// settles cleanly to 0 idle frames once arrived).
pub const CODE_SCROLL_SPRING_SPEC: SpringSpec = SpringSpec::new(28.0, 1.0).with_epsilon(0.05, 0.25);

/// Critically-damped scroll spring for Ministür logical-pixel offsets.
pub const MINISTUR_SCROLL_SPRING_SPEC: SpringSpec =
    SpringSpec::new(26.0, 1.0).with_epsilon(0.35, 1.5);

#[derive(Clone, Copy, Debug)]
struct ScrollbarDragState {
    grab_offset_y: f32,
}

/// A tab held down with the left button; becomes a reorder once the pointer moves.
#[derive(Clone, Debug)]
struct TabDragState {
    ui_id: String,
    press_x: f32,
    active: bool,
}

/// Pointer travel (logical px) before a tab press turns into a drag.
const TAB_DRAG_THRESHOLD: f32 = 5.0;

/// Pure view/render state associated with one `SessionId` owned by `SessionManager`.
#[derive(Clone, Debug)]
pub struct TerminalView {
    pub session_id: SessionId,
    pub selection: Option<((i32, usize), (i32, usize))>,
    pub hashes: Vec<u64>,
    pub scroll: usize,
    /// Scrollback history line count above the screen (cached for scrollbar geometry).
    pub history_size: usize,
    /// Visible screen lines count (cached for scrollbar proportion).
    pub visible_lines: usize,
    /// Critically-damped line-offset spring (only animates during active wheel/key scrolls).
    pub scroll_spring: SpringState,
    /// True ONLY when the user explicitly scrolled up into scrollback history in Code view.
    /// While false, live output, `CSI 2J`/`CSI 3J` redraws, alt-screen exits, and resizes
    /// are strictly pinned at `display_offset == 0` so the viewport can never drift upward.
    pub user_scrolled_up: bool,
    pub cols: u16,
    pub rows: u16,
}

impl TerminalView {
    pub fn new(session_id: SessionId, cols: u16, rows: u16) -> Self {
        Self {
            session_id,
            selection: None,
            hashes: Vec::new(),
            scroll: 0,
            history_size: 0,
            visible_lines: rows.max(1) as usize,
            scroll_spring: SpringState::settled(0.0, CODE_SCROLL_SPRING_SPEC),
            user_scrolled_up: false,
            cols: cols.max(1),
            rows: rows.max(1),
        }
    }
}

pub fn to_process_agent(agent: AgentKind) -> ProcessAgent {
    match agent {
        AgentKind::Claude => ProcessAgent::Claude,
        AgentKind::Codex => ProcessAgent::Codex,
        AgentKind::Agy => ProcessAgent::Agy,
        AgentKind::Shell => ProcessAgent::Shell,
    }
}

pub fn to_ui_agent(agent: ProcessAgent) -> AgentKind {
    match agent {
        ProcessAgent::Claude => AgentKind::Claude,
        ProcessAgent::Codex => AgentKind::Codex,
        ProcessAgent::Agy => AgentKind::Agy,
        ProcessAgent::Shell => AgentKind::Shell,
    }
}

pub fn to_persisted_agent(agent: ProcessAgent) -> PersistedAgent {
    match agent {
        ProcessAgent::Claude => PersistedAgent::Claude,
        ProcessAgent::Codex => PersistedAgent::Codex,
        ProcessAgent::Agy => PersistedAgent::Agy,
        ProcessAgent::Shell => PersistedAgent::Shell,
    }
}

pub fn from_persisted_agent(agent: PersistedAgent) -> ProcessAgent {
    match agent {
        PersistedAgent::Claude => ProcessAgent::Claude,
        PersistedAgent::Codex => ProcessAgent::Codex,
        PersistedAgent::Agy => ProcessAgent::Agy,
        PersistedAgent::Shell => ProcessAgent::Shell,
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
enum UpdatePhase {
    #[default]
    Idle,
    Downloading,
    Staged,
}

/// Per-session transcript reader state (in memory only).
/// Output-burst tracker used to notice that Codex / agy finished a long piece of work
/// (those CLIs expose no busy/idle hook): at least `FINISH_MIN_BURST` of continuous output
/// followed by `FINISH_QUIET` of silence.
/// Per Claude session: when to look at the transcript for the AI-generated title again.
struct TitleCheck {
    next_check: Instant,
    path: Option<std::path::PathBuf>,
    next_resolve: Instant,
}

const TITLE_CHECK_EVERY: Duration = Duration::from_secs(20);
const TITLE_RESOLVE_EVERY: Duration = Duration::from_secs(60);

struct FinishWatch {
    last_count: usize,
    last_change: Instant,
    burst_start: Option<Instant>,
}

const FINISH_QUIET: Duration = Duration::from_secs(4);
const FINISH_MIN_BURST: Duration = Duration::from_secs(8);
const FINISH_BURST_GAP: Duration = Duration::from_secs(2);
const FINISH_SOUND_MIN_GAP: Duration = Duration::from_millis(1500);

struct TranscriptSlot {
    tail: Option<ade_transcript::TranscriptTail>,
    next_resolve: Instant,
    last_refresh: Instant,
    /// When older history was last loaded (at most one step per second and a half).
    last_extend: Option<Instant>,
    loaded: bool,
    /// Blocks built from the last snapshot; rebuilt only when the transcript or the expanded
    /// rows change, so typing does not re-run Markdown parsing for the whole stream.
    cached_blocks: Vec<MinisturBlock>,
    cached_expanded: Vec<usize>,
    cache_valid: bool,
}
/// Turkish chip text for Claude's permission-mode footer ("auto mode on" -> "Otomatik mod").
fn mode_chip_label(mode: &str) -> String {
    let low = mode.to_lowercase();
    let name = if low.contains("accept edits") {
        "Düzenlemeler otomatik onay".to_owned()
    } else if low.contains("plan") {
        "Plan modu".to_owned()
    } else if low.contains("bypass") {
        "İzinler atlanıyor".to_owned()
    } else if low.contains("auto") {
        "Otomatik mod".to_owned()
    } else {
        mode.to_owned()
    };
    format!("{name} · Shift+Tab")
}

/// Which of Claude / Codex / agy can be found on this machine (same lookup the launcher uses).
pub fn tool_installed_flags() -> [bool; 3] {
    [ProcessAgent::Claude, ProcessAgent::Codex, ProcessAgent::Agy].map(|agent| {
        agent
            .command()
            .is_some_and(|(name, env_var)| ade_sessions::resolve_agent_executable(name, env_var).is_some())
    })
}

/// Fixed PowerShell script that installs (when missing) or signs in a coding agent CLI.
/// It contains no user input; the only interpolated value is the resolved executable path.
pub fn tool_script(index: u8, installed_path: Option<&std::path::Path>) -> Option<(ProcessAgent, String)> {
    const DONE: &str = "; Write-Host ''; Write-Host 'Bitti. Yeni oturumu Miny icinden ac; PATH degistiyse Miny yi yeniden baslat.'";
    let (agent, install, login_args): (ProcessAgent, &str, &str) = match index {
        0 => (
            ProcessAgent::Claude,
            "if (Get-Command winget -ErrorAction SilentlyContinue) { winget install -e --id Anthropic.ClaudeCode } else { Write-Host 'winget bulunamadi.' }",
            "auth login",
        ),
        1 => (
            ProcessAgent::Codex,
            "if (Get-Command npm -ErrorAction SilentlyContinue) { npm install -g @openai/codex } else { Write-Host 'npm bulunamadi: once Node.js kur (winget install OpenJS.NodeJS.LTS).' }",
            "login",
        ),
        2 => (
            ProcessAgent::Agy,
            "if (Get-Command winget -ErrorAction SilentlyContinue) { winget install -e --id Google.AntigravityCLI } else { Write-Host 'winget bulunamadi.' }",
            "login",
        ),
        _ => return None,
    };
    let script = match installed_path {
        Some(path) => {
            let quoted = path.to_string_lossy().replace('\'', "''");
            format!("& '{quoted}' {login_args}{DONE}")
        }
        None => format!("{install}{DONE}"),
    };
    Some((agent, script))
}

/// Neutralise control characters in text that is about to be written to a PTY as a paste.
///
/// Removes every C0 control character except TAB / LF / CR (this drops `ESC`, so an embedded
/// `ESC[201~` can no longer terminate the bracketed-paste envelope), DEL and the C1 control
/// range (`U+0080..=U+009F`, e.g. the 8-bit CSI `U+009B`).
pub fn sanitize_paste_text(text: &str) -> String {
    text.chars()
        .filter(|&c| {
            let u = c as u32;
            if c == '\t' || c == '\n' || c == '\r' {
                return true;
            }
            !(u < 0x20 || u == 0x7f || (0x80..=0x9f).contains(&u))
        })
        .collect()
}

pub fn to_ui_view_mode(mode: PersistedViewMode) -> ViewMode {
    match mode {
        PersistedViewMode::Code => ViewMode::Code,
        PersistedViewMode::Ministur => ViewMode::Ministur,
    }
}

pub fn from_ui_view_mode(mode: ViewMode) -> PersistedViewMode {
    match mode {
        ViewMode::Code => PersistedViewMode::Code,
        ViewMode::Ministur => PersistedViewMode::Ministur,
    }
}

pub fn to_ui_color_theme(theme: PersistedColorTheme) -> ColorTheme {
    match theme {
        PersistedColorTheme::Nane => ColorTheme::Nane,
        PersistedColorTheme::Mavi => ColorTheme::Mavi,
        PersistedColorTheme::Pembe => ColorTheme::Pembe,
        PersistedColorTheme::Kirmizi => ColorTheme::Kirmizi,
        PersistedColorTheme::Siyah => ColorTheme::Siyah,
        PersistedColorTheme::Beyaz => ColorTheme::Beyaz,
    }
}

pub fn to_ui_quota_display_mode(mode: PersistedQuotaDisplayMode) -> QuotaDisplayMode {
    match mode {
        PersistedQuotaDisplayMode::Used => QuotaDisplayMode::Used,
        PersistedQuotaDisplayMode::Remaining => QuotaDisplayMode::Remaining,
    }
}

pub fn to_persisted_quota_display_mode(mode: QuotaDisplayMode) -> PersistedQuotaDisplayMode {
    match mode {
        QuotaDisplayMode::Used => PersistedQuotaDisplayMode::Used,
        QuotaDisplayMode::Remaining => PersistedQuotaDisplayMode::Remaining,
    }
}

pub fn from_ui_color_theme(theme: ColorTheme) -> PersistedColorTheme {
    match theme {
        ColorTheme::Nane => PersistedColorTheme::Nane,
        ColorTheme::Mavi => PersistedColorTheme::Mavi,
        ColorTheme::Pembe => PersistedColorTheme::Pembe,
        ColorTheme::Kirmizi => PersistedColorTheme::Kirmizi,
        ColorTheme::Siyah => PersistedColorTheme::Siyah,
        ColorTheme::Beyaz => PersistedColorTheme::Beyaz,
    }
}

const REMOTE_PAIR_TITLE: &str = "Telefon eşleşmek istiyor";
const REMOTE_REVOKE_TITLE: &str = "Telefonu kaldır?";
const REMOTE_CODE_TITLE: &str = "Telefonu eşleştir";

/// The app model as seen by the remote service.
struct RemoteBridge<'a> {
    model: &'a mut AppModel,
    sessions: Vec<ade_remote::SessionInfo>,
}

impl ade_remote::Backend for RemoteBridge<'_> {
    fn sessions(&self) -> Vec<ade_remote::SessionInfo> {
        self.sessions.clone()
    }

    fn snapshot(&mut self, session: &str, max_bytes: usize) -> Option<ade_remote::json::Value> {
        if !self.sessions.iter().any(|s| s.id == session) {
            return None;
        }
        self.model.remote_snapshot(session, max_bytes)
    }

    fn load_older(&mut self, session: &str) {
        self.model.remote_load_older(session);
    }

    fn send_message(&mut self, session: &str, text: &str) -> Result<(), ade_remote::RemoteError> {
        self.model.remote_submit(session, text)
    }

    fn decide(&mut self, session: &str, decision: ade_remote::Decision) -> Result<(), ade_remote::RemoteError> {
        self.model.remote_decide(session, decision)
    }

    fn choose(&mut self, session: &str, number: u8, text: Option<&str>) -> Result<(), ade_remote::RemoteError> {
        self.model.remote_choose(session, number, text)
    }
}

/// What remote devices see of the sessions. Plain shells are not exposed.
/// Sidebar row for an agent CLI running under a session (`agy`, `codex`, `claude`).
fn delegate_child_row(kind: &str) -> Option<ade_ui::sample::ChildSessionItem> {
    use ade_ui::sample::{ChildSessionItem, ContextRing, Provider, SubtextTone};
    let (title, provider) = match kind {
        "agy" => ("agy", Provider::Agy),
        "codex" => ("Codex", Provider::Codex),
        "claude" => ("Claude", Provider::Claude),
        _ => return None,
    };
    Some(ChildSessionItem {
        title: title.into(),
        sub: "Görev çalışıyor".into(),
        provider,
        context: ContextRing::Unknown,
        running: true,
        error: false,
        sub_tone: SubtextTone::Normal,
    })
}

/// Sidebar row for a sub-agent running inside a Claude session (`Opus · Review the fixes`).
fn subagent_child_row(agent: &ade_transcript::PendingAgent) -> ade_ui::sample::ChildSessionItem {
    use ade_ui::sample::{ChildSessionItem, ContextRing, Provider, SubtextTone};
    let title = match agent.model.as_deref() {
        Some(m) if !m.is_empty() => {
            let mut chars = m.chars();
            chars
                .next()
                .map(|c| c.to_uppercase().collect::<String>() + chars.as_str())
                .unwrap_or_default()
        }
        _ => "Alt ajan".to_owned(),
    };
    ChildSessionItem {
        title,
        sub: if agent.description.is_empty() { "Görev çalışıyor".into() } else { agent.description.clone() },
        provider: Provider::Claude,
        context: ContextRing::Unknown,
        running: true,
        error: false,
        sub_tone: SubtextTone::Normal,
    }
}

fn remote_session_info(entry: &SessionEntry) -> Option<ade_remote::SessionInfo> {
    let agent = match entry.agent {
        AgentKind::Claude => ade_remote::Agent::Claude,
        AgentKind::Codex => ade_remote::Agent::Codex,
        AgentKind::Agy => ade_remote::Agent::Agy,
        AgentKind::Shell => return None,
    };
    let status = match entry.status {
        SessionStatus::Running => ade_remote::SessionStatus::Working,
        SessionStatus::WaitingApproval => ade_remote::SessionStatus::WaitingApproval,
        SessionStatus::Finished => ade_remote::SessionStatus::Finished,
        SessionStatus::Error(_) | SessionStatus::ExitedUnknown | SessionStatus::NotFound => {
            ade_remote::SessionStatus::Error
        }
        _ => ade_remote::SessionStatus::Idle,
    };
    Some(ade_remote::SessionInfo {
        id: entry.id.clone(),
        agent,
        title: entry.title.clone(),
        project: entry.project.clone(),
        status,
        ram_bytes: entry.ram_bytes,
    })
}

pub fn to_ui_status(state: &SessionState) -> SessionStatus {
    match state {
        SessionState::Running => SessionStatus::Running,
        SessionState::ClosedTab => SessionStatus::ClosedTab,
        SessionState::NotFound => SessionStatus::NotFound,
        SessionState::Finished(Some(0)) => SessionStatus::Finished,
        SessionState::Finished(Some(code)) | SessionState::Error(Some(code)) => {
            SessionStatus::Error(*code)
        }
        SessionState::Finished(None) | SessionState::Error(None) => SessionStatus::ExitedUnknown,
    }
}

pub fn live_ui_state() -> UiState {
    UiState {
        content: MainContent::ExternalTerminal { input_bar: None },
        quota: QuotaProviderState::all_unknown(),
        ..Default::default()
    }
}

pub fn mouse_buffer_cell((row, col): (usize, usize), display_offset: usize) -> (i32, usize) {
    (row as i32 - display_offset as i32, col)
}

pub fn wheel_bytes(delta: i32, mode: TermMode, cell: (usize, usize)) -> Vec<u8> {
    if mode.intersects(TermMode::MOUSE_MODE) {
        let code = if delta >= 0 { 64 } else { 65 };
        let (x, y) = (cell.1 + 1, cell.0 + 1);
        let mut bytes = Vec::new();
        for _ in 0..delta.unsigned_abs().clamp(1, 16) {
            if mode.contains(TermMode::SGR_MOUSE) {
                bytes.extend_from_slice(format!("\x1b[<{code};{x};{y}M").as_bytes());
            } else {
                bytes.extend_from_slice(&[
                    0x1b,
                    b'[',
                    b'M',
                    (code + 32) as u8,
                    (x.min(223) + 32) as u8,
                    (y.min(223) + 32) as u8,
                ]);
            }
        }
        bytes
    } else {
        let cursor = mode.contains(TermMode::APP_CURSOR);
        let key = if delta >= 0 {
            if cursor {
                b"\x1bOA".as_slice()
            } else {
                b"\x1b[A".as_slice()
            }
        } else if cursor {
            b"\x1bOB".as_slice()
        } else {
            b"\x1b[B".as_slice()
        };
        let mut bytes = Vec::new();
        for _ in 0..delta.unsigned_abs().clamp(1, 16) {
            bytes.extend_from_slice(key);
        }
        bytes
    }
}

pub fn mouse_button_bytes(
    button: u8,
    pressed: bool,
    mode: TermMode,
    cell: (usize, usize),
) -> Vec<u8> {
    let (x, y) = (cell.1 + 1, cell.0 + 1);
    if mode.contains(TermMode::SGR_MOUSE) {
        let suffix = if pressed { 'M' } else { 'm' };
        format!("\x1b[<{button};{x};{y}{suffix}").into_bytes()
    } else {
        let button = if pressed { button } else { 3 };
        vec![
            0x1b,
            b'[',
            b'M',
            button.saturating_add(32),
            (x.min(223) + 32) as u8,
            (y.min(223) + 32) as u8,
        ]
    }
}

pub fn should_sample_sessions(window_visible: bool, has_live_processes: bool) -> bool {
    window_visible && has_live_processes
}

use ade_term::alacritty_terminal::grid::Scroll;

pub fn apply_damage(kind: DamageKind, dirty: &mut bool, full_damage: &mut bool) {
    match kind {
        DamageKind::None => {}
        DamageKind::Terminal => *dirty = true,
        DamageKind::Header => *dirty = true,
        DamageKind::Chrome => {
            *dirty = true;
            *full_damage = true;
        }
    }
}

const MCP_STARTING_GRACE_SECS: u64 = 20;
const MCP_FAST_POLL_WINDOW_SECS: u64 = 60;
/// Duration without fresh terminal output before a working/thinking indicator decays to Idle.
pub const ACTIVITY_IDLE_TIMEOUT: Duration = Duration::from_secs(4);
/// A working session keeps showing as working for this long after the last live signal, so a
/// single frame without the spinner (tip line, redraw gap, status hook blip) never makes the
/// "thinking" row vanish and come back.
/// One-click replies offered in the Ministür composer bar (same set on the phone).
const QUICK_REPLIES: [&str; 4] = ["Devam et", "Evet", "Hayır", "Tamam"];

const WORKING_HOLD: Duration = Duration::from_millis(2500);
/// Tunable delay between writing bracketed-paste message text and sending the separate `\r`
/// submit byte so Claude Code / Codex / agy TUIs never misclassify `\r` as a pasted newline.
pub const MINISTUR_SUBMIT_CR_DELAY: Duration = Duration::from_millis(75);
/// Maximum time a queued Ministür message waits for a freshly-launched TUI to become ready.
pub const MINISTUR_READY_WAIT_TIMEOUT: Duration = Duration::from_secs(10);
/// How long an agent must look ready before a waiting message is typed: a starting agent may still
/// ask something, and an open menu is redrawn in parts.
const READY_SETTLE: Duration = Duration::from_millis(250);
/// How often an open question is looked at again when the terminal stays quiet.
const QUESTION_RECHECK: Duration = Duration::from_secs(1);
/// Answer option in the composer bar that takes a waiting message back.
const CANCEL_QUEUED_LABEL: &str = "Göndermekten vazgeç";

#[derive(Clone, Debug)]
enum PendingSubmit {
    WaitingForCr {
        send_cr_at: Instant,
        /// Keep the Enter back while a question is open. Off when it is the answer itself.
        hold: bool,
    },
    /// A free-text menu option was picked: type the answer once its input box has opened, then CR.
    TypeAnswer {
        text: String,
        type_at: Instant,
    },
    /// Keys sent one by one with a short pause (an ink-style TUI reads one key per chunk).
    Keys {
        steps: VecDeque<Vec<u8>>,
        next_at: Instant,
    },
}

/// A message that waits until its agent can take it.
#[derive(Clone, Debug)]
struct QueuedSubmit {
    /// `None`: the text already stands in the agent's input line, only Enter is missing.
    text: Option<String>,
    why: TypeBlock,
    /// Start of the current reason; starting up has a time limit, an open question has none.
    since: Instant,
    /// When the reason was first seen gone.
    clear_since: Option<Instant>,
    next_check: Instant,
}

#[derive(Clone, Debug)]
struct SessionActivity {
    last_snapshot_hash: u64,
    last_output_at: Instant,
    is_working: bool,
    /// Last time the session really showed a live working signal.
    last_live_at: Option<Instant>,
    /// Last spinner label read from Claude's screen (kept while the row is held).
    last_working_label: Option<String>,
}

/// What the agent shows now, whatever part of its output the user is looking at.
fn live_screen(session: &ade_sessions::ManagedSession) -> String {
    session
        .terminal()
        .map(|t| crate::type_guard::live_screen_text(&t.term.lock()))
        .unwrap_or_default()
}

fn hash_str(text: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    text.hash(&mut h);
    h.finish()
}

pub struct AppModel {
    pub manager: SessionManager,
    pub views: HashMap<SessionId, TerminalView>,
    pub active_session: Option<SessionId>,
    pub ui: UiState,
    pub usage: UsageSnapshot,
    claude_from_cache: bool,
    agy_from_cache: bool,
    claude_error_hint: Option<&'static str>,
    agy_error_hint: Option<&'static str>,
    pub settings: AppSettings,
    pub window_placement: Option<WindowPlacement>,
    pub state_revision: u64,
    agy_popover_open: bool,
    claude_popover_open: bool,
    codex_popover_open: bool,
    /// Last model/effort label read from each session's screen (the header scrolls away).
    session_model_labels: HashMap<SessionId, String>,
    usage_clock_override: Option<(i64, i64)>,
    pub motion: UiMotionController,
    pending_motion_damage: MotionDamage,
    #[cfg(test)]
    last_motion_at: Instant,
    pub recent_folders: Vec<String>,
    pub recent_sessions: Vec<RecentSession>,
    pub clean_exit_previous: bool,
    pub unexpected_shutdown: bool,
    pub ministur_input: String,
    /// UTF-8 byte cursor position inside `ministur_input`.
    pub ministur_cursor: usize,
    /// Optional UTF-8 byte selection anchor inside `ministur_input` (for Shift-select / Ctrl+A).
    pub ministur_selection_anchor: Option<usize>,
    /// Bounded undo stack `(text, cursor)` for local Ministür composer editing (`Ctrl+Z`).
    ministur_undo: Vec<(String, usize)>,
    /// Staged image/file attachments displayed as removable chips inside the Ministür composer.
    pub ministur_attachments: Vec<ade_ui::sample::MinisturAttachment>,
    #[cfg(test)]
    paste_dir_override: Option<PathBuf>,
    pub pending_termination: Option<SessionId>,
    /// Pending MCP apply awaiting explicit confirmation dialog approval (`(session_id, selected_names)`).
    pending_mcp_apply: Option<(SessionId, Vec<String>)>,
    /// Ordered open tabs tracked explicitly so tab order persists faithfully.
    open_tab_order: Vec<SessionId>,
    /// Per-session RAM warning dismissal: `session_id -> (threshold_at_dismiss, next_trigger_bytes)`.
    ram_dismissed: HashMap<SessionId, (u64, u64)>,
    /// Target session ID for the currently open MCP selection panel.
    mcp_panel_session: Option<SessionId>,
    /// Timestamp of the last MCP apply restart per session (drives ~20s starting grace & 60s fast poll).
    mcp_restarted_at: HashMap<SessionId, Instant>,
    /// In-memory allowlisted MCP runtime hints (image basenames only; never persisted/logged/sent to UI).
    mcp_hints_cache: HashMap<SessionId, Vec<McpRuntimeHint>>,
    /// Expanded tool row IDs in Ministür per session.
    ministur_expanded_tools: HashMap<SessionId, HashSet<usize>>,
    /// The remote pop-up shows the phone app download QR code instead of the pairing steps.
    remote_app_qr: bool,
    /// In-memory transcript readers per session (Ministür only; never persisted, logged or sent).
    transcript_slots: HashMap<SessionId, TranscriptSlot>,
    update_offer: Option<crate::updater::UpdateOffer>,
    update_phase: UpdatePhase,
    update_dismissed: bool,
    update_banner_shown: bool,
    update_installable: bool,
    /// Vertical scroll offset in Ministür per session.
    ministur_scroll: HashMap<SessionId, f32>,
    /// Smooth critically-damped scroll spring in Ministür per session (0 idle frames when settled).
    ministur_scroll_spring: HashMap<SessionId, SpringState>,
    /// Last measured total content height in Ministür per session (for zero-jump scroll anchoring).
    ministur_last_total_h: HashMap<SessionId, f32>,
    /// Last known logical content viewport rect (used by scrollbar drag & Ministür scroll metrics).
    last_content_rect: ade_core::Rect,
    /// Active scrollbar thumb drag state (Code or Ministür).
    scrollbar_drag: Option<ScrollbarDragState>,
    tab_drag: Option<TabDragState>,
    /// User-chosen tab order (UI ids). New tabs append; closed tabs drop out.
    tab_order: Vec<String>,
    /// Selection edge auto-scroll speed (lines/sec) while dragging pointer past viewport edge.
    selection_edge_speed: f32,
    /// Fractional line accumulator for selection edge auto-scroll.
    selection_edge_accum: f32,
    /// Autonomous roaming mascot walker & low-frequency discrete animation phase (0% idle CPU when sleeping/off).
    pub mascot_walker: MascotWalker,
    mascot_phase: u8,
    last_mascot_step_at: Option<Instant>,
    next_mascot_tick: Option<Instant>,
    last_mascot_dirty_rect: Option<ade_core::Rect>,
    mascot_last_mood: MascotMood,
    /// Per-session live terminal output / working liveness tracking (prevents stale "Düşünüyor…").
    session_activity: HashMap<SessionId, SessionActivity>,
    finish_watch: HashMap<SessionId, FinishWatch>,
    title_checks: HashMap<SessionId, TitleCheck>,
    /// Sub-agents a Claude session started (in-process, so they have no process of their own).
    claude_subagents: HashMap<SessionId, Vec<ade_transcript::PendingAgent>>,
    prev_session_status: HashMap<String, SessionStatus>,
    sound_request: bool,
    last_sound_at: Option<Instant>,
    claude_busy: bool,
    /// Remote management brain; `None` while the feature is off (no state, no cost).
    remote: Option<crate::remote::RemoteHub>,
    /// What the open remote confirm dialog decides (pairing approval or removing the phone).
    pending_remote: Option<crate::remote::RemoteConfirm>,
    /// An interactive agent UI (`/resume`, `/model`, ...) is open: Ministür shows the terminal
    /// itself and forwards every key so arrows / Enter / Esc work exactly like in Code.
    tui_overlay: bool,
    /// Per-session staged Ministür / paste+CR submissions (bracketed paste -> delay -> separate `\r`).
    pending_submits: HashMap<SessionId, PendingSubmit>,
    /// Messages that wait for a starting agent or an open question. Answering the question goes
    /// through `pending_submits` and passes them.
    queued_submits: HashMap<SessionId, QueuedSubmit>,
    /// The shared room that is open, if any.
    room: Option<room_bridge::OpenRoom>,
    /// Keys the user typed into a terminal and has not sent yet.
    typed_keys: HashMap<SessionId, room_bridge::TypedKeys>,
    /// Everything guarded typing wrote, per session.
    #[cfg(test)]
    typed_log: std::cell::RefCell<Vec<(SessionId, Vec<u8>)>>,
    /// Sessions whose free-text menu option was picked from Ministür: the next composer message
    /// is typed straight into that input box instead of waiting for an idle prompt. Holds when that
    /// question was first seen gone.
    answering_other: HashMap<SessionId, Option<Instant>>,
    /// Timestamp of the last bracketed paste per session (prevents immediate Code-view Enter merging).
    last_paste_at: HashMap<SessionId, Instant>,
    /// Configurable delay between paste payload and separate `\r` write.
    pub submit_cr_delay: Duration,
    #[cfg(test)]
    activity_clock_override: Option<Instant>,
    /// True while the native OS folder dialog is open (blocks duplicate open & modal inputs).
    pub folder_dialog_open: bool,
    /// Ensures a multi-item OS drag-and-drop batch consumes only the first dropped item.
    drop_batch_consumed: bool,
    /// Last selected or launched agent kind (used when opening Picker from drag-and-drop).
    last_used_agent: AgentKind,
    /// Sessions recently restarted with `--continue` (to detect immediate exit/failure honestly).
    continue_watch: HashMap<SessionId, Instant>,
    /// Final persisted state captured immediately before `manager.clear()` on app exit.
    pub exit_state_snapshot: Option<AppState>,
    #[cfg(test)]
    mcp_config_path_override: Option<PathBuf>,
    pub default_cols: u16,
    pub default_rows: u16,
    pub cell_width: u16,
    pub cell_height: u16,
    pub selecting: bool,
    pub mouse_cell: (usize, usize),
    pub window_hover_target: Option<usize>,
    pub window_hover: [f32; 3],
    #[cfg(test)]
    pub window_hover_at: Instant,
    #[cfg(test)]
    window_hover_from: [f32; 3],
}

impl AppModel {
    pub fn new(wake: Arc<dyn Fn() + Send + Sync>) -> Self {
        let settings = AppSettings::default();
        let mut ui = live_ui_state();
        ui.view_mode = to_ui_view_mode(settings.view_mode);
        ui.color_theme = to_ui_color_theme(settings.theme);
        ui.quota_display_mode = to_ui_quota_display_mode(settings.quota_display_mode);
        ui.ram_warning_threshold_bytes = settings.ram_threshold_bytes();
        ui.content = MainContent::Welcome {
            sessions: Vec::new(),
            unexpected_close: false,
        };
        #[cfg(test)]
        let now = Instant::now();
        let mut motion = UiMotionController::new(ade_ui::system_reduced_motion());
        motion.sync_targets(&ui);
        motion.apply_to_ui(&mut ui);
        Self {
            manager: SessionManager::with_wake(wake),
            views: HashMap::new(),
            active_session: None,
            ui,
            usage: UsageSnapshot::default(),
            claude_from_cache: false,
            agy_from_cache: false,
            claude_error_hint: None,
            agy_error_hint: None,
            settings,
            window_placement: None,
            state_revision: 0,
            agy_popover_open: false,
            claude_popover_open: false,
            codex_popover_open: false,
            session_model_labels: HashMap::new(),
            usage_clock_override: None,
            motion,
            pending_motion_damage: MotionDamage::default(),
            #[cfg(test)]
            last_motion_at: now,
            recent_folders: Vec::new(),
            recent_sessions: Vec::new(),
            clean_exit_previous: true,
            unexpected_shutdown: false,
            ministur_input: String::new(),
            ministur_cursor: 0,
            ministur_selection_anchor: None,
            ministur_undo: Vec::new(),
            ministur_attachments: Vec::new(),
            #[cfg(test)]
            paste_dir_override: None,
            pending_termination: None,
            pending_mcp_apply: None,
            open_tab_order: Vec::new(),
            ram_dismissed: HashMap::new(),
            mcp_panel_session: None,
            mcp_restarted_at: HashMap::new(),
            mcp_hints_cache: HashMap::new(),
            ministur_expanded_tools: HashMap::new(),
            remote_app_qr: false,
            transcript_slots: HashMap::new(),
            update_offer: None,
            update_phase: UpdatePhase::Idle,
            update_dismissed: false,
            update_banner_shown: false,
            update_installable: false,
            ministur_scroll: HashMap::new(),
            ministur_scroll_spring: HashMap::new(),
            ministur_last_total_h: HashMap::new(),
            last_content_rect: ade_core::Rect::new(280.0, 100.0, 960.0, 620.0),
            scrollbar_drag: None,
            tab_drag: None,
            tab_order: Vec::new(),
            selection_edge_speed: 0.0,
            selection_edge_accum: 0.0,
            mascot_walker: MascotWalker::new(),
            mascot_phase: 0,
            last_mascot_step_at: None,
            next_mascot_tick: None,
            last_mascot_dirty_rect: None,
            mascot_last_mood: MascotMood::Idle,
            session_activity: HashMap::new(),
            finish_watch: HashMap::new(),
            title_checks: HashMap::new(),
            claude_subagents: HashMap::new(),
            prev_session_status: HashMap::new(),
            sound_request: false,
            last_sound_at: None,
            claude_busy: false,
            remote: None,
            pending_remote: None,
            tui_overlay: false,
            pending_submits: HashMap::new(),
            queued_submits: HashMap::new(),
            room: None,
            typed_keys: HashMap::new(),
            #[cfg(test)]
            typed_log: std::cell::RefCell::default(),
            answering_other: HashMap::new(),
            last_paste_at: HashMap::new(),
            submit_cr_delay: MINISTUR_SUBMIT_CR_DELAY,
            #[cfg(test)]
            activity_clock_override: None,
            folder_dialog_open: false,
            drop_batch_consumed: false,
            last_used_agent: AgentKind::Claude,
            continue_watch: HashMap::new(),
            exit_state_snapshot: None,
            #[cfg(test)]
            mcp_config_path_override: None,
            default_cols: 120,
            default_rows: 30,
            cell_width: 8,
            cell_height: 16,
            selecting: false,
            mouse_cell: (0, 0),
            window_hover_target: None,
            window_hover: [0.0; 3],
            #[cfg(test)]
            window_hover_at: now,
            #[cfg(test)]
            window_hover_from: [0.0; 3],
        }
    }

    #[cfg(test)]
    pub fn set_mcp_config_path_for_test(&mut self, path: Option<PathBuf>) {
        self.mcp_config_path_override = path;
    }

    #[cfg(test)]
    pub fn set_activity_clock_for_test(&mut self, now: Option<Instant>) {
        self.activity_clock_override = now;
    }

    #[cfg(test)]
    pub fn set_paste_dir_for_test(&mut self, dir: Option<PathBuf>) {
        self.paste_dir_override = dir;
    }

    fn paste_dir(&self) -> PathBuf {
        #[cfg(test)]
        if let Some(ref d) = self.paste_dir_override {
            return d.clone();
        }
        crate::clipboard::default_paste_dir()
    }

    fn handle_paste_content(&mut self, content: crate::clipboard::ClipboardContent) -> Effects {
        use crate::clipboard::ClipboardContent;
        match content {
            ClipboardContent::Empty => Effects::damage(DamageKind::None),
            ClipboardContent::UnsupportedImageFormat { bpp } => {
                self.ui.toast = Some(Toast {
                    title: "Görüntü biçimi desteklenmiyor".into(),
                    body: Some(format!(
                        "{bpp} bit renkli pano görüntüsü eklenemedi; 24 veya 32 bit bir görüntü kopyala."
                    )),
                    tone: ToastTone::Warning,
                });
                Effects::damage(DamageKind::Chrome)
            }
            ClipboardContent::ClipboardBusy => {
                self.ui.toast = Some(Toast {
                    title: "Pano meşgul".into(),
                    body: Some("Pano başka bir uygulama tarafından kullanılıyor, tekrar dene.".into()),
                    tone: ToastTone::Warning,
                });
                Effects::damage(DamageKind::Chrome)
            }
            ClipboardContent::TooLarge { bytes } => {
                self.ui.toast = Some(Toast {
                    title: "Görüntü çok büyük".into(),
                    body: Some(format!(
                        "{:.1} MB pano görüntüsü 20 MB sınırını aşıyor.",
                        bytes as f64 / (1024.0 * 1024.0)
                    )),
                    tone: ToastTone::Warning,
                });
                Effects::damage(DamageKind::Chrome)
            }
            ClipboardContent::Text(text) => {
                if self.ui.picker.open && self.ui.picker.focus == PickerFocus::Folder {
                    let first_line = text
                        .lines()
                        .map(str::trim)
                        .find(|line| !line.is_empty())
                        .unwrap_or("");
                    if !first_line.is_empty() {
                        let normalized = normalize_windows_folder_path(first_line);
                        if self.ui.picker.folder_text.is_empty()
                            || normalized.contains(':')
                            || normalized.starts_with(r"\\")
                            || first_line.starts_with('"')
                            || first_line.starts_with('\'')
                        {
                            self.ui.picker.folder_text = normalized;
                        } else {
                            self.ui.picker.folder_text.push_str(&normalized);
                            self.ui.picker.folder_text =
                                normalize_windows_folder_path(&self.ui.picker.folder_text);
                        }
                        self.refresh_picker_validation();
                        return Effects::damage(DamageKind::Chrome);
                    }
                    return Effects::damage(DamageKind::None);
                }

                let ministur_active = self.ministur_view_active()
                    && !self.ui.picker.open
                    && self.ui.confirm.is_none()
                    && self.ui.settings_panel.is_none()
                    && self.ui.mcp_panel.is_none()
                    && self
                        .active_session
                        .and_then(|id| self.manager.session(id))
                        .is_some_and(|session| session.info.agent != ProcessAgent::Shell);
                if ministur_active {
                    let normalized = text.replace("\r\n", "\n").replace('\r', "\n");
                    self.ministur_insert_text(&normalized);
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }

                if self.paste_into_active(&text) {
                    Effects::damage(DamageKind::Terminal)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            ClipboardContent::Image(img) => {
                if self.ui.picker.open {
                    return Effects::damage(DamageKind::None);
                }
                let Some(id) = self.active_session else {
                    return Effects::damage(DamageKind::None);
                };
                let Some(agent) = self
                    .manager
                    .session(id)
                    .filter(|s| s.info.tab_open)
                    .map(|s| s.info.agent)
                else {
                    return Effects::damage(DamageKind::None);
                };
                let paste_dir = self.paste_dir();
                let saved_path = match crate::clipboard::save_pasted_image(&paste_dir, &img) {
                    Ok(p) => p,
                    Err(err) => {
                        self.ui.toast = Some(Toast {
                            title: "Görüntü yapıştırılamadı".into(),
                            body: Some(err),
                            tone: ToastTone::Warning,
                        });
                        return Effects::damage(DamageKind::Chrome);
                    }
                };
                let dims_label = format!("{}×{}", img.width, img.height);
                let in_ministur = self.ministur_view_active() && agent != ProcessAgent::Shell;
                if in_ministur {
                    let label = saved_path
                        .file_name()
                        .and_then(|n| n.to_str())
                        .unwrap_or("goruntu.png")
                        .to_owned();
                    self.ministur_attachments.push(ade_ui::sample::MinisturAttachment {
                        label,
                        path: saved_path.to_string_lossy().into_owned(),
                        dims_label: dims_label.clone(),
                        is_image: true,
                    });
                    self.ui.toast = Some(Toast {
                        title: "Görüntü eklendi".into(),
                        body: Some(format!("Yerel PNG ({dims_label}) girişe eklendi.")),
                        tone: ToastTone::Info,
                    });
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    let formatted = crate::clipboard::format_path_for_agent(agent, &saved_path);
                    let payload = format!("{formatted} ");
                    if self.paste_into_active(&payload) {
                        self.ui.toast = Some(Toast {
                            title: "Görüntü eklendi".into(),
                            body: Some(format!("Yerel PNG ({dims_label}) oturuma iletildi.")),
                            tone: ToastTone::Info,
                        });
                        Effects::damage(DamageKind::Chrome)
                    } else {
                        Effects::damage(DamageKind::None)
                    }
                }
            }
        }
    }

    /// Use Claude's own conversation title (`ai-title` record in the transcript) as the session
    /// name instead of the folder name. Only that one field is read, at most every 20 s per
    /// session, and nothing else from the transcript is kept. Returns whether a title changed.
    fn refresh_claude_titles(&mut self, now: Instant) -> bool {
        if std::env::var_os("MINY_NO_TRANSCRIPT").is_some() {
            return false;
        }
        let Some(home) = ade_transcript::claude_home() else {
            return false;
        };
        let targets: Vec<(SessionId, Option<u32>)> = self
            .manager
            .sessions()
            .iter()
            .filter(|s| {
                s.info.agent == ProcessAgent::Claude
                    && matches!(s.info.state, SessionState::Running | SessionState::ClosedTab)
            })
            .map(|s| (s.info.id, s.root_pid()))
            .collect();
        self.title_checks.retain(|id, _| targets.iter().any(|(t, _)| t == id));
        self.claude_subagents.retain(|id, _| targets.iter().any(|(t, _)| t == id));
        let mut changed = false;
        for (id, root_pid) in targets {
            let check = self.title_checks.entry(id).or_insert(TitleCheck {
                next_check: now,
                path: None,
                next_resolve: now,
            });
            if now < check.next_check {
                continue;
            }
            check.next_check = now + TITLE_CHECK_EVERY;
            if check.path.is_none() || now >= check.next_resolve {
                check.next_resolve = now + TITLE_RESOLVE_EVERY;
                check.path = root_pid.and_then(|root| {
                    let mut pids = vec![root];
                    pids.extend(ade_sessions::descendant_pids(root));
                    ade_transcript::find_claude_session(&home, &pids)
                        .and_then(|r| ade_transcript::find_claude_transcript(&home, &r))
                });
            }
            let Some(path) = check.path.clone() else {
                continue;
            };
            // Sub-agents still running (the `Agent` tool runs inside Claude, not as a process).
            let agents = ade_transcript::pending_subagents(&path, 256 * 1024);
            if self.claude_subagents.get(&id).map_or(!agents.is_empty(), |old| *old != agents) {
                if agents.is_empty() {
                    self.claude_subagents.remove(&id);
                } else {
                    self.claude_subagents.insert(id, agents);
                }
                changed = true;
            }
            // Follow the conversation id (it changes when Claude forks a resumed conversation).
            let conversation = path
                .file_stem()
                .and_then(|n| n.to_str())
                .map(str::to_owned);
            if let Some(cid) = conversation
                && self.manager.resume_id(id) != Some(cid.as_str())
            {
                self.manager.set_resume_id(id, Some(cid));
                changed = true;
            }
            if let Some(title) = ade_transcript::read_ai_title(&path)
                && let Some(session) = self.manager.session_mut(id)
                && session.info.title != title
            {
                session.info.title = title;
                changed = true;
            }
        }
        if changed {
            self.mark_state_dirty();
        }
        changed
    }

    /// Ministür chat view is in charge (not Code, and no agent TUI overlay is open).
    fn ministur_view_active(&self) -> bool {
        self.settings.view_mode == PersistedViewMode::Ministur && !self.tui_overlay
    }

    /// Detect an open agent overlay on the active session; returns whether the flag changed.
    fn refresh_tui_overlay(&mut self) -> bool {
        let want = self.settings.view_mode == PersistedViewMode::Ministur
            && self
                .active_session
                .and_then(|id| self.manager.session(id))
                .filter(|s| {
                    s.info.state == SessionState::Running && s.info.agent != ProcessAgent::Shell
                })
                .is_some_and(|s| {
                    crate::claude_screen::analyze(&crate::ministur_parse::read_terminal_grid_text(s))
                        .overlay
                });
        let changed = want != self.tui_overlay;
        self.tui_overlay = want;
        changed
    }

    /// Ask the shell to play the "session finished" sound (debounced, respects the setting).
    fn request_finish_sound(&mut self, now: Instant) {
        if !self.settings.finish_sound {
            return;
        }
        if self
            .last_sound_at
            .is_some_and(|t| now.saturating_duration_since(t) < FINISH_SOUND_MIN_GAP)
        {
            return;
        }
        self.last_sound_at = Some(now);
        self.sound_request = true;
    }

    /// While the window is hidden a busy Claude session still needs a slow status poll so the
    /// finish sound can play (Codex / agy are covered by terminal output events).
    pub fn needs_hidden_finish_poll(&self) -> bool {
        (self.settings.finish_sound && self.claude_busy) || self.room_is_open()
    }

    /// `true` once per requested sound; the platform shell plays it (keeps the model test-safe).
    pub fn take_sound_request(&mut self) -> bool {
        std::mem::take(&mut self.sound_request)
    }

    /// Track terminal output bursts of Codex / agy sessions (cheap: a few counter reads).
    fn note_terminal_activity(&mut self, now: Instant) {
        let counts: Vec<(SessionId, usize)> = self
            .manager
            .sessions()
            .iter()
            .filter(|s| {
                matches!(s.info.agent, ProcessAgent::Codex | ProcessAgent::Agy)
                    && s.info.state == SessionState::Running
            })
            .filter_map(|s| Some((s.info.id, s.terminal()?.wake_count())))
            .collect();
        let live: Vec<SessionId> = counts.iter().map(|(id, _)| *id).collect();
        self.finish_watch.retain(|id, _| live.contains(id));
        for (id, count) in counts {
            let w = self.finish_watch.entry(id).or_insert(FinishWatch {
                last_count: count,
                last_change: now,
                burst_start: None,
            });
            if count != w.last_count {
                if w.burst_start.is_none()
                    || now.saturating_duration_since(w.last_change) > FINISH_BURST_GAP
                {
                    w.burst_start = Some(now);
                }
                w.last_count = count;
                w.last_change = now;
            }
        }
    }

    /// Fire the finish sound for a Codex / agy burst that went quiet. Returns whether it fired.
    pub fn tick_finish_watch_if_due(&mut self, now: Instant) -> bool {
        let mut fired = false;
        for w in self.finish_watch.values_mut() {
            if let Some(start) = w.burst_start
                && now.saturating_duration_since(w.last_change) >= FINISH_QUIET
            {
                if w.last_change.saturating_duration_since(start) >= FINISH_MIN_BURST {
                    fired = true;
                }
                w.burst_start = None;
            }
        }
        if fired {
            self.request_finish_sound(now);
        }
        fired
    }

    /// Next deadline at which a quiet-after-burst check is needed (`None` at rest: zero idle CPU).
    pub fn finish_watch_next_due(&self) -> Option<Instant> {
        self.finish_watch
            .values()
            .filter(|w| w.burst_start.is_some())
            .map(|w| w.last_change + FINISH_QUIET)
            .min()
    }

    fn activity_now(&self) -> Instant {
        #[cfg(test)]
        if let Some(t) = self.activity_clock_override {
            return t;
        }
        Instant::now()
    }

    /// Evaluate whether `sid` is genuinely working at `now`, combining live process state,
    /// Claude runtime status hook, fresh terminal grid changes, and `ACTIVITY_IDLE_TIMEOUT`.
    fn evaluate_ministur_liveness(
        &mut self,
        sid: SessionId,
        raw_text: &str,
        parsed: &crate::ministur_parse::ParsedMinistur,
        is_alive: bool,
        claude_status: Option<ClaudeRuntimeStatus>,
        now: Instant,
    ) -> bool {
        let hash = hash_str(raw_text);
        let entry = self
            .session_activity
            .entry(sid)
            .or_insert_with(|| SessionActivity {
                last_snapshot_hash: hash,
                last_output_at: now,
                is_working: false,
                last_live_at: None,
                last_working_label: None,
            });
        if hash != entry.last_snapshot_hash {
            entry.last_snapshot_hash = hash;
            entry.last_output_at = now;
        }
        let elapsed = now.saturating_duration_since(entry.last_output_at);
        let output_fresh = elapsed < ACTIVITY_IDLE_TIMEOUT;
        let hook_blocks = matches!(
            claude_status,
            Some(ClaudeRuntimeStatus::Idle | ClaudeRuntimeStatus::Waiting)
        );
        let has_signal = parsed.has_live_working_signal
            || matches!(claude_status, Some(ClaudeRuntimeStatus::Busy));
        let mut live_working =
            is_alive && !hook_blocks && !parsed.has_idle_prompt && output_fresh && has_signal;
        if live_working {
            entry.last_live_at = Some(now);
        } else if is_alive
            && !parsed.has_idle_prompt
            && !matches!(claude_status, Some(ClaudeRuntimeStatus::Waiting))
            && entry
                .last_live_at
                .is_some_and(|t| now.saturating_duration_since(t) < WORKING_HOLD)
        {
            live_working = true;
        } else {
            entry.last_working_label = None;
        }
        entry.is_working = live_working;
        live_working
    }

    /// Next single-shot deadline when an active session's working state should expire to Idle.
    /// Returns `None` at rest so idle CPU stays ~0%.
    pub fn activity_timeout_next_due(&self) -> Option<Instant> {
        let sid = self.active_session?;
        if self.settings.view_mode != PersistedViewMode::Ministur {
            return None;
        }
        let entry = self.session_activity.get(&sid)?;
        let idle_due = entry.last_output_at + ACTIVITY_IDLE_TIMEOUT;
        // A held row (see `WORKING_HOLD`) must also be re-evaluated once its hold runs out.
        let due = match entry.last_live_at {
            Some(t) if t + WORKING_HOLD > idle_due => t + WORKING_HOLD,
            _ => idle_due,
        };
        entry.is_working.then_some(due)
    }

    /// Expire stale working/thinking state once `ACTIVITY_IDLE_TIMEOUT` passes with no output.
    pub fn tick_activity_timeout_if_due(&mut self, now: Instant) -> bool {
        let Some(due) = self.activity_timeout_next_due() else {
            return false;
        };
        if now < due {
            return false;
        }
        self.sync_ui();
        true
    }

    fn mark_state_dirty(&mut self) {
        self.state_revision = self.state_revision.wrapping_add(1);
    }

    fn remember_recent(
        &mut self,
        agent: ProcessAgent,
        cwd: &std::path::Path,
        title: &str,
        resume_id: Option<String>,
    ) {
        let persisted_agent = to_persisted_agent(agent);
        let cwd = cwd.to_string_lossy().into_owned();
        let resume_id = resume_id.filter(|r| ade_sessions::is_valid_resume_id(r));
        match &resume_id {
            // The same conversation closed again: keep a single, freshest entry.
            Some(id) => self
                .recent_sessions
                .retain(|item| !(item.agent == persisted_agent && item.resume_id.as_deref() == Some(id))),
            None => {
                if self.recent_sessions.iter().any(|item| {
                    item.agent == persisted_agent
                        && item.cwd == cwd
                        && item.title == title
                        && item.resume_id.is_none()
                }) {
                    return;
                }
            }
        }
        self.recent_sessions.insert(
            0,
            RecentSession {
                agent: persisted_agent,
                cwd,
                title: title.to_owned(),
                closed_at: now_epoch_secs().max(0) as u64,
                resume_id,
            },
        );
        self.recent_sessions.truncate(8);
        self.mark_state_dirty();
    }

    /// Resolve the conversation a live Claude process is in right now (read-only: only the
    /// transcript's file name is used, never its content). This is authoritative, because the user
    /// can switch conversations inside one session (`/resume`, `/clear`).
    fn resolve_claude_conversation_id(&self, session: &ade_sessions::ManagedSession) -> Option<String> {
        if session.info.agent != ProcessAgent::Claude
            || session.info.state != SessionState::Running
            || std::env::var_os("MINY_NO_TRANSCRIPT").is_some()
        {
            return None;
        }
        let home = ade_transcript::claude_home()?;
        let root = session.root_pid()?;
        let mut pids = vec![root];
        pids.extend(ade_sessions::descendant_pids(root));
        let path = ade_transcript::find_claude_session(&home, &pids)
            .and_then(|r| ade_transcript::find_claude_transcript(&home, &r))?;
        path.file_stem()
            .and_then(|n| n.to_str())
            .filter(|n| ade_sessions::is_valid_resume_id(n))
            .map(str::to_owned)
    }

    /// Conversation id to persist for a session: freshly resolved while it runs, otherwise the
    /// last one we saw.
    fn claude_resume_id(&self, session: &ade_sessions::ManagedSession) -> Option<String> {
        if session.info.agent != ProcessAgent::Claude {
            return None;
        }
        self.resolve_claude_conversation_id(session)
            .or_else(|| self.manager.resume_id(session.info.id).map(str::to_owned))
    }

    /// Claude Code can move a conversation to a new transcript (a new session id) when it compacts
    /// it. If the stored id is such an old link, resume the newest one so no history is missing.
    fn current_claude_resume_id(agent: ProcessAgent, cwd: &str, resume_id: Option<String>) -> Option<String> {
        if agent != ProcessAgent::Claude || std::env::var_os("MINY_NO_TRANSCRIPT").is_some() {
            return resume_id;
        }
        let Some(stored) = resume_id.as_deref().filter(|r| ade_sessions::is_valid_resume_id(r)) else {
            return resume_id;
        };
        let moved = ade_transcript::claude_home().and_then(|home| {
            ade_transcript::follow_compaction(&home, &ade_transcript::ClaudeSessionRef::new(stored, Some(cwd.to_owned())))
        });
        moved.filter(|id| ade_sessions::is_valid_resume_id(id)).or(resume_id)
    }

    fn remember_all_sessions(&mut self) {
        let sessions: Vec<_> = self
            .manager
            .sessions()
            .iter()
            .map(|session| {
                (
                    session.info.agent,
                    session.info.cwd.clone(),
                    session.info.title.clone(),
                    self.claude_resume_id(session),
                )
            })
            .collect();
        for (agent, cwd, title, resume_id) in sessions {
            self.remember_recent(agent, &cwd, &title, resume_id);
        }
    }

    /// Apply persisted settings, recent folders, and window geometry at startup (without bumping
    /// `state_revision` so clean startup does not trigger an unnecessary disk write).
    pub fn apply_persisted_state(&mut self, state: &AppState) {
        self.settings = state.settings;
        self.recent_folders = state.recent_folders.clone();
        self.recent_sessions = state.recent_sessions.clone();
        let now = now_epoch_secs().max(0) as u64;
        for session in &state.sessions {
            let known = self.recent_sessions.iter().any(|r| {
                r.agent == session.agent
                    && match (&r.resume_id, &session.resume_id) {
                        (Some(a), Some(b)) => a == b,
                        (None, None) => r.cwd == session.cwd && r.title == session.title,
                        _ => false,
                    }
            });
            if !known {
                self.recent_sessions.insert(
                    0,
                    RecentSession {
                        agent: session.agent,
                        cwd: session.cwd.clone(),
                        title: session.title.clone(),
                        closed_at: now,
                        resume_id: session.resume_id.clone(),
                    },
                );
            }
        }
        self.recent_sessions.truncate(8);
        self.recent_folders.truncate(5);
        self.window_placement = state.window.clone();
        self.clean_exit_previous = state.clean_exit;
        self.unexpected_shutdown = !state.clean_exit;
        self.manager
            .set_claude_status_enabled(self.settings.claude_status_enabled);
        self.ui.view_mode = to_ui_view_mode(self.settings.view_mode);
        self.ui.color_theme = to_ui_color_theme(self.settings.theme);
        self.ui.quota_display_mode = to_ui_quota_display_mode(self.settings.quota_display_mode);
        self.ui.content = MainContent::ExternalTerminal { input_bar: None };
        self.ui.ram_warning_threshold_bytes = self.settings.ram_threshold_bytes();
        self.motion.snap_color_theme(self.ui.color_theme);
        self.motion.sync_targets(&self.ui);
        self.motion.apply_to_ui(&mut self.ui);
        if let Some(cache) = &state.quota_cache {
            let (claude_q, agy_q) = persisted_quota_cache_to_usage(cache);
            if claude_q.is_some() {
                self.usage.claude_quota = claude_q;
                self.claude_from_cache = true;
            }
            if agy_q.is_some() {
                self.usage.agy = agy_q;
                self.agy_from_cache = true;
            }
        }
    }

    /// Restore previously persisted sessions at startup using each agent's `--continue` /
    /// `resume --last` mechanism. Never crashes on missing folders or executables.
    /// Returns `(started_count, failed_or_not_found_count)`.
    pub fn restore_saved_sessions(&mut self, state: &AppState) -> (usize, usize) {
        let config = self.terminal_config();
        let mut restored_ids: Vec<SessionId> = Vec::with_capacity(state.sessions.len());
        let mut started = 0usize;
        let mut failed = 0usize;

        for saved in &state.sessions {
            let agent = from_persisted_agent(saved.agent);
            let cwd = PathBuf::from(&saved.cwd);
            match self.manager.spawn_resumed_with_config(
                agent,
                cwd,
                saved.title.clone(),
                saved.tab_open,
                Self::current_claude_resume_id(agent, &saved.cwd, saved.resume_id.clone()),
                config,
            ) {
                SpawnOutcome::Started(id) => {
                    self.views.insert(
                        id,
                        TerminalView::new(id, self.default_cols, self.default_rows),
                    );
                    if agent != ProcessAgent::Shell {
                        self.continue_watch.insert(id, Instant::now());
                    }
                    restored_ids.push(id);
                    started += 1;
                }
                SpawnOutcome::NotFound { id, .. } => {
                    restored_ids.push(id);
                    failed += 1;
                }
            }
        }

        self.open_tab_order.clear();
        for &idx in &state.open_tab_indices {
            if let Some(&id) = restored_ids.get(idx)
                && self.manager.session(id).is_some_and(|s| s.info.tab_open)
                && !self.open_tab_order.contains(&id)
            {
                self.open_tab_order.push(id);
            }
        }
        for &id in &restored_ids {
            if self.manager.session(id).is_some_and(|s| s.info.tab_open)
                && !self.open_tab_order.contains(&id)
            {
                self.open_tab_order.push(id);
            }
        }

        self.active_session = state
            .active_session_index
            .and_then(|idx| restored_ids.get(idx).copied())
            .filter(|id| self.manager.session(*id).is_some_and(|s| s.info.tab_open))
            .or_else(|| self.open_tab_order.first().copied())
            .or_else(|| restored_ids.first().copied());

        if started + failed > 0 {
            let body = if failed == 0 {
                format!("{started} oturum --continue ile geri yüklendi.")
            } else if started == 0 {
                format!("{failed} oturum geri yüklenemedi (bulunamadı/hata).")
            } else {
                format!("{started} oturum geri yüklendi, {failed} oturum bulunamadı/hata.")
            };
            self.ui.toast = Some(Toast {
                title: "Oturumlar geri yüklendi".into(),
                body: Some(body),
                tone: if failed > 0 {
                    ToastTone::Warning
                } else {
                    ToastTone::Info
                },
            });
        }

        self.sync_ui();
        (started, failed)
    }

    /// Build a strictly allowlisted `AppState` snapshot for `state.json`.
    /// NEVER includes chat content, transcripts, tokens, credentials, env, or MCP config/env.
    pub fn snapshot_persisted_state(&self) -> AppState {
        let mut sessions = Vec::with_capacity(self.manager.sessions().len());
        let mut id_to_idx: HashMap<SessionId, usize> = HashMap::new();
        for (idx, s) in self.manager.sessions().iter().enumerate() {
            id_to_idx.insert(s.info.id, idx);
            sessions.push(PersistedSession {
                agent: to_persisted_agent(s.info.agent),
                cwd: s.info.cwd.to_string_lossy().into_owned(),
                title: s.info.title.clone(),
                tab_open: s.info.tab_open,
                resume_id: self.claude_resume_id(s),
            });
        }

        let mut open_tab_indices = Vec::new();
        for id in &self.open_tab_order {
            if let Some(&idx) = id_to_idx.get(id)
                && sessions[idx].tab_open
                && !open_tab_indices.contains(&idx)
            {
                open_tab_indices.push(idx);
            }
        }
        for (idx, s) in sessions.iter().enumerate() {
            if s.tab_open && !open_tab_indices.contains(&idx) {
                open_tab_indices.push(idx);
            }
        }

        let active_session_index = self
            .active_session
            .and_then(|id| id_to_idx.get(&id).copied());

        AppState {
            version: STATE_SCHEMA_VERSION,
            sessions,
            open_tab_indices,
            active_session_index,
            window: self.window_placement.clone(),
            recent_folders: self.recent_folders.clone(),
            settings: self.settings,
            recent_sessions: self.recent_sessions.clone(),
            clean_exit: self.clean_exit_previous,
            quota_cache: usage_to_persisted_quota_cache(&self.usage),
        }
    }

    fn build_settings_panel_data(&self) -> SettingsPanelData {
        let min_ram = RAM_THRESHOLD_OPTIONS_MB[0];
        let max_ram = RAM_THRESHOLD_OPTIONS_MB[RAM_THRESHOLD_OPTIONS_MB.len() - 1];
        let min_font = FONT_SCALE_OPTIONS_PCT[0];
        let max_font = FONT_SCALE_OPTIONS_PCT[FONT_SCALE_OPTIONS_PCT.len() - 1];
        let min_scroll = SCROLL_SPEED_OPTIONS_PCT[0];
        let max_scroll = SCROLL_SPEED_OPTIONS_PCT[SCROLL_SPEED_OPTIONS_PCT.len() - 1];
        SettingsPanelData {
            view_mode: to_ui_view_mode(self.settings.view_mode),
            color_theme: to_ui_color_theme(self.settings.theme),
            ram_threshold_label: self.settings.ram_threshold_label(),
            can_decrease_ram: self.settings.ram_warning_threshold_mb > min_ram,
            can_increase_ram: self.settings.ram_warning_threshold_mb < max_ram,
            restore_sessions: self.settings.restore_sessions_on_startup,
            font_scale_pct: self.settings.terminal_font_scale_pct,
            can_decrease_font: self.settings.terminal_font_scale_pct > min_font,
            can_increase_font: self.settings.terminal_font_scale_pct < max_font,
            claude_status_enabled: self.settings.claude_status_enabled,
            claude_probe_without_message: self.settings.claude_probe_without_message,
            agy_auto_refresh: self.settings.agy_auto_refresh_on_startup,
            quota_display_mode: to_ui_quota_display_mode(self.settings.quota_display_mode),
            ministur_mascots: self.settings.ministur_mascots,
            scroll_speed_label: self.settings.scroll_speed_label(),
            can_decrease_scroll_speed: self.settings.scroll_speed_pct > min_scroll,
            can_increase_scroll_speed: self.settings.scroll_speed_pct < max_scroll,
            tools_installed: tool_installed_flags(),
            finish_sound: self.settings.finish_sound,
            remote_enabled: self.remote.is_some(),
            remote_status: self.remote_row_status(crate::remote::now_ms()).0,
            remote_action: self.remote_row_status(crate::remote::now_ms()).1,
        }
    }

    fn refresh_open_settings_panel(&mut self) {
        if self.ui.settings_panel.is_some() {
            self.ui.settings_panel = Some(self.build_settings_panel_data());
        }
    }

    fn resolve_active_ram_banner(&mut self) -> Option<Banner> {
        let id = self.active_session?;
        let threshold = self.settings.ram_threshold_bytes();

        let (agent, title, ram, tab_open, is_live_state) = {
            let s = self.manager.session(id)?;
            (
                s.info.agent,
                s.info.title.clone(),
                s.info.ram_bytes?,
                s.info.tab_open,
                matches!(
                    s.info.state,
                    SessionState::Running | SessionState::ClosedTab
                ),
            )
        };
        if !tab_open || !is_live_state || ram < threshold {
            return None;
        }

        if let Some(&(dismissed_threshold, next_trigger)) = self.ram_dismissed.get(&id) {
            if dismissed_threshold != threshold {
                self.ram_dismissed.remove(&id);
            } else if ram < next_trigger {
                return None;
            } else {
                // Reached +25% above threshold -> re-show banner.
                self.ram_dismissed.remove(&id);
            }
        }

        let (message, primary_btn) = match agent {
            ProcessAgent::Claude | ProcessAgent::Agy => (
                "Bu oturum çok RAM harcıyor. \"--continue\" methodu ile yeniden başlatmanızı tavsiye ederiz.".to_owned(),
                Some("Yeniden başlat (devam et)".to_owned()),
            ),
            ProcessAgent::Codex => (
                "Bu oturum çok RAM harcıyor. \"resume --last\" methodu ile yeniden başlatmanızı tavsiye ederiz.".to_owned(),
                Some("Yeniden başlat (devam et)".to_owned()),
            ),
            ProcessAgent::Shell => (
                "Bu oturum çok RAM harcıyor. Kabuk oturumu --continue desteklemiyor; gerekirse yeni oturum açabilirsiniz.".to_owned(),
                None,
            ),
        };

        Some(Banner {
            tone: BannerTone::Warning,
            icon: "ram".into(),
            message,
            primary_btn,
            secondary_btn: Some("Şimdilik kalsın".into()),
            right_tag: Some(format!("{} · {}", title, format_ram_bytes(ram))),
        })
    }

    fn read_mcp_hints_for_cwd(&self, cwd: &std::path::Path) -> Vec<McpRuntimeHint> {
        #[cfg(test)]
        let res = if let Some(ref p) = self.mcp_config_path_override {
            ade_state::read_claude_mcp_runtime_hints(p, Some(cwd))
        } else {
            ade_state::read_default_claude_mcp_runtime_hints(Some(cwd))
        };
        #[cfg(not(test))]
        let res = ade_state::read_default_claude_mcp_runtime_hints(Some(cwd));
        res.unwrap_or_default()
    }

    fn refresh_mcp_hints_for_session(&mut self, id: SessionId) {
        if let Some(cwd) = self.manager.session(id).map(|s| s.info.cwd.clone()) {
            let hints = self.read_mcp_hints_for_cwd(&cwd);
            self.mcp_hints_cache.insert(id, hints);
        }
    }

    /// Compute honest MCP header badge + per-server status dots for Claude session `id` at `now`.
    fn evaluate_session_mcp_status(
        &self,
        id: SessionId,
        now: Instant,
    ) -> Option<(McpBadgeState, HashMap<String, McpServerStatus>)> {
        let session = self.manager.session(id)?;
        if session.info.agent != ProcessAgent::Claude {
            return None;
        }
        let applied = session.selected_mcps();
        let mut status_map: HashMap<String, McpServerStatus> = HashMap::new();

        // Check draft changes in open MCP panel for this session
        let draft_names: Option<Vec<String>> = if self.mcp_panel_session == Some(id) {
            self.ui.mcp_panel.as_ref().map(|p| {
                p.servers
                    .iter()
                    .filter(|s| s.enabled)
                    .map(|s| s.name.clone())
                    .collect()
            })
        } else {
            None
        };

        if applied.is_empty() {
            if let Some(draft) = draft_names
                && !draft.is_empty()
            {
                for name in &draft {
                    status_map.insert(name.clone(), McpServerStatus::PendingApply);
                }
                return Some((
                    McpBadgeState {
                        label: format!("MCP · {} seçili (uygulanmadı)", draft.len()),
                        tone: McpBadgeTone::Neutral,
                    },
                    status_map,
                ));
            }
            return Some((
                McpBadgeState {
                    label: "MCP".into(),
                    tone: McpBadgeTone::Neutral,
                },
                status_map,
            ));
        }

        let hints = self
            .mcp_hints_cache
            .get(&id)
            .map(Vec::as_slice)
            .unwrap_or(&[]);
        let matches =
            match_mcp_servers_to_processes(applied, hints, session.descendant_images());
        let in_grace = session.is_alive()
            && self
                .mcp_restarted_at
                .get(&id)
                .is_some_and(|t| now.saturating_duration_since(*t) < Duration::from_secs(MCP_STARTING_GRACE_SECS));

        let total = applied.len();
        let mut active_count = 0usize;
        let mut remote_count = 0usize;
        let mut missing_count = 0usize;

        for m in matches {
            let st = match m.state {
                McpProcessProbeState::Active => {
                    active_count += 1;
                    McpServerStatus::Active
                }
                McpProcessProbeState::Remote => {
                    remote_count += 1;
                    McpServerStatus::Remote
                }
                McpProcessProbeState::NotFound => {
                    missing_count += 1;
                    if in_grace {
                        McpServerStatus::Starting
                    } else {
                        McpServerStatus::NotRunning
                    }
                }
            };
            status_map.insert(m.name, st);
        }

        // Mark newly toggled draft servers in the open panel as PendingApply
        if let Some(draft) = &draft_names {
            for name in draft {
                if !applied.iter().any(|a| a == name) {
                    status_map.insert(name.clone(), McpServerStatus::PendingApply);
                }
            }
        }

        let badge = if missing_count == 0 && active_count > 0 {
            let verified = active_count + remote_count;
            McpBadgeState {
                label: format!("MCP · {verified}/{total} aktif"),
                tone: McpBadgeTone::Active,
            }
        } else if missing_count == 0 && remote_count > 0 {
            McpBadgeState {
                label: format!("MCP · {remote_count}/{total} uzak"),
                tone: McpBadgeTone::Active,
            }
        } else if in_grace {
            McpBadgeState {
                label: format!("MCP · {active_count}/{total} başlatılıyor…"),
                tone: McpBadgeTone::Starting,
            }
        } else {
            McpBadgeState {
                label: format!("MCP · {active_count}/{total} çalışmıyor"),
                tone: McpBadgeTone::Warning,
            }
        };

        Some((badge, status_map))
    }

    /// Adaptive RAM/MCP sample interval (reuses the single existing `SampleTick` schedule —
    /// ZERO new timers: 1s during the first 60s after an MCP apply or while MCP panel is open,
    /// otherwise standard 2s `RAM_SAMPLE_INTERVAL`).
    pub fn preferred_sample_interval(&self, now: Instant) -> Duration {
        let fast_mcp = self
            .active_session
            .and_then(|id| self.manager.session(id).map(|s| (id, s)))
            .is_some_and(|(id, s)| {
                s.info.agent == ProcessAgent::Claude
                    && !s.selected_mcps().is_empty()
                    && (self.ui.mcp_panel.is_some()
                        || self.mcp_restarted_at.get(&id).is_some_and(|t| {
                            now.saturating_duration_since(*t)
                                < Duration::from_secs(MCP_FAST_POLL_WINDOW_SECS)
                        }))
            });
        if fast_mcp {
            Duration::from_secs(1)
        } else {
            ade_sessions::RAM_SAMPLE_INTERVAL
        }
    }

    /// Next scheduled mascot / live-thinking animation wakeup
    /// (`None` when sleeping, mascots disabled + idle, hidden, or reduced-motion -> 0% idle CPU).
    pub fn mascot_next_due(&self) -> Option<Instant> {
        if self.motion.reduced_motion
            || self.settings.view_mode != PersistedViewMode::Ministur
        {
            return None;
        }
        let has_active_visual = match &self.ui.content {
            MainContent::Ministur(d) => {
                (self.settings.ministur_mascots && d.mascot_agent.is_some())
                    || d.blocks
                        .iter()
                        .any(|b| matches!(b, ade_ui::sample::MinisturBlock::Thinking(_)))
            }
            _ => false,
        };
        if !has_active_visual {
            return None;
        }
        self.next_mascot_tick
    }

    /// Advance the roaming mascot physics (30 fps cap while moving, 0 frames while pausing/sleeping)
    /// and active thinking spinner ONLY when due.
    ///
    /// Returns `Some(Some(narrow_rect))` when ONLY the mascot moved so the host repaints strictly
    /// the narrow union of previous + current mascot bounds (~90×68 px, never full screen),
    /// `Some(None)` when the thinking spinner ticked, or `None` when nothing changed.
    pub fn tick_mascot_if_due(
        &mut self,
        now: Instant,
        layout: Option<&WindowLayout>,
    ) -> Option<Option<ade_core::Rect>> {
        let (has_mascot, has_thinking, mood) = match &self.ui.content {
            MainContent::Ministur(d) if !self.motion.reduced_motion => {
                let m = self.settings.ministur_mascots && d.mascot_agent.is_some();
                let t = d
                    .blocks
                    .iter()
                    .any(|b| matches!(b, ade_ui::sample::MinisturBlock::Thinking(_)));
                (m, t, d.mascot_mood)
            }
            _ => (false, false, MascotMood::Idle),
        };

        if !has_mascot && !has_thinking {
            self.next_mascot_tick = None;
            self.last_mascot_step_at = None;
            if self.mascot_phase != 0 {
                self.mascot_phase = 0;
                self.ui.motion.mascot_phase = 0;
                return Some(None);
            }
            return None;
        }

        if has_mascot {
            self.mascot_walker.set_mood(mood);
        }

        let mood_changed = mood != self.mascot_last_mood;
        if mood_changed {
            self.mascot_last_mood = mood;
            self.mascot_phase = 0;
            self.ui.motion.mascot_phase = 0;
            self.last_mascot_step_at = Some(now);
            let next_delay = if has_mascot {
                self.mascot_walker
                    .next_step_delay(self.motion.reduced_motion)
                    .or_else(|| has_thinking.then(|| Duration::from_secs_f32(MASCOT_ACTIVE_STEP_SECS)))
            } else {
                Some(Duration::from_secs_f32(MASCOT_ACTIVE_STEP_SECS))
            };
            self.next_mascot_tick = next_delay.map(|d| now + d);
            self.ui.motion.mascot_pose = self.mascot_walker.pose();
            return Some(None);
        }

        let due = match self.next_mascot_tick {
            Some(t) => t,
            None => {
                self.last_mascot_step_at = Some(now);
                let delay = if has_mascot {
                    self.mascot_walker
                        .next_step_delay(self.motion.reduced_motion)
                        .or_else(|| {
                            has_thinking.then(|| Duration::from_secs_f32(MASCOT_ACTIVE_STEP_SECS))
                        })
                } else {
                    Some(Duration::from_secs_f32(MASCOT_ACTIVE_STEP_SECS))
                };
                self.next_mascot_tick = delay.map(|d| now + d);
                return None;
            }
        };

        if now < due {
            return None;
        }

        let dt = self
            .last_mascot_step_at
            .map_or(0.033, |prev| now.saturating_duration_since(prev).as_secs_f32());
        self.last_mascot_step_at = Some(now);

        let mut mascot_changed = false;
        let prev_rect = self.last_mascot_dirty_rect;
        if has_mascot {
            mascot_changed = self.mascot_walker.step(dt, self.motion.reduced_motion);
            self.ui.motion.mascot_pose = self.mascot_walker.pose();
        }

        let mut phase_changed = false;
        if has_thinking || (has_mascot && mood != MascotMood::Idle && !self.mascot_walker.is_actively_moving()) {
            self.mascot_phase = (self.mascot_phase + 1) % 4;
            self.ui.motion.mascot_phase = self.mascot_phase;
            phase_changed = true;
        }

        let next_delay = if has_mascot {
            let m_delay = self.mascot_walker.next_step_delay(self.motion.reduced_motion);
            let t_delay = has_thinking.then(|| Duration::from_secs_f32(MASCOT_ACTIVE_STEP_SECS));
            match (m_delay, t_delay) {
                (Some(a), Some(b)) => Some(a.min(b)),
                (a, b) => a.or(b),
            }
        } else {
            Some(Duration::from_secs_f32(MASCOT_ACTIVE_STEP_SECS))
        };
        self.next_mascot_tick = next_delay.map(|d| now + d);

        if !mascot_changed && !phase_changed {
            return None;
        }

        if has_mascot && !has_thinking && let Some(l) = layout {
            let stage = ministur_mascot_stage_rect(l.content, None);
            let curr = compute_mascot_hit_rect(stage, self.ui.motion.mascot_pose);
            self.last_mascot_dirty_rect = Some(curr);
            let union = match prev_rect {
                Some(p) => {
                    let min_x = p.x.min(curr.x) - 4.0;
                    let min_y = p.y.min(curr.y) - 4.0;
                    let max_x = (p.x + p.w).max(curr.x + curr.w) + 4.0;
                    let max_y = (p.y + p.h).max(curr.y + curr.h) + 4.0;
                    ade_core::Rect::new(min_x, min_y, max_x - min_x, max_y - min_y)
                }
                None => ade_core::Rect::new(curr.x - 4.0, curr.y - 4.0, curr.w + 8.0, curr.h + 8.0),
            };
            return Some(Some(union));
        }

        Some(None)
    }

    fn open_mcp_panel_for_active(&mut self) -> bool {
        let Some(id) = self.active_session else {
            return false;
        };
        let Some(session) = self.manager.session(id) else {
            return false;
        };
        if session.info.agent != ProcessAgent::Claude {
            return false;
        }
        let session_name = session.info.title.clone();
        let cwd = session.info.cwd.clone();
        let selected_now: Vec<String> = session.selected_mcps().to_vec();
        let is_running = session.is_alive();
        self.refresh_mcp_hints_for_session(id);
        let status_map = self
            .evaluate_session_mcp_status(id, Instant::now())
            .map(|(_, m)| m)
            .unwrap_or_default();

        #[cfg(test)]
        let cfg_result = if let Some(ref p) = self.mcp_config_path_override {
            ade_state::read_claude_mcp_servers(p, Some(&cwd))
        } else {
            ade_state::read_default_claude_mcp_servers(Some(&cwd))
        };
        #[cfg(not(test))]
        let cfg_result = ade_state::read_default_claude_mcp_servers(Some(&cwd));

        let (servers, subtitle) = match cfg_result {
            Ok(list) => {
                let opts = list
                    .into_iter()
                    .map(|srv| {
                        let enabled = selected_now.iter().any(|s| s == &srv.name);
                        let status = if enabled {
                            status_map
                                .get(&srv.name)
                                .copied()
                                .unwrap_or(McpServerStatus::PendingApply)
                        } else {
                            McpServerStatus::NotSelected
                        };
                        McpServerOption {
                            enabled,
                            detail: srv.detail_label(),
                            name: srv.name,
                            ram_mb: 0, // Never fabricate estimated MB when unmeasured.
                            status,
                        }
                    })
                    .collect();
                let sub = if is_running {
                    "Oturum MCP'siz başlar. Kaydet onay sonrası yalnızca bu oturumu --continue ile yeniler."
                } else {
                    "Oturum şu an çalışmıyor. Kaydet onay sonrası bu oturumu --continue ile başlatmayı dener."
                };
                (opts, sub.to_owned())
            }
            Err(err) => (
                Vec::new(),
                format!("{err}. Oturum MCP'siz çalışmaya devam eder."),
            ),
        };

        self.mcp_panel_session = Some(id);
        self.ui.picker.open = false;
        self.ui.context_menu = None;
        self.ui.settings_panel = None;
        self.ui.search_focused = false;
        self.ui.mcp_panel = Some(McpPanelData {
            title: "MCP belleği".into(),
            session_name,
            subtitle,
            servers,
            save_btn: "Kaydet ve devam et".into(),
            cancel_btn: "Vazgeç".into(),
        });
        true
    }

    fn restart_session_with_continue(
        &mut self,
        id: SessionId,
        selected_mcps: Option<Vec<String>>,
    ) -> Result<Option<String>, String> {
        let (cols, rows) = self
            .views
            .get(&id)
            .map(|v| (v.cols, v.rows))
            .unwrap_or((self.default_cols, self.default_rows));
        let config = TerminalConfig {
            cols: cols.max(1),
            lines: rows.max(1),
            cell_width: self.cell_width.max(1),
            cell_height: self.cell_height.max(1),
            scrollback: 10_000,
        };
        // Restarting must reopen THIS conversation, not the newest one in the folder: look up the
        // live conversation id before the old process goes away.
        let fresh = self
            .manager
            .session(id)
            .and_then(|s| self.resolve_claude_conversation_id(s));
        if let Some(cid) = fresh {
            self.manager.set_resume_id(id, Some(cid));
        }
        // A Claude session that has no conversation yet (nothing typed) has nothing to continue:
        // `--continue` would open the newest conversation of the folder, which is another session's.
        let is_claude = self
            .manager
            .session(id)
            .is_some_and(|s| s.info.agent == ProcessAgent::Claude);
        let continue_conversation = !is_claude
            || std::env::var_os("MINY_NO_TRANSCRIPT").is_some()
            || self.manager.resume_id(id).is_some();
        let notice = self
            .manager
            .restart_session_keeping_conversation(id, config, selected_mcps, continue_conversation)?;
        let view = self
            .views
            .entry(id)
            .or_insert_with(|| TerminalView::new(id, cols, rows));
        view.cols = cols.max(1);
        view.rows = rows.max(1);
        view.hashes.clear();
        view.selection = None;
        view.scroll = 0;
        view.user_scrolled_up = false;
        self.ram_dismissed.remove(&id);
        self.continue_watch.insert(id, Instant::now());
        if !self.open_tab_order.contains(&id) {
            self.open_tab_order.push(id);
        }
        self.active_session = Some(id);
        self.sync_ui();
        Ok(notice)
    }

    #[cfg(test)]
    pub fn set_usage_clock_for_test(&mut self, now_epoch: i64, tz_offset_secs: i64) {
        self.usage_clock_override = Some((now_epoch, tz_offset_secs));
    }

    fn usage_clock(&self) -> (i64, i64) {
        self.usage_clock_override
            .unwrap_or_else(|| (now_epoch_secs(), local_tz_offset_secs()))
    }

    pub fn terminal_config(&self) -> TerminalConfig {
        TerminalConfig {
            cols: self.default_cols.max(1),
            lines: self.default_rows.max(1),
            cell_width: self.cell_width.max(1),
            cell_height: self.cell_height.max(1),
            scrollback: 10_000,
        }
    }

    pub fn remote_enabled(&self) -> bool {
        self.remote.is_some()
    }

    /// Switch remote management on or off. Turning it on loads the paired devices; turning it
    /// off drops everything held in memory (the stored pairings stay on disk).
    pub fn set_remote_enabled(&mut self, on: bool) {
        self.set_remote_enabled_at(on, Some(crate::remote::store_path()));
    }

    fn set_remote_enabled_at(&mut self, on: bool, path: Option<PathBuf>) {
        if on {
            if self.remote.is_none() {
                self.remote = Some(crate::remote::RemoteHub::open(path));
            }
        } else {
            self.remote = None;
            self.pending_remote = None;
        }
    }

    /// Answer one wire message from the phone; `None` while remote management is off.
    pub fn remote_handle_wire(&mut self, wire: &str, now_ms: u64) -> Option<String> {
        let sessions: Vec<ade_remote::SessionInfo> =
            self.ui.sessions.iter().filter_map(remote_session_info).collect();
        // The hub is taken out while it runs so the backend may use the whole model.
        let mut hub = self.remote.take()?;
        let reply = {
            let mut backend = RemoteBridge { model: self, sessions };
            hub.handle_wire(&mut backend, wire, now_ms)
        };
        self.remote = Some(hub);
        self.sync_remote_prompt(now_ms);
        Some(reply)
    }

    pub fn remote_set_link(&mut self, link: crate::remote::Link) {
        if let Some(hub) = &mut self.remote
            && hub.link != link
        {
            hub.link = link;
            self.sync_ui();
        }
    }

    /// Wire messages to push to the phone (events happened since the last call).
    pub fn take_remote_pushes(&mut self, now_ms: u64) -> Vec<String> {
        self.remote.as_mut().map(|h| h.take_pushes(now_ms)).unwrap_or_default()
    }

    /// Ask the user about a phone that is waiting to pair (once, and never over another dialog).
    fn sync_remote_prompt(&mut self, now_ms: u64) {
        let Some(hub) = &self.remote else { return };
        let Some(request) = hub.pending(now_ms) else {
            if self.pending_remote == Some(crate::remote::RemoteConfirm::ApprovePairing) {
                if self.remote_confirm_is_open() {
                    self.ui.confirm = None;
                }
                self.pending_remote = None;
            }
            return;
        };
        let showing_code = self.pending_remote == Some(crate::remote::RemoteConfirm::ShowCode)
            && self.remote_confirm_is_open();
        if self.ui.confirm.is_some() && !showing_code {
            return;
        }
        self.pending_remote = Some(crate::remote::RemoteConfirm::ApprovePairing);
        self.ui.confirm = Some(Confirm {
            title: REMOTE_PAIR_TITLE.into(),
            body: format!(
                "\"{}\" bu bilgisayardaki Claude, Codex ve agy oturumlarını görmek, onlara mesaj göndermek ve izin isteklerini yanıtlamak istiyor. Bu, telefona bilgisayarında iş yaptırma yetkisi verir. Kodu sen girdiysen onayla.",
                request.name
            ),
            ok: "Onayla".into(),
            cancel: "Reddet".into(),
            destructive: false,
        });
    }

    /// `pending_remote` only counts while one of the remote dialogs is the one on screen, so a
    /// stale marker can never turn an unrelated confirm (quit, end session) into a remote action.
    fn remote_confirm_is_open(&self) -> bool {
        self.ui
            .confirm
            .as_ref()
            .is_some_and(|c| {
                c.title == REMOTE_PAIR_TITLE
                    || c.title == REMOTE_REVOKE_TITLE
                    || c.title == REMOTE_CODE_TITLE
            })
    }

    /// Take the remote action that belongs to the dialog being answered, if it is ours.
    fn take_remote_action(&mut self) -> Option<crate::remote::RemoteConfirm> {
        let ours = self.remote_confirm_is_open();
        let action = self.pending_remote.take();
        if ours { action } else { None }
    }

    /// The sidebar `Features` list: remote management with its current state.
    /// Data of the remote-management pop-up for the current state.
    fn build_remote_panel(&self) -> ade_ui::RemotePanelData {
        let mut data = self.build_remote_panel_inner();
        data.app_qr = self.remote_app_qr;
        data
    }

    fn build_remote_panel_inner(&self) -> ade_ui::RemotePanelData {
        match &self.remote {
            Some(hub) => hub.panel(crate::remote::now_ms()),
            None => ade_ui::RemotePanelData {
                stage: ade_ui::RemoteStage::Off,
                status: "Kapalı".into(),
                link_note: String::new(),
                action: String::new(),
                app_qr: false,
            },
        }
    }

    fn build_features(&self) -> Vec<FeatureEntry> {
        let (status, active) = match &self.remote {
            Some(hub) => hub.short_status(crate::remote::now_ms()),
            None => ("Kapalı".to_owned(), false),
        };
        vec![FeatureEntry {
            icon: "phone".into(),
            label: "Uzaktan yönetme".into(),
            status,
            active,
        }]
    }

    fn remote_row_status(&self, now_ms: u64) -> (String, String) {
        match &self.remote {
            Some(hub) => (hub.status_text(now_ms), hub.action_label(now_ms).to_owned()),
            None => ("Kapalı".into(), String::new()),
        }
    }

    /// Automatic agy quota refresh only when agy already answered once (never nag a machine
    /// that does not have it).
    pub fn auto_refresh_agy_quota(&self) -> bool {
        self.usage.agy.is_some()
    }

    /// Automatic Claude quota refresh via the hidden `/usage` probe: only when no Miny Claude
    /// session is running (a live session already feeds the quota through its statusLine, for free).
    pub fn auto_refresh_claude_quota(&self) -> bool {
        self.settings.claude_status_enabled
            && self.settings.claude_probe_without_message
            && !self.manager.sessions().iter().any(|s| {
                s.info.agent == ProcessAgent::Claude && s.info.state == SessionState::Running
            })
    }

    pub fn has_live_processes(&self) -> bool {
        self.manager.has_live_processes()
    }

    pub fn active_dir(&self) -> PathBuf {
        self.active_session
            .and_then(|id| self.manager.session(id))
            .map(|s| s.info.cwd.clone())
            .unwrap_or_else(|| {
                std::env::var_os("USERPROFILE")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."))
            })
    }

    /// Enforce viewport bottom-pinning invariant for `id`:
    /// - In `ALT_SCREEN`, scrollback is inactive (`user_scrolled_up = false`, `scroll = 0`).
    /// - On primary screen, if `!user_scrolled_up` and `display_offset != 0` (e.g. due to resize
    ///   reflow, alt-screen transition, or stray state), snap immediately back to `Scroll::Bottom`.
    /// - If `display_offset == 0` (e.g. after `CSI 3J` history clear or scrolling down), clear
    ///   `user_scrolled_up` so live output auto-follows again.
    pub fn enforce_scroll_pin_for_session(&mut self, id: SessionId) -> usize {
        let Some(terminal) = self.manager.session(id).and_then(|s| s.terminal()) else {
            return 0;
        };
        let mut user_scrolled = self
            .views
            .get(&id)
            .map(|v| v.user_scrolled_up)
            .unwrap_or(false);
        let mut term = terminal.term.lock();
        let (offset, history_size, visible_lines) = if term.mode().contains(TermMode::ALT_SCREEN) {
            user_scrolled = false;
            (0, 0, term.screen_lines())
        } else {
            let mut off = term.grid().display_offset();
            if !user_scrolled && off != 0 {
                term.scroll_display(Scroll::Bottom);
                off = 0;
            } else if off == 0 {
                user_scrolled = false;
            }
            (off, term.grid().history_size(), term.screen_lines())
        };
        drop(term);
        if let Some(view) = self.views.get_mut(&id) {
            let prev_scroll = view.scroll;
            view.scroll = offset;
            view.history_size = history_size;
            view.visible_lines = visible_lines;
            view.user_scrolled_up = user_scrolled;
            if !user_scrolled {
                view.scroll_spring.snap(0.0);
            } else if offset != prev_scroll && !view.scroll_spring.is_animating() {
                view.scroll_spring.snap(offset as f32);
            }
        }
        if self.active_session == Some(id) {
            self.ui.terminal_scroll_offset = offset;
            self.ui.terminal_scroll_history = history_size;
            self.ui.terminal_scroll_visible = visible_lines;
        }
        offset
    }

    /// Snap the active session back to live bottom (`display_offset == 0` in Code, `scroll_offset == 0`
    /// in Ministür) and resume auto-follow. Returns `true` if the viewport was scrolled up beforehand.
    pub fn scroll_active_to_bottom(&mut self) -> bool {
        let Some(id) = self.active_session else {
            return false;
        };
        if matches!(self.ui.content, MainContent::Ministur(_)) {
            let cur = self.ministur_scroll.get(&id).copied().unwrap_or(0.0);
            let spring_target = self
                .ministur_scroll_spring
                .get(&id)
                .map(|s| s.target)
                .unwrap_or(0.0);
            if cur <= 0.1 && spring_target <= 0.1 {
                return false;
            }
            self.ministur_scroll.insert(id, 0.0);
            self.ministur_scroll_spring
                .insert(id, SpringState::settled(0.0, MINISTUR_SCROLL_SPRING_SPEC));
            if let MainContent::Ministur(data) = &mut self.ui.content {
                data.scroll_offset = 0.0;
            }
            return true;
        }
        let had_flag = self
            .views
            .get(&id)
            .is_some_and(|v| v.user_scrolled_up || v.scroll > 0 || v.scroll_spring.target > 0.1);
        let mut was_scrolled = had_flag || self.ui.terminal_scroll_offset > 0;
        let (history_size, visible_lines) = if let Some(terminal) =
            self.manager.session(id).and_then(|s| s.terminal())
        {
            let mut term = terminal.term.lock();
            if term.grid().display_offset() != 0 {
                term.scroll_display(Scroll::Bottom);
                was_scrolled = true;
            }
            (term.grid().history_size(), term.screen_lines())
        } else {
            (0, 0)
        };
        if let Some(view) = self.views.get_mut(&id) {
            view.scroll = 0;
            view.history_size = history_size;
            view.visible_lines = visible_lines;
            view.user_scrolled_up = false;
            view.scroll_spring.snap(0.0);
        }
        self.ui.terminal_scroll_offset = 0;
        self.ui.terminal_scroll_history = history_size;
        self.ui.terminal_scroll_visible = visible_lines;
        was_scrolled
    }

    /// Write raw bytes to the active session ONLY when it is open and backed by a live/present terminal.
    /// Typing into a scrolled-up Code terminal jumps back to live bottom (`Scroll::Bottom`).
    pub fn write_active_input(&mut self, bytes: &[u8]) -> bool {
        let Some(id) = self.active_session else {
            return false;
        };
        let Some(session) = self.manager.session(id) else {
            return false;
        };
        if !session.info.tab_open {
            return false;
        }
        if !bytes.is_empty() {
            let _ = self.scroll_active_to_bottom();
        }
        let Some(terminal) = self.manager.session(id).and_then(|s| s.terminal()) else {
            return false;
        };
        terminal.write(bytes.to_vec());
        self.note_typed_keys(id, bytes);
        true
    }

    pub fn active_app_cursor_mode(&self) -> bool {
        self.active_session
            .and_then(|id| self.manager.session(id))
            .filter(|s| s.info.tab_open)
            .and_then(|s| s.terminal())
            .is_some_and(|t| t.term.lock().mode().contains(TermMode::APP_CURSOR))
    }

    pub fn active_is_agent_session(&self) -> bool {
        self.active_session
            .and_then(|id| self.manager.session(id))
            .filter(|s| s.info.tab_open)
            .is_some_and(|s| {
                matches!(
                    s.info.agent,
                    ProcessAgent::Claude | ProcessAgent::Codex | ProcessAgent::Agy
                )
            })
    }

    /// Next deadline for staged Ministür submit (separate `\r` write or ready-wait check).
    /// Returns `None` when nothing is queued -> 0% idle CPU.
    pub fn submit_next_due(&self) -> Option<Instant> {
        let mut earliest: Option<Instant> = None;
        for pending in self.pending_submits.values() {
            let due = match pending {
                PendingSubmit::WaitingForCr { send_cr_at, .. } => *send_cr_at,
                PendingSubmit::TypeAnswer { type_at, .. } => *type_at,
                PendingSubmit::Keys { next_at, .. } => *next_at,
            };
            earliest = Some(earliest.map_or(due, |e| e.min(due)));
        }
        for (id, queued) in &self.queued_submits {
            if !self.pending_submits.contains_key(id) {
                let due = queued.next_check;
                earliest = Some(earliest.map_or(due, |e| e.min(due)));
            }
        }
        earliest
    }

    /// The session's transcript slot, resolved and refreshed, once it has items.
    /// Whether a conversation already loaded in memory mentions `query` (lowercase, 3+ characters).
    /// Message search only looks at transcripts that are open anyway: no scanning of files, no index.
    fn transcript_mentions(&self, sid: SessionId, query: &str) -> bool {
        if query.chars().count() < 3 {
            return false;
        }
        let Some(tail) = self.transcript_slots.get(&sid).and_then(|slot| slot.tail.as_ref()) else {
            return false;
        };
        tail.items().iter().any(|item| match &item.kind {
            ade_transcript::ItemKind::User(t) | ade_transcript::ItemKind::Assistant(t) => {
                t.to_lowercase().contains(query)
            }
            _ => false,
        })
    }

    fn transcript_slot(&mut self, sid: SessionId, root_pid: Option<u32>) -> Option<&mut TranscriptSlot> {
        if std::env::var_os("MINY_NO_TRANSCRIPT").is_some() {
            return None;
        }
        let now = self.activity_now();
        let slot = self
            .transcript_slots
            .entry(sid)
            .or_insert_with(|| TranscriptSlot {
                tail: None,
                next_resolve: now,
                last_refresh: now,
                last_extend: None,
                loaded: false,
                cached_blocks: Vec::new(),
                cached_expanded: Vec::new(),
                cache_valid: false,
            });
        if now >= slot.next_resolve {
            // Re-resolve every 10 s once found (Claude may have been restarted), 3 s until then.
            slot.next_resolve = now + Duration::from_secs(if slot.tail.is_some() { 10 } else { 3 });
            let root = root_pid?;
            let home = ade_transcript::claude_home()?;
            let mut pids = vec![root];
            pids.extend(ade_sessions::descendant_pids(root));
            let resolved = ade_transcript::find_claude_session(&home, &pids)
                .and_then(|r| ade_transcript::find_claude_transcript(&home, &r));
            match resolved {
                Some(path) => {
                    let same = slot.tail.as_ref().is_some_and(|t| t.path_matches(&path));
                    if !same {
                        slot.tail = Some(ade_transcript::TranscriptTail::open(path));
                        slot.loaded = false;
                        slot.cache_valid = false;
                    }
                }
                None => slot.tail = None,
            }
        }
        let tail = slot.tail.as_mut()?;
        if !slot.loaded || now.duration_since(slot.last_refresh) >= Duration::from_millis(250) {
            if tail.refresh() || !slot.loaded {
                slot.cache_valid = false;
            }
            slot.last_refresh = now;
            slot.loaded = true;
        }
        if tail.items().is_empty() {
            return None;
        }
        Some(slot)
    }

    /// Transcript-backed Ministür blocks for a Claude session, or `None` to fall back to the
    /// terminal parser. Opens only the active session's own transcript, in memory only.
    fn transcript_blocks_for(
        &mut self,
        sid: SessionId,
        root_pid: Option<u32>,
        expanded: &HashSet<usize>,
    ) -> Option<Vec<MinisturBlock>> {
        let slot = self.transcript_slot(sid, root_pid)?;
        let tail = slot.tail.as_ref()?;
        let mut expanded_sorted: Vec<usize> = expanded.iter().copied().collect();
        expanded_sorted.sort_unstable();
        if !slot.cache_valid || slot.cached_expanded != expanded_sorted {
            slot.cached_blocks = crate::transcript_ministur::blocks_from_items(tail.items(), expanded);
            slot.cached_expanded = expanded_sorted;
            slot.cache_valid = true;
        }
        Some(slot.cached_blocks.clone())
    }

    /// What a paired phone sees of one session (Claude transcript, or the terminal text).
    fn remote_snapshot(&mut self, ui_id: &str, max_bytes: usize) -> Option<ade_remote::json::Value> {
        let sid = SessionId::parse_ui_id(ui_id)?;
        let waiting = self.waits_for_approval(ui_id);
        let (agent, root_pid) = {
            let session = self.manager.session(sid)?;
            (session.info.agent, session.root_pid())
        };
        // Keep the whole encrypted answer well under the phone link's message limit.
        let budget = max_bytes.min(96 * 1024);
        let screen = crate::ministur_parse::read_terminal_grid_text(self.manager.session(sid)?);
        let prompt = crate::prompt_screen::parse_choice_prompt(&screen);
        // Claude's own spinner line ("Bamboozling… · 12 sn · ↓ 3 token") while a turn runs.
        let working = (agent == ProcessAgent::Claude)
            .then(|| crate::claude_screen::analyze(&screen).working.map(|w| w.label()))
            .flatten();
        let mood = if waiting || prompt.is_some() {
            "waiting"
        } else if working.is_some() {
            "working"
        } else {
            "idle"
        };
        if let Some(label) = crate::model_info::model_effort_label(agent, &screen) {
            self.session_model_labels.insert(sid, label);
        }
        let model = self.session_model_labels.get(&sid).cloned();
        if agent == ProcessAgent::Claude
            && let Some(slot) = self.transcript_slot(sid, root_pid)
            && let Some(tail) = slot.tail.as_ref()
        {
            let view = crate::remote_view::from_transcript(ui_id, tail.items(), waiting, budget);
            let todos = crate::remote_view::latest_todos(tail.items());
            let older = tail.can_extend_history();
            let view = crate::remote_view::with_live(view, working, mood, &todos, older);
            let view = crate::remote_view::with_model(view, model);
            return Some(crate::remote_view::with_prompt(view, prompt.as_ref()));
        }
        let view = crate::remote_view::from_terminal(ui_id, &screen, waiting, budget);
        let view = crate::remote_view::with_live(view, working, mood, &[], false);
        let view = crate::remote_view::with_model(view, model);
        Some(crate::remote_view::with_prompt(view, prompt.as_ref()))
    }

    /// Deliver a phone's message through the same safe path as Ministür (bracketed paste, then a
    /// separate delayed Enter). Never touches the draft in the Ministür input box.
    fn remote_submit(&mut self, ui_id: &str, text: &str) -> Result<(), ade_remote::RemoteError> {
        use ade_remote::{ErrorCode, RemoteError};
        let fail = |m: &'static str| RemoteError::new(ErrorCode::BadRequest, m);
        let sid = SessionId::parse_ui_id(ui_id).ok_or_else(|| fail("no such session"))?;
        let now = self.activity_now();
        let Some(session) = self.manager.session(sid) else {
            return Err(RemoteError::new(ErrorCode::NotFound, "no such session"));
        };
        if session.info.agent == ProcessAgent::Shell {
            return Err(fail("not an agent session"));
        }
        if !session.info.tab_open || session.info.state != SessionState::Running || session.terminal().is_none() {
            return Err(fail("session is not running"));
        }
        if self.pending_submits.contains_key(&sid) || self.queued_submits.contains_key(&sid) {
            return Err(fail("previous message is still being delivered"));
        }
        self.deliver(sid, text.to_owned(), false, now)
            .map(|_| ())
            .map_err(|_| fail("session is not ready"))
    }

    /// Answer the permission card a session is waiting on (same keys as the Ministür buttons).
    /// Load one more step of conversation history for a phone's "older messages" request.
    fn remote_load_older(&mut self, ui_id: &str) {
        let Some(sid) = SessionId::parse_ui_id(ui_id) else {
            return;
        };
        let Some(root_pid) = self.manager.session(sid).map(|s| s.root_pid()) else {
            return;
        };
        if let Some(slot) = self.transcript_slot(sid, root_pid)
            && let Some(tail) = slot.tail.as_mut()
        {
            tail.extend_history();
        }
    }

    /// Pick option `number` of the numbered menu on the session's screen. The digit alone selects it
    /// (verified against a real Claude Code question menu); a free-text option then gets `text`
    /// typed into its input box. Refuses when no menu is showing, so a stale tap does nothing.
    fn remote_choose(&mut self, ui_id: &str, number: u8, text: Option<&str>) -> Result<(), ade_remote::RemoteError> {
        use ade_remote::{ErrorCode, RemoteError};
        let fail = |m: &'static str| RemoteError::new(ErrorCode::BadRequest, m);
        let sid = SessionId::parse_ui_id(ui_id).ok_or_else(|| RemoteError::new(ErrorCode::NotFound, "no such session"))?;
        let now = self.activity_now();
        if self.pending_submits.contains_key(&sid) {
            return Err(fail("previous message is still being delivered"));
        }
        let session = self
            .manager
            .session(sid)
            .filter(|s| s.info.tab_open && s.info.state == SessionState::Running)
            .ok_or_else(|| fail("session is not running"))?;
        let screen = live_screen(session);
        let prompt = crate::prompt_screen::parse_choice_prompt(&screen).ok_or_else(|| fail("no question is waiting"))?;
        let option = prompt
            .options
            .iter()
            .find(|o| o.number == number)
            .ok_or_else(|| fail("no such option"))?;
        if text.is_some() && !option.other {
            return Err(fail("this option takes no text"));
        }
        if session.terminal().is_none() {
            return Err(fail("session is not running"));
        }
        if !self.press_menu_option(sid, &prompt, number) {
            return Err(fail("no such option"));
        }
        if let Some(text) = text {
            self.pending_submits.insert(
                sid,
                PendingSubmit::TypeAnswer { text: text.to_owned(), type_at: now + Duration::from_millis(350) },
            );
        }
        Ok(())
    }

    /// Select option `number` of `prompt` in session `sid`. Most menus take the digit alone; a menu
    /// that saves the pick as a default (Claude's `/model`) is walked with the arrow keys and
    /// confirmed with `s` so only this session changes. Returns `false` if nothing could be sent.
    fn press_menu_option(&mut self, sid: SessionId, prompt: &crate::prompt_screen::ChoicePrompt, number: u8) -> bool {
        let Some(idx) = prompt.options.iter().position(|o| o.number == number) else {
            return false;
        };
        let Some(term) = self.manager.session(sid).and_then(|s| s.terminal()) else {
            return false;
        };
        if let (true, Some(selected)) = (prompt.session_only, prompt.selected) {
            let mut steps: VecDeque<Vec<u8>> = VecDeque::new();
            let key: &[u8] = if idx >= selected { b"\x1b[B" } else { b"\x1b[A" };
            for _ in 0..idx.abs_diff(selected) {
                steps.push_back(key.to_vec());
            }
            steps.push_back(b"s".to_vec());
            let next_at = self.activity_now();
            self.pending_submits.insert(sid, PendingSubmit::Keys { steps, next_at });
            return true;
        }
        term.write(vec![b'0' + number]);
        true
    }

    fn remote_decide(&mut self, ui_id: &str, decision: ade_remote::Decision) -> Result<(), ade_remote::RemoteError> {
        use ade_remote::{Decision, ErrorCode, RemoteError};
        let sid = SessionId::parse_ui_id(ui_id)
            .ok_or_else(|| RemoteError::new(ErrorCode::NotFound, "no such session"))?;
        let session = self
            .manager
            .session(sid)
            .filter(|s| s.info.tab_open && s.info.state == SessionState::Running)
            .ok_or_else(|| RemoteError::new(ErrorCode::BadRequest, "session is not running"))?;
        let terminal = session.terminal().ok_or_else(|| RemoteError::new(ErrorCode::BadRequest, "session is not running"))?;
        // A numbered menu on screen is answered with its real digits (the options differ between
        // prompts); only without one fall back to the classic y/a/n keys.
        let screen = live_screen(session);
        if let Some(prompt) = crate::prompt_screen::parse_choice_prompt(&screen) {
            let pick = match decision {
                Decision::Allow => prompt.options.first(),
                Decision::AllowAlways => prompt.options.iter().find(|o| {
                    let l = o.label.to_ascii_lowercase();
                    l.contains("don't ask again") || l.contains("always") || l.contains("allow all")
                }),
                Decision::Deny => prompt.options.iter().rev().find(|o| !o.other).or(prompt.options.last()),
            };
            let option = pick.ok_or_else(|| RemoteError::new(ErrorCode::BadRequest, "no such choice on screen"))?;
            terminal.write(vec![b'0' + option.number]);
            return Ok(());
        }
        let keys: &[u8] = match decision {
            Decision::Allow => b"y\r",
            Decision::AllowAlways => b"a\r",
            Decision::Deny => b"n\r",
        };
        terminal.write(keys.to_vec());
        Ok(())
    }
    /// Writes `bytes` to the terminal of `id`, if it has an open one.
    fn type_into(&self, id: SessionId, bytes: Vec<u8>) -> bool {
        let session = self.manager.session(id).filter(|s| s.info.tab_open);
        let Some(terminal) = session.and_then(|s| s.terminal()) else {
            return false;
        };
        #[cfg(test)]
        self.typed_log.borrow_mut().push((id, bytes.clone()));
        terminal.write(bytes);
        true
    }

    /// Types `text` as one paste, so that no line of it is sent on its own.
    fn paste_text(&self, id: SessionId, text: &str) -> bool {
        let Some(session) = self.manager.session(id) else {
            return false;
        };
        let bracketed = session.info.agent != ProcessAgent::Shell
            || session
                .terminal()
                .is_some_and(|t| t.term.lock().mode().contains(TermMode::BRACKETED_PASTE));
        let safe = sanitize_paste_text(text);
        let bytes = if bracketed {
            format!("\x1b[200~{safe}\x1b[201~").into_bytes()
        } else {
            safe.into_bytes()
        };
        self.type_into(id, bytes)
    }

    /// Whether the agent itself reports that it waits for the user.
    fn waits_for_approval(&self, ui_id: &str) -> bool {
        let mut sessions = self.ui.sessions.iter();
        sessions.any(|e| e.id == ui_id && e.status == SessionStatus::WaitingApproval)
    }

    /// Why nothing may be typed into `id` now.
    fn type_block(&self, id: SessionId) -> Option<TypeBlock> {
        let session = self.manager.session(id)?;
        let mode = *session.terminal()?.term.lock().mode();
        crate::type_guard::blocked(
            session.info.agent,
            &live_screen(session),
            mode.contains(TermMode::BRACKETED_PASTE),
            self.waits_for_approval(&id.as_ui_id()),
            false,
        )
    }

    /// Types `text` into the agent's input line and lets a separate Enter follow, or queues it while
    /// the agent cannot take it and returns why. `answering`: the text answers the open question.
    /// Gives the text back when there is no terminal to type into.
    fn deliver(
        &mut self,
        id: SessionId,
        text: String,
        answering: bool,
        now: Instant,
    ) -> Result<Option<TypeBlock>, String> {
        let why = if answering { None } else { self.type_block(id) };
        if let Some(why) = why {
            self.queue_submit(id, Some(text), why, now);
            return Ok(Some(why));
        }
        if !self.paste_text(id, &text) {
            return Err(text);
        }
        self.pending_submits.insert(
            id,
            PendingSubmit::WaitingForCr { send_cr_at: now + self.submit_cr_delay, hold: !answering },
        );
        Ok(None)
    }

    /// Ends "type the answer" once its question is gone, so that the next question does not get it.
    fn forget_closed_answers(&mut self, now: Instant) {
        if self.answering_other.is_empty() {
            return;
        }
        let mut answers = std::mem::take(&mut self.answering_other);
        answers.retain(|id, gone_since| {
            let open = self.type_block(*id) == Some(TypeBlock::Question);
            if gone_since.is_some_and(|t| now.saturating_duration_since(t) >= READY_SETTLE) {
                return false;
            }
            *gone_since = if open { None } else { gone_since.or(Some(now)) };
            true
        });
        self.answering_other = answers;
    }

    fn queue_submit(&mut self, id: SessionId, text: Option<String>, why: TypeBlock, now: Instant) {
        let next_check = now
            + match why {
                TypeBlock::Starting => MINISTUR_READY_WAIT_TIMEOUT,
                TypeBlock::Question | TypeBlock::UserDraft => QUESTION_RECHECK,
            };
        self.queued_submits
            .insert(id, QueuedSubmit { text, why, since: now, clear_since: None, next_check });
    }

    /// Puts an undelivered message back into the composer, in front of a newer draft.
    fn give_back(&mut self, id: SessionId, text: Option<String>) {
        let Some(text) = text.filter(|_| self.active_session == Some(id)) else {
            return;
        };
        if self.ministur_input.is_empty() {
            self.ministur_input = text;
        } else {
            self.ministur_input = format!("{text}\n{}", self.ministur_input);
        }
        self.ministur_cursor = self.ministur_input.len();
        self.ministur_selection_anchor = None;
    }

    /// Takes back the message that waits for `id`.
    fn cancel_queued(&mut self, id: SessionId) {
        let Some(queued) = self.queued_submits.remove(&id) else {
            return;
        };
        if queued.text.is_none() {
            self.ui.toast = Some(Toast {
                title: "Gönderilmedi".into(),
                body: Some("Mesaj ajanın giriş satırında duruyor; Code görünümünden silebilirsin.".into()),
                tone: ToastTone::Info,
            });
        }
        self.give_back(id, queued.text);
    }

    /// Looks at the waiting message of `id` again. Returns whether something changed.
    fn tick_queued(&mut self, id: SessionId, now: Instant) -> bool {
        if self.pending_submits.contains_key(&id) {
            return false;
        }
        let Some(queued) = self.queued_submits.get(&id).cloned() else {
            return false;
        };
        let warn = |title: &str, body: &str| {
            Some(Toast { title: title.into(), body: Some(body.into()), tone: ToastTone::Warning })
        };
        let running = self
            .manager
            .session(id)
            .is_some_and(|s| s.info.state == SessionState::Running && s.terminal().is_some());
        if !running {
            self.queued_submits.remove(&id);
            self.give_back(id, queued.text);
            self.ui.toast = warn(
                "Mesaj gönderilemedi",
                "Oturum hazır olmadan kapandı; mesajınız giriş kutusunda korundu.",
            );
            return true;
        }
        let why = self.type_block(id);
        if why.is_none() {
            let clear_since = queued.clear_since.unwrap_or(now);
            if now < clear_since + READY_SETTLE {
                if let Some(entry) = self.queued_submits.get_mut(&id) {
                    entry.clear_since = Some(clear_since);
                    entry.next_check = clear_since + READY_SETTLE;
                }
                return false;
            }
            self.queued_submits.remove(&id);
            // The question is over, whether it got a typed answer or not.
            self.answering_other.remove(&id);
            match queued.text {
                Some(text) => {
                    if let Err(text) = self.deliver(id, text, false, now) {
                        self.give_back(id, Some(text));
                    }
                }
                None => {
                    self.type_into(id, vec![b'\r']);
                }
            }
            return true;
        }
        if let Some(why) = why.filter(|why| *why != queued.why) {
            self.queue_submit(id, queued.text, why, now);
            return true;
        }
        if queued.why == TypeBlock::Starting
            && now.saturating_duration_since(queued.since) >= MINISTUR_READY_WAIT_TIMEOUT
        {
            self.queued_submits.remove(&id);
            self.give_back(id, queued.text);
            self.ui.toast = warn(
                "Oturum hazır değil",
                "Mesaj zamanında iletilemedi ve giriş kutusunda korundu. Code görünümünü kontrol edin.",
            );
            return true;
        }
        if let Some(entry) = self.queued_submits.get_mut(&id) {
            entry.clear_since = None;
            entry.next_check = match entry.why {
                TypeBlock::Starting => entry.since + MINISTUR_READY_WAIT_TIMEOUT,
                TypeBlock::Question | TypeBlock::UserDraft => now + QUESTION_RECHECK,
            };
        }
        false
    }

    /// Stage a Ministür message for reliable delivery:
    /// 1. If the session is dead/unavailable, preserve `ministur_input` and show a warning toast.
    /// 2. If the agent is still booting or asks something, queue the message and say so until it can
    ///    take it (or restore the draft when it never gets ready).
    /// 3. Once ready, send the message body wrapped in bracketed paste (`ESC[200~…ESC[201~`),
    ///    then send `\r` in a SEPARATE write after `submit_cr_delay` (default 75 ms).
    pub fn submit_ministur_input(&mut self) -> DamageKind {
        if self.ministur_input.trim().is_empty() && self.ministur_attachments.is_empty() {
            return DamageKind::None;
        }
        let Some(id) = self.active_session else {
            self.ui.toast = Some(Toast {
                title: "Mesaj gönderilemedi".into(),
                body: Some("Aktif oturum bulunamadı; mesajınız kutuda korundu.".into()),
                tone: ToastTone::Warning,
            });
            return DamageKind::Chrome;
        };
        let Some(session) = self.manager.session(id) else {
            self.ui.toast = Some(Toast {
                title: "Mesaj gönderilemedi".into(),
                body: Some("Aktif oturum bulunamadı; mesajınız kutuda korundu.".into()),
                tone: ToastTone::Warning,
            });
            return DamageKind::Chrome;
        };
        if !session.info.tab_open
            || session.info.state != SessionState::Running
            || session.terminal().is_none()
        {
            self.ui.toast = Some(Toast {
                title: "Mesaj gönderilemedi".into(),
                body: Some("Oturum şu an çalışmıyor; mesajınız giriş kutusunda korundu.".into()),
                tone: ToastTone::Warning,
            });
            return DamageKind::Chrome;
        }

        // A previous message is still being delivered (waiting for the TUI or for the delayed
        // Enter): never overwrite it. The new draft stays in the input box.
        let now = self.activity_now();
        let agent = session.info.agent;
        self.forget_closed_answers(now);
        let answering = self.answering_other.contains_key(&id);
        if self.pending_submits.contains_key(&id)
            || (self.queued_submits.contains_key(&id) && !answering)
        {
            self.ui.toast = Some(Toast {
                title: "Önceki mesaj gönderiliyor".into(),
                body: Some("Bir an bekle, sonra tekrar Enter'a bas; mesajın kutuda duruyor.".into()),
                tone: ToastTone::Warning,
            });
            return DamageKind::Chrome;
        }

        let typed = std::mem::take(&mut self.ministur_input);
        self.ministur_cursor = 0;
        self.ministur_selection_anchor = None;
        self.ministur_undo.clear();
        let attachments = std::mem::take(&mut self.ministur_attachments);
        let mut parts: Vec<String> = attachments
            .iter()
            .map(|a| crate::clipboard::format_path_for_agent(agent, std::path::Path::new(&a.path)))
            .collect();
        if !typed.trim().is_empty() {
            parts.push(typed.clone());
        }
        let payload = parts.join(" ");
        self.answering_other.remove(&id);
        match self.deliver(id, payload, answering, now) {
            Ok(Some(TypeBlock::Question)) => {
                self.ui.toast = Some(Toast {
                    title: "Ajan bir soru soruyor".into(),
                    body: Some("Soruyu yanıtlayınca mesajın gönderilecek.".into()),
                    tone: ToastTone::Info,
                });
            }
            Ok(_) => {}
            Err(_) => {
                self.ministur_input = typed;
                self.ministur_cursor = self.ministur_input.len();
                self.ministur_selection_anchor = None;
                self.ministur_attachments = attachments;
                self.ui.toast = Some(Toast {
                    title: "Mesaj gönderilemedi".into(),
                    body: Some("Terminal yazma kanalı hazır değil; mesaj korundu.".into()),
                    tone: ToastTone::Warning,
                });
            }
        }
        self.sync_ui();
        DamageKind::Chrome
    }

    /// Advance any queued Ministür / paste+CR submissions (sending delayed `\r` or flushing queued
    /// first messages once the TUI becomes ready, or restoring drafts on failure/timeout).
    pub fn tick_ministur_submit_if_due(&mut self, now: Instant) -> bool {
        if self.pending_submits.is_empty() && self.queued_submits.is_empty() {
            return false;
        }
        let ids: Vec<SessionId> = self.pending_submits.keys().copied().collect();
        let mut changed = false;
        for id in ids {
            let Some(state) = self.pending_submits.get(&id).cloned() else {
                continue;
            };
            match state {
                PendingSubmit::WaitingForCr { send_cr_at, hold } => {
                    if now >= send_cr_at {
                        self.pending_submits.remove(&id);
                        if hold && self.type_block(id) == Some(TypeBlock::Question) {
                            // It opened after the paste: this Enter would answer it.
                            self.queue_submit(id, None, TypeBlock::Question, now);
                            changed = true;
                        } else {
                            changed |= self.type_into(id, vec![b'\r']);
                        }
                    }
                }
                PendingSubmit::Keys { mut steps, next_at } => {
                    if now >= next_at {
                        if let Some(step) = steps.pop_front()
                            && self.type_into(id, step)
                        {
                            changed = true;
                        } else {
                            steps.clear();
                        }
                        if steps.is_empty() {
                            self.pending_submits.remove(&id);
                        } else {
                            self.pending_submits
                                .insert(id, PendingSubmit::Keys { steps, next_at: now + Duration::from_millis(70) });
                        }
                    }
                }
                PendingSubmit::TypeAnswer { text, type_at } => {
                    if now >= type_at {
                        self.pending_submits.remove(&id);
                        changed |= self.deliver(id, text, true, now).is_ok();
                    }
                }
            }
        }
        let waiting: Vec<SessionId> = self.queued_submits.keys().copied().collect();
        for id in waiting {
            changed |= self.tick_queued(id, now);
        }
        if changed {
            self.sync_ui();
        }
        changed
    }

    pub fn paste_into_active(&mut self, text: &str) -> bool {
        let Some(id) = self.active_session else {
            return false;
        };
        let Some(session) = self.manager.session(id) else {
            return false;
        };
        if !session.info.tab_open {
            return false;
        }
        let _ = self.scroll_active_to_bottom();
        let Some(session) = self.manager.session(id) else {
            return false;
        };
        let Some(terminal) = session.terminal() else {
            return false;
        };
        let now = self.activity_now();
        self.last_paste_at.insert(id, now);
        let is_agent = matches!(
            session.info.agent,
            ProcessAgent::Claude | ProcessAgent::Codex | ProcessAgent::Agy
        );
        let bracketed = terminal
            .term
            .lock()
            .mode()
            .contains(TermMode::BRACKETED_PASTE);

        // Security: a paste must NEVER submit by itself. Pasted text (even with a trailing
        // newline) stays inside the bracketed-paste envelope and only the user's own Enter
        // key press submits it. Control sequences in the pasted text are neutralised so the
        // clipboard cannot close the envelope early (`ESC[201~`) and inject keystrokes.
        let _ = is_agent;
        let safe = sanitize_paste_text(text);
        let bytes = if bracketed {
            format!("\x1b[200~{safe}\x1b[201~").into_bytes()
        } else {
            safe.into_bytes()
        };
        terminal.write(bytes.clone());
        self.note_typed_keys(id, &bytes);
        true
    }

    pub fn active_view_dims(&self) -> (u16, u16) {
        self.active_session
            .and_then(|id| self.views.get(&id))
            .map(|v| (v.cols, v.rows))
            .unwrap_or((self.default_cols, self.default_rows))
    }

    pub fn ensure_active_size(&mut self, wanted_cols: u16, wanted_rows: u16) {
        let (cols, rows) = ade_term::clamp_grid_size(wanted_cols, wanted_rows);
        self.default_cols = cols;
        self.default_rows = rows;
        let Some(id) = self.active_session else {
            return;
        };
        if let Some(view) = self.views.get_mut(&id)
            && (view.cols != cols || view.rows != rows)
        {
            view.cols = cols;
            view.rows = rows;
            if let Some(terminal) = self
                .manager
                .session(view.session_id)
                .and_then(|s| s.terminal())
            {
                terminal.resize(cols, rows);
            }
            self.enforce_scroll_pin_for_session(id);
        }
    }

    pub fn clear_all_hashes(&mut self) {
        for view in self.views.values_mut() {
            view.hashes.clear();
        }
    }

    pub fn sync_ui(&mut self) -> bool {
        if self.remote.is_some() {
            self.sync_remote_prompt(crate::remote::now_ms());
        }
        self.ui.features = self.build_features();
        if self.ui.remote_panel.is_some() {
            self.ui.remote_panel = Some(self.build_remote_panel());
        }
        let closed_metadata: Vec<_> = self
            .manager
            .sessions()
            .iter()
            .filter(|session| !session.info.tab_open)
            .map(|session| {
                (
                    session.info.agent,
                    session.info.cwd.clone(),
                    session.info.title.clone(),
                    self.manager.resume_id(session.info.id).map(str::to_owned),
                )
            })
            .collect();
        for (agent, cwd, title, resume_id) in closed_metadata {
            self.remember_recent(agent, &cwd, &title, resume_id);
        }
        self.manager.set_active_visibility(self.active_session);
        let (now_epoch, tz_offset_secs) = self.usage_clock();
        #[derive(PartialEq, Eq)]
        struct SessionRenderKey {
            id: String,
            status: SessionStatus,
            ram_bytes: Option<u64>,
            unread: bool,
            context_pct: Option<u8>,
            context_stale: bool,
        }
        let snapshot_rows = |sessions: &[SessionEntry]| -> Vec<SessionRenderKey> {
            sessions
                .iter()
                .map(|e| SessionRenderKey {
                    id: e.id.clone(),
                    status: e.status,
                    ram_bytes: e.ram_bytes,
                    unread: e.unread,
                    context_pct: e.context_pct(),
                    context_stale: e.context_stale,
                })
                .collect()
        };
        let before = snapshot_rows(&self.ui.sessions);
        let before_tabs = self.ui.open_tabs.clone();
        let before_active = self.ui.active_session.clone();
        let before_quota = self.ui.quota.clone();
        let before_popover = self.ui.agy_popover.clone();
        let before_banner = self.ui.banner.as_ref().map(|b| {
            (
                b.tone,
                b.message.clone(),
                b.primary_btn.clone(),
                b.secondary_btn.clone(),
                b.right_tag.clone(),
            )
        });
        let before_mcp_count = self.ui.active_mcp_count;
        let before_mcp_badge = self.ui.active_mcp_badge.clone();
        let before_ram_threshold = self.ui.ram_warning_threshold_bytes;
        let before_view_mode = self.ui.view_mode;

        let query = self.ui.search_text.to_lowercase();
        let mut entries = Vec::with_capacity(self.manager.sessions().len());
        let mut open_tabs = Vec::new();
        for s in self.manager.sessions() {
            let ui_id = s.info.id.as_ui_id();
            if s.info.tab_open {
                open_tabs.push(ui_id.clone());
            }
            let project = s
                .info
                .cwd
                .file_name()
                .unwrap_or(s.info.cwd.as_os_str())
                .to_string_lossy()
                .into_owned();
            let folder_str = s.info.cwd.to_string_lossy().into_owned();
            let matches_query = query.is_empty()
                || s.info.title.to_lowercase().contains(&query)
                || folder_str.to_lowercase().contains(&query)
                || self.transcript_mentions(s.info.id, &query);
            if !matches_query {
                continue;
            }
            let mut entry = SessionEntry::new(
                ui_id.clone(),
                to_ui_agent(s.info.agent),
                s.info.title.clone(),
                project,
            );
            entry.folder_path = Some(folder_str);
            entry.status = to_ui_status(&s.info.state);
            entry.unread = s.info.unread;
            entry.ram_bytes = s.info.ram_bytes;
            // Another agent started from inside this session (e.g. Claude running `agy`).
            entry.children = s
                .delegates()
                .iter()
                .filter_map(|kind| delegate_child_row(kind))
                .collect();
            if let Some(agents) = self.claude_subagents.get(&s.info.id) {
                entry
                    .children
                    .extend(agents.iter().take(4).map(subagent_child_row));
            }

            match s.info.agent {
                ProcessAgent::Claude => {
                    if let Some(su) = self.usage.claude_sessions.get(&ui_id) {
                        entry.context_remaining =
                            su.context_remaining_pct.map(|p| f32::from(p) / 100.0);
                        entry.context_stale = su.is_stale(now_epoch, CLAUDE_STALE_SECS);
                    }
                    if matches!(
                        s.info.state,
                        SessionState::Running | SessionState::ClosedTab
                    ) && let Some(pid) = s.root_pid()
                        && let Some(cs) = self.usage.claude_pid_status.get(&pid)
                    {
                        match cs.status {
                            ClaudeRuntimeStatus::Waiting => {
                                entry.status = SessionStatus::WaitingApproval;
                            }
                            ClaudeRuntimeStatus::Idle if s.info.state == SessionState::Running => {
                                entry.status = SessionStatus::Idle;
                            }
                            ClaudeRuntimeStatus::Busy if s.info.state == SessionState::Running => {
                                entry.status = SessionStatus::Running;
                            }
                            _ => {}
                        }
                    }
                }
                ProcessAgent::Codex => {
                    if matches!(
                        s.info.state,
                        SessionState::Running | SessionState::ClosedTab
                    ) && let Some(codex) = &self.usage.codex
                    {
                        entry.context_remaining =
                            codex.context_remaining_pct.map(|p| f32::from(p) / 100.0);
                        entry.context_stale = codex.is_stale(now_epoch, CODEX_STALE_SECS);
                    }
                }
                ProcessAgent::Agy | ProcessAgent::Shell => {
                    // Phase 4b: agy SQLite/protobuf is not read (zero extra deps) -> Unknown ring.
                    entry.context_remaining = None;
                    entry.context_stale = false;
                }
            }

            entries.push(entry);
        }

        self.open_tab_order = self
            .manager
            .sessions()
            .iter()
            .filter(|s| s.info.tab_open)
            .map(|s| s.info.id)
            .collect();

        // Claude (and any exited session) finished its work: Running -> Idle / Finished.
        let sound_now = self.activity_now();
        let mut finished_now = false;
        let mut finished_unseen: Vec<String> = Vec::new();
        let active_ui_id = self.active_session.map(SessionId::as_ui_id);
        let mut next_status: HashMap<String, SessionStatus> = HashMap::with_capacity(entries.len());
        for e in &entries {
            if let Some(prev) = self.prev_session_status.get(&e.id)
                && *prev == SessionStatus::Running
                && matches!(e.status, SessionStatus::Idle | SessionStatus::Finished)
                && e.agent != AgentKind::Shell
            {
                finished_now = true;
                if active_ui_id.as_deref() != Some(e.id.as_str()) {
                    finished_unseen.push(e.id.clone());
                }
            }
            if e.agent != AgentKind::Shell {
                next_status.insert(e.id.clone(), e.status);
            }
        }
        // Remote management: tell paired phones what changed (ids and kinds only, no content).
        if self.remote.is_some() {
            let mut remote_events: Vec<(ade_remote::EventKind, String)> = Vec::new();
            for e in entries.iter().filter(|e| e.agent != AgentKind::Shell) {
                let Some(prev) = self.prev_session_status.get(&e.id) else {
                    continue;
                };
                if *prev == SessionStatus::Running
                    && matches!(e.status, SessionStatus::Idle | SessionStatus::Finished)
                {
                    remote_events.push((ade_remote::EventKind::SessionFinished, e.id.clone()));
                }
                if *prev != SessionStatus::WaitingApproval
                    && e.status == SessionStatus::WaitingApproval
                {
                    remote_events.push((ade_remote::EventKind::ApprovalNeeded, e.id.clone()));
                }
                if !matches!(*prev, SessionStatus::Error(_))
                    && matches!(e.status, SessionStatus::Error(_))
                {
                    remote_events.push((ade_remote::EventKind::SessionError, e.id.clone()));
                }
            }
            if let Some(hub) = &mut self.remote {
                for (kind, id) in remote_events {
                    hub.publish(kind, &id);
                }
            }
        }
        // A session that went quiet while another one is in front stays highlighted in the
        // sidebar until it is opened.
        for id in &finished_unseen {
            if let Some(sid) = SessionId::parse_ui_id(id) {
                self.manager.mark_unread(sid);
            }
            if let Some(entry) = entries.iter_mut().find(|e| &e.id == id) {
                entry.unread = true;
            }
        }
        self.claude_busy = entries
            .iter()
            .any(|e| e.agent == AgentKind::Claude && e.status == SessionStatus::Running);
        self.prev_session_status = next_status;
        if finished_now {
            self.request_finish_sound(sound_now);
        }
        self.ui.sessions = entries;
        self.tab_order.retain(|id| open_tabs.contains(id));
        for (i, id) in open_tabs.iter().enumerate() {
            if self.tab_order.contains(id) {
                continue;
            }
            // A tab that (re)appears goes just before the next tab the session list knows,
            // so a restarted or reopened session keeps its place; brand-new ones land last.
            let next = open_tabs[i + 1..]
                .iter()
                .find_map(|later| self.tab_order.iter().position(|t| t == later));
            match next {
                Some(at) => self.tab_order.insert(at, id.clone()),
                None => self.tab_order.push(id.clone()),
            }
        }
        self.ui.open_tabs = self.tab_order.clone();
        self.ui.active_session = self.active_session.map(SessionId::as_ui_id);
        self.ui.view_mode = to_ui_view_mode(self.settings.view_mode);
        self.ui.color_theme = to_ui_color_theme(self.settings.theme);
        self.ui.quota_display_mode = to_ui_quota_display_mode(self.settings.quota_display_mode);
        self.ui.window_button_hover = self.window_hover;
        self.ui.ram_warning_threshold_bytes = self.settings.ram_threshold_bytes();
        let now_instant = Instant::now();
        self.ui.active_mcp_count = self
            .active_session
            .and_then(|id| self.manager.session(id))
            .filter(|s| s.info.agent == ProcessAgent::Claude)
            .map(|s| s.selected_mcps().len());
        let active_mcp_eval = self
            .active_session
            .and_then(|id| self.evaluate_session_mcp_status(id, now_instant));
        self.ui.active_mcp_badge = active_mcp_eval.as_ref().map(|(b, _)| b.clone());
        // Refresh per-server status dots in open MCP panel while preserving user checkbox edits
        if let Some(panel_id) = self.mcp_panel_session
            && self.ui.mcp_panel.is_some()
        {
            let applied: Vec<String> = self
                .manager
                .session(panel_id)
                .map(|s| s.selected_mcps().to_vec())
                .unwrap_or_default();
            let status_map = if Some(panel_id) == self.active_session {
                active_mcp_eval.map(|(_, m)| m).unwrap_or_default()
            } else {
                self.evaluate_session_mcp_status(panel_id, now_instant)
                    .map(|(_, m)| m)
                    .unwrap_or_default()
            };
            if let Some(panel) = self.ui.mcp_panel.as_mut() {
                for srv in &mut panel.servers {
                    if !srv.enabled {
                        srv.status = McpServerStatus::NotSelected;
                    } else if !applied.iter().any(|a| a == &srv.name) {
                        srv.status = McpServerStatus::PendingApply;
                    } else {
                        srv.status = status_map
                            .get(&srv.name)
                            .copied()
                            .unwrap_or(McpServerStatus::Starting);
                    }
                }
            }
        }
        self.ui.banner = self.resolve_active_ram_banner();
        self.update_banner_shown = false;
        if self.ui.banner.is_none()
            && !self.update_dismissed
            && let Some(offer) = &self.update_offer
        {
            let (message, primary) = match self.update_phase {
                UpdatePhase::Downloading => ("Güncelleme indiriliyor…".to_owned(), None),
                UpdatePhase::Staged => ("Güncelleme hazır: Miny kapanınca kurulacak.".to_owned(), None),
                UpdatePhase::Idle if self.update_installable => (
                    format!(
                        "Miny {} hazır. Güncellersen Miny kapanıp yeniden açılır, oturumların geri yüklenir.",
                        offer.version
                    ),
                    Some("Şimdi güncelle".to_owned()),
                ),
                UpdatePhase::Idle => (
                    format!("Miny {} yayınlandı.", offer.version),
                    Some("Sürümü aç".to_owned()),
                ),
            };
            self.ui.banner = Some(Banner {
                tone: BannerTone::Info,
                icon: "info".into(),
                message,
                primary_btn: primary,
                secondary_btn: Some("Sonra".into()),
                right_tag: Some(format!("v{} → v{}", crate::updater::current_version(), offer.version)),
            });
            self.update_banner_shown = true;
        }
        self.refresh_open_settings_panel();

        let before_claude_popover = self.ui.claude_popover.clone();
        let before_codex_popover = self.ui.codex_popover.clone();
        let next_popover = if self.agy_popover_open {
            usage_to_agy_popover(self.usage.agy.as_ref(), now_epoch)
        } else {
            None
        };
        if next_popover.is_none() {
            self.agy_popover_open = false;
        }
        let next_claude_popover = if self.claude_popover_open {
            usage_to_claude_popover(
                self.usage.claude_quota.as_ref(),
                now_epoch,
                self.claude_from_cache,
            )
        } else {
            None
        };
        if next_claude_popover.is_none() {
            self.claude_popover_open = false;
        }
        let next_codex_popover = if self.codex_popover_open {
            usage_to_codex_popover(self.usage.codex.as_ref(), now_epoch)
        } else {
            None
        };
        if next_codex_popover.is_none() {
            self.codex_popover_open = false;
        }
        self.ui.quota = usage_to_ui_quota_full(
            &self.usage,
            now_epoch,
            tz_offset_secs,
            self.agy_popover_open,
            self.claude_popover_open,
            self.codex_popover_open,
            self.claude_from_cache,
            self.agy_from_cache,
            self.claude_error_hint,
            self.agy_error_hint,
        );
        self.ui.agy_popover = next_popover;
        self.ui.claude_popover = next_claude_popover;
        self.ui.codex_popover = next_codex_popover;

        if self.settings.view_mode != PersistedViewMode::Ministur && !self.transcript_slots.is_empty() {
            self.transcript_slots.clear();
        }
        self.refresh_tui_overlay();
        self.ui.content = if self.active_session.is_none() {
            MainContent::Welcome {
                sessions: self
                    .recent_sessions
                    .iter()
                    .take(8)
                    .map(|s| {
                        let age_secs = (now_epoch_secs().max(0) as u64).saturating_sub(s.closed_at);
                        let age = if age_secs < 3600 {
                            format!("{} dk önce", (age_secs / 60).max(1))
                        } else if age_secs < 86_400 {
                            format!("{} saat önce", age_secs / 3600)
                        } else {
                            format!("{} gün önce", age_secs / 86_400)
                        };
                        WelcomeSession {
                            agent: to_ui_agent(from_persisted_agent(s.agent)),
                            title: s.title.clone(),
                            folder: s.cwd.clone(),
                            age,
                        }
                    })
                    .collect(),
                unexpected_close: self.unexpected_shutdown,
            }
        } else if self.settings.view_mode == PersistedViewMode::Ministur && !self.tui_overlay {
            match self.active_session.and_then(|id| self.manager.session(id)) {
                Some(session)
                    if matches!(
                        session.info.agent,
                        ProcessAgent::Claude | ProcessAgent::Codex | ProcessAgent::Agy
                    ) =>
                {
                    let sid = session.info.id;
                    let is_alive = session.info.state == SessionState::Running;
                    let root_pid = session.root_pid();
                    let agent_kind = session.info.agent;
                    let session_folder = session.info.cwd.to_string_lossy().into_owned();
                    let expanded = self
                        .ministur_expanded_tools
                        .get(&sid)
                        .cloned()
                        .unwrap_or_default();
                    let source = crate::ministur_parse::TerminalGridSource { session };
                    let snap = crate::ministur_parse::MinisturSource::read_snapshot(&source);
                    let mut parsed = crate::ministur_parse::parse_for_agent(
                        snap.agent,
                        &snap.raw_text,
                        &expanded,
                    );
                    let claude_status = if agent_kind == ProcessAgent::Claude {
                        root_pid
                            .and_then(|pid| self.usage.claude_pid_status.get(&pid))
                            .map(|cs| cs.status)
                    } else {
                        None
                    };
                    let now_act = self.activity_now();
                    let live_working = self.evaluate_ministur_liveness(
                        sid,
                        &snap.raw_text,
                        &parsed,
                        is_alive,
                        claude_status,
                        now_act,
                    );
                    crate::ministur_parse::reconcile_activity(&mut parsed, live_working);
                    if agent_kind == ProcessAgent::Claude
                        && let Some(mut transcript_blocks) =
                            self.transcript_blocks_for(sid, root_pid, &expanded)
                    {
                        // Keep the live Thinking / approval blocks the terminal still shows at the end.
                        let mut live_tail: Vec<MinisturBlock> = Vec::new();
                        for b in parsed.data.blocks.iter().rev() {
                            match b {
                                MinisturBlock::Thinking(_) | MinisturBlock::ApprovalCard { .. } => {
                                    live_tail.push(b.clone());
                                }
                                _ => break,
                            }
                        }
                        live_tail.reverse();
                        if live_working {
                            // The turn is still running: its token footer is shown live instead.
                            if matches!(
                                transcript_blocks.last(),
                                Some(MinisturBlock::Paragraph(sp))
                                    if sp.len() == 1
                                        && sp[0].kind == SpanKind::Dim
                                        && sp[0].text.starts_with("↓ ")
                            ) {
                                transcript_blocks.pop();
                            }
                        }
                        transcript_blocks.extend(live_tail);
                        parsed.data.blocks = transcript_blocks;
                        parsed.has_real_messages = true;
                    }
                    // Live "working" row (verb · elapsed · tokens), the finished-turn summary and the
                    // permission-mode chip, taken from what Claude itself shows.
                    if agent_kind == ProcessAgent::Claude {
                        let screen = crate::claude_screen::analyze(&snap.raw_text);
                        if live_working {
                            // Claude's own verb ("Bamboozling… · 12 sn · ↓ 3 token"); when a frame
                            // has no spinner line, keep the last one instead of a generic label.
                            let label = match &screen.working {
                                Some(w) => {
                                    let l = w.label();
                                    if let Some(entry) = self.session_activity.get_mut(&sid) {
                                        entry.last_working_label = Some(l.clone());
                                    }
                                    Some(l)
                                }
                                None => self
                                    .session_activity
                                    .get(&sid)
                                    .and_then(|e| e.last_working_label.clone()),
                            };
                            if let Some(label) = label {
                                while matches!(
                                    parsed.data.blocks.last(),
                                    Some(MinisturBlock::Thinking(_))
                                ) {
                                    parsed.data.blocks.pop();
                                }
                                parsed.data.blocks.push(MinisturBlock::Thinking(label));
                            }
                        } else if let Some(done) = &screen.finished
                            && !parsed.data.blocks.is_empty()
                        {
                            parsed.data.blocks.push(MinisturBlock::Paragraph(vec![StyledSpan {
                                text: format!("✻ {done}"),
                                kind: SpanKind::Dim,
                            }]));
                        }
                        if let Some(mode) = &screen.mode {
                            parsed.data.chips = vec![(mode_chip_label(mode), false)];
                        }
                    }
                    let has_real_messages = parsed.has_real_messages;
                    let parsed_model = parsed.parsed_model.clone();
                    let mut data = parsed.data;
                    // A numbered menu on screen (question, plan, permission) becomes a card with one
                    // button per option; it replaces the generic approval card and the working row.
                    if let Some(prompt) = crate::prompt_screen::parse_choice_prompt(&snap.raw_text) {
                        data.blocks.retain(|b| {
                            !matches!(b, MinisturBlock::ApprovalCard { .. } | MinisturBlock::Thinking(_))
                        });
                        data.blocks.push(MinisturBlock::ChoiceCard {
                            header: prompt.header.clone().unwrap_or_default(),
                            question: prompt.question.clone(),
                            options: prompt
                                .options
                                .iter()
                                .map(|o| ade_ui::sample::ChoiceCardOption {
                                    label: o.label.clone(),
                                    description: o.description.clone(),
                                    other: o.other,
                                })
                                .collect(),
                        });
                        data.mascot_mood = MascotMood::WaitingApproval;
                    }
                    if !has_real_messages && data.blocks.is_empty() {
                        data.empty_state = Some(ade_ui::sample::MinisturEmptyState {
                            agent: to_ui_agent(agent_kind),
                            agent_label: agent_kind.label().to_owned(),
                            model: parsed_model,
                            folder: (!session_folder.is_empty()).then_some(session_folder),
                        });
                    }
                    if !self.ministur_input.is_empty() {
                        data.composer_text = Some(self.ministur_input.clone());
                        data.composer_cursor = Some(self.ministur_cursor.min(self.ministur_input.len()));
                        data.composer_selection = self.ministur_selection_range();
                    }
                    data.zoom = self.settings.terminal_font_scale();
                    if let Some(label) = crate::model_info::model_effort_label(agent_kind, &snap.raw_text) {
                        self.session_model_labels.insert(sid, label);
                    }
                    data.model_label = self.session_model_labels.get(&sid).cloned();
                    // One-click answers while the agent waits for the user: only on an idle turn
                    // with an empty composer, never next to a menu, approval or running work.
                    let busy = data.blocks.iter().any(|b| {
                        matches!(
                            b,
                            MinisturBlock::ChoiceCard { .. }
                                | MinisturBlock::ApprovalCard { .. }
                                | MinisturBlock::Thinking(_)
                        )
                    });
                    if has_real_messages && !busy && self.ministur_input.is_empty() {
                        data.quick_replies = QUICK_REPLIES.iter().map(|s| (*s).to_owned()).collect();
                    }
                    data.attachments = self.ministur_attachments.clone();
                    if let Some(queued) = self.queued_submits.get(&sid) {
                        let note = match queued.why {
                            TypeBlock::Starting => "Oturum hazır değil, bekleniyor…",
                            TypeBlock::Question | TypeBlock::UserDraft => {
                                "Ajan bir soru soruyor, yanıtlayınca gönderilecek"
                            }
                        };
                        data.notices.push(note.into());
                        data.placeholder = note.into();
                        data.quick_replies = vec![CANCEL_QUEUED_LABEL.into()];
                        data.cancel_queued = true;
                    }
                    let (_stream_rect, metrics) = compute_ministur_scroll_metrics_approx(
                        self.last_content_rect,
                        &data,
                        None,
                    );
                    let max_scroll = metrics.max_offset();
                    let cur_offset = self.ministur_scroll.get(&sid).copied().unwrap_or(0.0);
                    let anchored_offset = if let Some(prev_total) =
                        self.ministur_last_total_h.insert(sid, metrics.total)
                    {
                        let delta_h = metrics.total - prev_total;
                        if cur_offset > 1.0 && delta_h.abs() > 0.5 {
                            // User is scrolled up reading older messages: preserve exact top-anchored
                            // reading position without jumping when new blocks arrive below!
                            let shifted = (cur_offset + delta_h).clamp(0.0, max_scroll);
                            if let Some(sp) = self.ministur_scroll_spring.get_mut(&sid) {
                                sp.value = (sp.value + delta_h).clamp(0.0, max_scroll);
                                sp.target = (sp.target + delta_h).clamp(0.0, max_scroll);
                            }
                            shifted
                        } else {
                            cur_offset.clamp(0.0, max_scroll)
                        }
                    } else {
                        cur_offset.clamp(0.0, max_scroll)
                    };
                    self.ministur_scroll.insert(sid, anchored_offset);
                    if let Some(sp) = self.ministur_scroll_spring.get_mut(&sid) {
                        sp.value = sp.value.clamp(0.0, max_scroll);
                        sp.target = sp.target.clamp(0.0, max_scroll);
                    }
                    data.scroll_offset = anchored_offset;
                    if self.settings.ministur_mascots {
                        data.mascot_agent =
                            crate::ministur_parse::mascot_agent_for(agent_kind);
                        let ui_status = self
                            .ui
                            .active_entry()
                            .map(|e| e.status)
                            .unwrap_or(SessionStatus::Running);
                        data.mascot_mood = match ui_status {
                            SessionStatus::WaitingApproval => MascotMood::WaitingApproval,
                            SessionStatus::Error(_) | SessionStatus::NotFound => MascotMood::Error,
                            SessionStatus::Finished | SessionStatus::ExitedUnknown => {
                                MascotMood::Finished
                            }
                            _ => parsed.inferred_mood,
                        };
                    }
                    MainContent::Ministur(data)
                }
                Some(_) => {
                    self.settings.view_mode = PersistedViewMode::Code;
                    self.ui.view_mode = ViewMode::Code;
                    self.mark_state_dirty();
                    self.ui.toast = Some(Toast {
                        title: "Ministür yalnızca ajan oturumlarında kullanılabilir".into(),
                        body: Some("Kabuk oturumunda Code görünümü açık kaldı.".into()),
                        tone: ToastTone::Info,
                    });
                    MainContent::ExternalTerminal { input_bar: None }
                }
                None => MainContent::ExternalTerminal { input_bar: None },
            }
        } else {
            MainContent::ExternalTerminal { input_bar: None }
        };

        if matches!(
            self.ui.content,
            MainContent::ExternalTerminal { .. }
        ) {
            if let Some(view) = self.active_session.and_then(|id| self.views.get(&id)) {
                self.ui.terminal_scroll_offset = view.scroll;
                self.ui.terminal_scroll_history = view.history_size;
                self.ui.terminal_scroll_visible = view.visible_lines;
            } else {
                self.ui.terminal_scroll_offset = 0;
                self.ui.terminal_scroll_history = 0;
                self.ui.terminal_scroll_visible = 0;
            }
        } else {
            self.ui.terminal_scroll_offset = 0;
            self.ui.terminal_scroll_history = 0;
            self.ui.terminal_scroll_visible = 0;
        };

        self.motion.sync_targets(&self.ui);
        self.motion.apply_to_ui(&mut self.ui);
        self.ui.motion.mascot_phase = self.mascot_phase;
        self.ui.motion.mascot_pose = self.mascot_walker.pose();

        let after = snapshot_rows(&self.ui.sessions);
        let after_banner = self.ui.banner.as_ref().map(|b| {
            (
                b.tone,
                b.message.clone(),
                b.primary_btn.clone(),
                b.secondary_btn.clone(),
                b.right_tag.clone(),
            )
        });
        before != after
            || before_tabs != self.ui.open_tabs
            || before_active != self.ui.active_session
            || before_banner != after_banner
            || before_mcp_count != self.ui.active_mcp_count
            || before_mcp_badge != self.ui.active_mcp_badge
            || before_ram_threshold != self.ui.ram_warning_threshold_bytes
            || before_view_mode != self.ui.view_mode
            || !quota_states_equal(&before_quota, &self.ui.quota)
            || !agy_popover_equal(before_popover.as_deref(), self.ui.agy_popover.as_deref())
            || !agy_popover_equal(
                before_claude_popover.as_deref(),
                self.ui.claude_popover.as_deref(),
            )
            || !agy_popover_equal(
                before_codex_popover.as_deref(),
                self.ui.codex_popover.as_deref(),
            )
    }

    pub fn reduce(&mut self, event: AppEvent) -> Effects {
        let effects = self.reduce_inner(event);
        self.motion.sync_targets(&self.ui);
        self.motion.apply_to_ui(&mut self.ui);
        self.window_hover = self.ui.window_button_hover;
        effects
    }

    /// Reset the per-batch drag-and-drop deduplication flag after the event loop finishes a burst.
    pub fn finish_drop_batch(&mut self) {
        self.drop_batch_consumed = false;
    }

    /// Re-evaluate live folder path validation for the Picker field (no directories are ever created).
    pub fn refresh_picker_validation(&mut self) {
        let check = validate_folder_path(&self.ui.picker.folder_text);
        match check {
            FolderCheck::Valid(_) => {
                self.ui.picker.folder_validation = FolderValidation::Valid;
                self.ui.picker.folder_hint = None;
            }
            other => {
                self.ui.picker.folder_validation = FolderValidation::Invalid;
                self.ui.picker.folder_hint = other.hint_tr().map(str::to_owned);
            }
        }
    }

    fn reduce_inner(&mut self, event: AppEvent) -> Effects {
        // While the native OS folder dialog is open, only accept its completion and safe
        // non-interactive background/window events so Miny inputs are ignored & double-open is impossible.
        if self.folder_dialog_open
            && matches!(
                event,
                AppEvent::PointerHover { .. }
                    | AppEvent::PointerPress { .. }
                    | AppEvent::Hit { .. }
                    | AppEvent::RowRightClick { .. }
                    | AppEvent::TerminalLeftPress { .. }
                    | AppEvent::TerminalLeftRelease
                    | AppEvent::TerminalDrag { .. }
                    | AppEvent::TerminalDragEdge { .. }
                    | AppEvent::ScrollbarDrag { .. }
                    | AppEvent::TerminalWheel { .. }
                    | AppEvent::SmoothWheel { .. }
                    | AppEvent::KeyPress { .. }
                    | AppEvent::PasteText(_)
                    | AppEvent::PasteContent(_)
                    | AppEvent::FileHovered(_)
                    | AppEvent::FileDropped(_)
            )
        {
            return Effects::damage(DamageKind::None);
        }

        match event {
            #[cfg(test)]
            AppEvent::WindowHover { target, at } => {
                if self.window_hover_target != target {
                    self.window_hover_from = self.window_hover;
                    self.window_hover_target = target;
                    self.window_hover_at = at;
                    self.last_motion_at = at;
                    self.motion.set_window_hover(target);
                    self.motion.apply_to_ui(&mut self.ui);
                    self.window_hover = self.ui.window_button_hover;
                    return Effects::damage(DamageKind::Header);
                }
                Effects::damage(DamageKind::None)
            }
            AppEvent::PointerHover { target, rect } => {
                let changed = self.motion.set_pointer_hover(target, rect, &self.ui);
                if changed {
                    if let Some(r) = rect {
                        self.pending_motion_damage.push_dirty_rect(r);
                    }
                    // Immediately advance one 0-dt step if reduced motion so damage & UI update cleanly.
                    if self.motion.reduced_motion {
                        let snap_dmg = self.motion.advance(0.0);
                        self.pending_motion_damage.merge(snap_dmg);
                    }
                    self.motion.apply_to_ui(&mut self.ui);
                    self.window_hover = self.ui.window_button_hover;
                }
                Effects::damage(DamageKind::None)
            }
            AppEvent::PointerPress { target, rect } => {
                let win_idx = match &target {
                    Some(HitTarget::WindowMinimize) => Some(0),
                    Some(HitTarget::WindowMaximize) => Some(1),
                    Some(HitTarget::WindowClose) => Some(2),
                    _ => None,
                };
                self.ui.window_button_pressed = [false; 3];
                if let Some(i) = win_idx {
                    self.ui.window_button_pressed[i] = true;
                }
                let changed = self.motion.set_pointer_pressed(target, rect, &self.ui);
                if changed {
                    if let Some(r) = rect {
                        self.pending_motion_damage.push_dirty_rect(r);
                    }
                    if self.motion.reduced_motion {
                        let snap_dmg = self.motion.advance(0.0);
                        self.pending_motion_damage.merge(snap_dmg);
                    }
                    self.motion.apply_to_ui(&mut self.ui);
                }
                Effects::damage(DamageKind::None)
            }
            AppEvent::CursorLeft => {
                self.ui.window_button_pressed = [false; 3];
                self.window_hover_target = None;
                let changed = self.motion.clear_pointer(&self.ui);
                if changed {
                    if self.motion.reduced_motion {
                        let snap_dmg = self.motion.advance(0.0);
                        self.pending_motion_damage.merge(snap_dmg);
                    }
                    self.motion.apply_to_ui(&mut self.ui);
                    self.window_hover = self.ui.window_button_hover;
                }
                Effects::damage(DamageKind::None)
            }
            #[cfg(test)]
            AppEvent::WindowPress { target, pressed } => {
                if let Some(index) = target.filter(|index| *index < 3) {
                    self.ui.window_button_pressed[index] = pressed;
                    Effects::damage(DamageKind::Header)
                } else {
                    self.ui.window_button_pressed = [false; 3];
                    Effects::damage(DamageKind::Header)
                }
            }
            #[cfg(test)]
            AppEvent::SpawnInitial { agent, cwd, shell } => {
                if let Err(msg) = self.spawn_managed(agent, cwd, shell.as_deref()) {
                    self.ui.toast = Some(Toast {
                        title: "Oturum başlatılamadı".into(),
                        body: Some(msg),
                        tone: ToastTone::Error,
                    });
                }
                Effects::damage(DamageKind::Chrome)
            }
            #[cfg(test)]
            AppEvent::SpawnCustom {
                agent,
                cwd,
                program,
                args,
            } => {
                let config = self.terminal_config();
                match self.manager.spawn_fake_with_config(
                    agent,
                    cwd,
                    program,
                    args.into_iter().map(Into::into).collect(),
                    config,
                ) {
                    Ok(id) => {
                        self.views.insert(
                            id,
                            TerminalView::new(id, self.default_cols, self.default_rows),
                        );
                        self.active_session = Some(id);
                        self.ui.picker.open = false;
                        self.ui.context_menu = None;
                        self.ui.confirm = None;
                        self.pending_termination = None;
                        self.sync_ui();
                    }
                    Err(msg) => {
                        self.ui.toast = Some(Toast {
                            title: "Oturum başlatılamadı".into(),
                            body: Some(msg),
                            tone: ToastTone::Error,
                        });
                    }
                }
                Effects::damage(DamageKind::Chrome)
            }
            #[cfg(test)]
            AppEvent::SpawnNamed {
                agent,
                cwd,
                name,
                env_var,
            } => {
                let config = self.terminal_config();
                match self
                    .manager
                    .spawn_named_with_config(agent, cwd, &name, &env_var, config)
                {
                    Ok(SpawnOutcome::Started(id)) => {
                        self.views.insert(
                            id,
                            TerminalView::new(id, self.default_cols, self.default_rows),
                        );
                        self.active_session = Some(id);
                        self.ui.picker.open = false;
                        self.ui.context_menu = None;
                        self.ui.confirm = None;
                        self.pending_termination = None;
                        self.sync_ui();
                    }
                    Ok(SpawnOutcome::NotFound { id, env_var, .. }) => {
                        self.active_session = Some(id);
                        self.ui.picker.open = false;
                        self.ui.context_menu = None;
                        self.ui.confirm = None;
                        self.pending_termination = None;
                        self.ui.toast = Some(Toast {
                            title: format!("{} bulunamadı", agent.label()),
                            body: Some(format!("PATH veya {env_var} denetlendi")),
                            tone: ToastTone::Error,
                        });
                        self.sync_ui();
                    }
                    Err(msg) => {
                        self.ui.toast = Some(Toast {
                            title: "Oturum başlatılamadı".into(),
                            body: Some(msg),
                            tone: ToastTone::Error,
                        });
                    }
                }
                Effects::damage(DamageKind::Chrome)
            }
            AppEvent::Hit {
                target,
                pointer_logical,
            } => self.reduce_hit(target, pointer_logical),
            AppEvent::RowRightClick {
                session_id,
                pointer_logical,
            } => {
                self.ui.context_menu = Some(ContextMenu {
                    session_id,
                    anchor: pointer_logical,
                    focused_item: None,
                });
                Effects::damage(DamageKind::Chrome)
            }
            AppEvent::CloseRequested => self.request_app_close(),
            AppEvent::SetUpdateInstallable(v) => {
                self.update_installable = v;
                Effects::damage(DamageKind::None)
            }
            AppEvent::UpdateAvailable(offer) => {
                if self.update_offer.as_ref().map(|o| &o.version) != Some(&offer.version) {
                    self.update_dismissed = false;
                    self.update_phase = UpdatePhase::Idle;
                }
                self.update_offer = Some(offer);
                self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            AppEvent::UpdateStaged(result) => match result {
                Ok(()) => {
                    self.update_phase = UpdatePhase::Staged;
                    self.ui.toast = Some(Toast {
                        title: "Güncelleme hazır".into(),
                        body: Some("Miny kapanınca kurulacak ve yeniden açılacak.".into()),
                        tone: ToastTone::Info,
                    });
                    self.sync_ui();
                    let mut eff = self.request_app_close();
                    eff.damage = DamageKind::Chrome;
                    eff
                }
                Err(err) => {
                    self.update_phase = UpdatePhase::Idle;
                    self.ui.toast = Some(Toast {
                        title: "Güncelleme başarısız".into(),
                        body: Some(err),
                        tone: ToastTone::Error,
                    });
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                }
            },
            AppEvent::TerminalWake => {
                let now_act = self.activity_now();
                self.note_terminal_activity(now_act);
                self.forget_closed_answers(now_act);
                let submit_flushed = self.tick_ministur_submit_if_due(now_act);
                let had_scroll_chip = self.ui.terminal_scroll_offset > 0;
                if let Some(id) = self.active_session {
                    self.enforce_scroll_pin_for_session(id);
                }
                let scroll_chip_changed = had_scroll_chip != (self.ui.terminal_scroll_offset > 0);
                if self.manager.poll() {
                    let now = Instant::now();
                    let failed_continue: Vec<(SessionId, ProcessAgent)> = self
                        .continue_watch
                        .iter()
                        .filter_map(|(&id, &started_at)| {
                            if now.duration_since(started_at) > Duration::from_secs(6) {
                                return None;
                            }
                            let s = self.manager.session(id)?;
                            matches!(s.info.state, SessionState::Error(_))
                                .then_some((id, s.info.agent))
                        })
                        .collect();
                    self.continue_watch.retain(|_, started_at| {
                        now.duration_since(*started_at) <= Duration::from_secs(6)
                    });
                    for (id, agent) in failed_continue {
                        self.continue_watch.remove(&id);
                        let flag = match agent {
                            ProcessAgent::Codex => "resume --last",
                            ProcessAgent::Claude if self.manager.resume_id(id).is_some() => "--resume",
                            _ => "--continue",
                        };
                        self.ui.toast = Some(Toast {
                            title: format!("{flag} başlatılamadı"),
                            body: Some(
                                "Bu klasörde önceki sohbet bulunamayabilir; \"Yeniden başlat\" ile yeni sohbet açabilirsiniz."
                                    .into(),
                            ),
                            tone: ToastTone::Warning,
                        });
                    }
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else if self.settings.view_mode == PersistedViewMode::Ministur
                    && self.active_session.is_some()
                {
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else if self.active_session.is_some() {
                    Effects::damage(if submit_flushed || scroll_chip_changed {
                        DamageKind::Chrome
                    } else {
                        DamageKind::Terminal
                    })
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            AppEvent::WindowGeometryChanged(placement) => {
                if self.window_placement.as_ref() != Some(&placement) {
                    self.window_placement = Some(placement);
                    self.mark_state_dirty();
                }
                Effects::damage(DamageKind::None)
            }
            #[cfg(test)]
            AppEvent::ApplySessionRam {
                session_id,
                ram_bytes,
            } => {
                if let Some(s) = self.manager.session_mut(session_id) {
                    s.info.ram_bytes = ram_bytes;
                }
                let changed = self.sync_ui();
                Effects::damage(if changed {
                    DamageKind::Chrome
                } else {
                    DamageKind::None
                })
            }
            AppEvent::SampleTick => {
                if !self.manager.has_live_processes() {
                    return Effects::damage(DamageKind::None);
                }
                let titles_changed = self.refresh_claude_titles(self.activity_now());
                let before_app = self.ui.app_ram_bytes;
                let before_total = self.ui.total_ram_bytes;
                let snap = self.manager.sample_ram();
                self.ui.total_ram_bytes = snap.total_ram_bytes;
                self.ui.app_ram_bytes = snap.app_ram_bytes;
                let ui_changed = self.sync_ui();
                let changed = snap.changed
                    || titles_changed
                    || ui_changed
                    || before_app != self.ui.app_ram_bytes
                    || before_total != self.ui.total_ram_bytes;
                Effects::damage(if changed {
                    DamageKind::Chrome
                } else {
                    DamageKind::None
                })
            }
            AppEvent::UsageUpdated(snapshot) => {
                let prev_cache = usage_to_persisted_quota_cache(&self.usage);
                let next = *snapshot;
                if next.claude_quota != self.usage.claude_quota && next.claude_quota.is_some() {
                    self.claude_from_cache = false;
                    self.claude_error_hint = None;
                    self.ui.claude_quota_probing = false;
                }
                if next.agy != self.usage.agy && next.agy.is_some() {
                    self.agy_from_cache = false;
                    self.agy_error_hint = None;
                    self.ui.quota_refreshing = false;
                }
                self.usage = next;
                let next_cache = usage_to_persisted_quota_cache(&self.usage);
                if next_cache != prev_cache && next_cache.is_some() {
                    self.mark_state_dirty();
                }
                let changed = self.sync_ui();
                Effects::damage(if changed {
                    DamageKind::Chrome
                } else {
                    DamageKind::None
                })
            }
            AppEvent::UsageError(message) => {
                self.ui.quota_refreshing = false;
                self.agy_error_hint = Some(concise_agy_error_label(message));
                self.ui.toast = Some(Toast {
                    title: "Kota yenilenemedi".into(),
                    body: Some(message.into()),
                    tone: ToastTone::Warning,
                });
                let _ = self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            AppEvent::ClaudeProbeError(hint) => {
                self.ui.claude_quota_probing = false;
                self.claude_error_hint = Some(hint);
                let _ = self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            AppEvent::ViewportResized {
                cols,
                rows,
                cell_width,
                cell_height,
            } => {
                self.cell_width = cell_width.max(1);
                self.cell_height = cell_height.max(1);
                self.clear_all_hashes();
                self.ensure_active_size(cols, rows);
                Effects::damage(DamageKind::Chrome)
            }
            AppEvent::TerminalLeftPress { cell } => {
                self.mouse_cell = cell;
                self.ui.search_focused = false;
                self.ui.context_menu = None;
                if self.agy_popover_open || self.claude_popover_open || self.codex_popover_open {
                    self.agy_popover_open = false;
                    self.claude_popover_open = false;
                    self.codex_popover_open = false;
                    self.sync_ui();
                }
                if let Some(id) = self.active_session
                    && let Some(session) = self.manager.session(id)
                    && session.info.tab_open
                    && let Some(terminal) = session.terminal()
                {
                    let mode = *terminal.term.lock().mode();
                    if mode.intersects(TermMode::MOUSE_MODE) {
                        terminal.write(mouse_button_bytes(0, true, mode, cell));
                        return Effects::damage(DamageKind::Chrome);
                    }
                    self.selecting = true;
                    if let Some(view) = self.views.get_mut(&id) {
                        let buf = mouse_buffer_cell(cell, view.scroll);
                        view.selection = Some((buf, buf));
                    }
                }
                Effects::damage(DamageKind::Chrome)
            }
            AppEvent::TerminalLeftRelease => {
                let was_dragging_sb = self.scrollbar_drag.take().is_some();
                self.ui.scrollbar_dragging = false;
                self.selection_edge_speed = 0.0;
                self.selection_edge_accum = 0.0;
                if let Some(id) = self.active_session
                    && let Some(session) = self.manager.session(id)
                    && session.info.tab_open
                    && let Some(terminal) = session.terminal()
                {
                    let mode = *terminal.term.lock().mode();
                    if mode.intersects(TermMode::MOUSE_MODE) {
                        terminal.write(mouse_button_bytes(0, false, mode, self.mouse_cell));
                        return Effects::damage(DamageKind::Terminal);
                    }
                }
                self.selecting = false;
                Effects::damage(if was_dragging_sb {
                    DamageKind::Chrome
                } else {
                    DamageKind::None
                })
            }
            AppEvent::TerminalDrag { cell } => self.handle_terminal_drag(cell, 0.0),
            AppEvent::TerminalDragEdge {
                cell,
                edge_lines_per_sec,
            } => self.handle_terminal_drag(cell, edge_lines_per_sec),
            AppEvent::ScrollbarDrag { pointer_y } => self.handle_scrollbar_drag(pointer_y),
            AppEvent::TabDragMove { over, pointer_x } => self.handle_tab_drag_move(over, pointer_x),
            AppEvent::TabDragEnd => {
                let was_reordering = self.tab_drag.take().is_some_and(|d| d.active);
                Effects::damage(if was_reordering {
                    DamageKind::Chrome
                } else {
                    DamageKind::None
                })
            }
            AppEvent::TerminalWheel { delta, cell } => {
                let mult = self.settings.scroll_speed_multiplier();
                self.handle_smooth_wheel(
                    (delta as f32) * 3.0 * mult,
                    (delta as f32) * 54.0 * mult,
                    delta,
                    cell,
                )
            }
            AppEvent::SmoothWheel {
                delta_lines,
                delta_px,
                discrete_steps,
                cell,
            } => self.handle_smooth_wheel(delta_lines, delta_px, discrete_steps, cell),
            AppEvent::KeyPress { key, text, mods } => self.reduce_key(key, text.as_deref(), mods),
            AppEvent::PasteText(text) => {
                self.handle_paste_content(crate::clipboard::ClipboardContent::Text(text))
            }
            AppEvent::PasteContent(content) => self.handle_paste_content(content),
            AppEvent::FolderPicked(outcome) => {
                self.folder_dialog_open = false;
                self.ui.picker.browse_open = false;
                match outcome {
                    FolderPickOutcome::Selected(path) => {
                        let normalized = normalize_windows_folder_path(&path.to_string_lossy());
                        if !normalized.is_empty() {
                            self.ui.picker.folder_text = normalized;
                            self.ui.picker.focus = PickerFocus::Folder;
                            self.refresh_picker_validation();
                        }
                    }
                    FolderPickOutcome::Cancelled => {}
                    FolderPickOutcome::Failed(_err) => {
                        self.ui.toast = Some(Toast {
                            title: "Klasör seçici açılamadı, yolu elle yazabilirsin".into(),
                            body: None,
                            tone: ToastTone::Warning,
                        });
                    }
                }
                Effects::damage(DamageKind::Chrome)
            }
            AppEvent::FileHovered(_path) => {
                self.drop_batch_consumed = false;
                if !self.ui.drop_hover {
                    self.ui.drop_hover = true;
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            AppEvent::FileHoverCancelled => {
                self.drop_batch_consumed = false;
                if self.ui.drop_hover {
                    self.ui.drop_hover = false;
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            AppEvent::FileDropped(path) => {
                self.ui.drop_hover = false;
                if self.drop_batch_consumed {
                    return Effects::damage(DamageKind::None);
                }
                self.drop_batch_consumed = true;

                // File drop with an active running session (and Picker closed) -> attach/paste path
                // into the active session. Folder drops ALWAYS preserve existing New Session Picker flow.
                if path.is_file()
                    && !self.ui.picker.open
                    && let Some(id) = self.active_session
                    && let Some(session) = self.manager.session(id)
                    && session.info.tab_open
                {
                    let agent = session.info.agent;
                    let is_img = crate::clipboard::is_image_file_path(&path);
                    let in_ministur = self.ministur_view_active() && agent != ProcessAgent::Shell;
                    if in_ministur {
                        if is_img {
                            let label = path
                                .file_name()
                                .and_then(|n| n.to_str())
                                .unwrap_or("goruntu.png")
                                .to_owned();
                            self.ministur_attachments.push(ade_ui::sample::MinisturAttachment {
                                label,
                                path: path.to_string_lossy().into_owned(),
                                dims_label: String::new(),
                                is_image: true,
                            });
                            self.ui.toast = Some(Toast {
                                title: "Görüntü eklendi".into(),
                                body: Some("Ministür girişine yerel görüntü eklendi.".into()),
                                tone: ToastTone::Info,
                            });
                        } else {
                            let formatted = crate::clipboard::format_path_for_agent(agent, &path);
                            if !self.ministur_input.is_empty() && !self.ministur_input.ends_with([' ', '\n']) {
                                self.ministur_input.push(' ');
                            }
                            self.ministur_input.push_str(&formatted);
                            self.ministur_cursor = self.ministur_input.len();
                            self.ministur_selection_anchor = None;
                            self.ui.toast = Some(Toast {
                                title: "Dosya yolu eklendi".into(),
                                body: None,
                                tone: ToastTone::Info,
                            });
                        }
                        self.sync_ui();
                        return Effects::damage(DamageKind::Chrome);
                    } else {
                        let formatted = crate::clipboard::format_path_for_agent(agent, &path);
                        let payload = format!("{formatted} ");
                        if self.paste_into_active(&payload) {
                            self.ui.toast = Some(Toast {
                                title: if is_img {
                                    "Görüntü eklendi".into()
                                } else {
                                    "Dosya yolu eklendi".into()
                                },
                                body: None,
                                tone: ToastTone::Info,
                            });
                            return Effects::damage(DamageKind::Chrome);
                        }
                    }
                }

                match resolve_dropped_folder(&path) {
                    Ok(dir) => {
                        if self.ui.picker.open {
                            self.ui.picker.folder_text = dir;
                            self.ui.picker.focus = PickerFocus::Folder;
                            self.refresh_picker_validation();
                        } else {
                            self.ui.context_menu = None;
                            self.ui.settings_panel = None;
                            self.ui.mcp_panel = None;
                            self.mcp_panel_session = None;
                            self.ui.search_focused = false;
                            self.ui.picker.open = true;
                            self.ui.picker.agent = self.last_used_agent;
                            self.ui.picker.folder_text = dir;
                            self.ui.picker.recent = self.recent_folders.clone();
                            self.ui.picker.focus = PickerFocus::Folder;
                            self.ui.picker.browse_open = false;
                            self.refresh_picker_validation();
                        }
                    }
                    Err(reason) => {
                        self.ui.toast = Some(Toast {
                            title: "Geçersiz klasör".into(),
                            body: Some(reason.into()),
                            tone: ToastTone::Warning,
                        });
                    }
                }
                Effects::damage(DamageKind::Chrome)
            }
        }
    }

    #[cfg(test)]
    pub fn advance_window_hover(&mut self, now: Instant) -> bool {
        let dt = now
            .saturating_duration_since(self.last_motion_at)
            .as_secs_f32();
        self.last_motion_at = now;
        let dmg = self.advance_motion(dt);
        self.window_hover = self.ui.window_button_hover;
        dmg.tab_bar
    }

    #[cfg(test)]
    pub fn window_hover_animating(&self) -> bool {
        self.motion.is_window_hover_animating()
    }

    /// Update layout-derived spring targets (active tab highlight X/W and active sidebar row Y).
    pub fn sync_motion_layout(&mut self, layout: &WindowLayout) {
        self.last_content_rect = layout.content;
        self.motion.set_motion_bounds(layout.tab_bar, layout.sidebar);
        self.motion
            .set_active_tab_rect(active_tab_rect(layout.tab_bar, &self.ui));
        self.motion
            .set_selected_row_y(active_sidebar_row_y(layout.sidebar, &self.ui));
        self.motion.sync_targets(&self.ui);
        self.motion.apply_to_ui(&mut self.ui);
        self.window_hover = self.ui.window_button_hover;
    }

    pub fn is_scrollbar_dragging(&self) -> bool {
        self.scrollbar_drag.is_some()
    }

    /// True while a tab is held down (it may or may not have started moving yet).
    pub fn is_tab_pressed(&self) -> bool {
        self.tab_drag.is_some()
    }

    /// Index in `ui.open_tabs` of the held tab, if any.
    pub fn dragged_tab_index(&self) -> Option<usize> {
        let drag = self.tab_drag.as_ref()?;
        self.ui.open_tabs.iter().position(|id| *id == drag.ui_id)
    }

    fn handle_tab_drag_move(&mut self, over: usize, pointer_x: f32) -> Effects {
        let Some(drag) = self.tab_drag.as_mut() else {
            return Effects::damage(DamageKind::None);
        };
        if !drag.active {
            if (pointer_x - drag.press_x).abs() < TAB_DRAG_THRESHOLD {
                return Effects::damage(DamageKind::None);
            }
            drag.active = true;
        }
        let ui_id = drag.ui_id.clone();
        let Some(from) = self.ui.open_tabs.iter().position(|id| *id == ui_id) else {
            self.tab_drag = None;
            return Effects::damage(DamageKind::None);
        };
        if over >= self.ui.open_tabs.len() || over == from {
            return Effects::damage(DamageKind::None);
        }
        let moved = self.ui.open_tabs.remove(from);
        self.ui.open_tabs.insert(over, moved);
        self.tab_order = self.ui.open_tabs.clone();
        self.mark_state_dirty();
        Effects::damage(DamageKind::Chrome)
    }

    pub fn is_scroll_animating(&self) -> bool {
        let Some(id) = self.active_session else {
            return false;
        };
        if matches!(self.ui.content, MainContent::Ministur(_)) {
            self.ministur_scroll_spring
                .get(&id)
                .is_some_and(SpringState::is_animating)
        } else {
            self.views
                .get(&id)
                .is_some_and(|v| v.scroll_spring.is_animating())
        }
    }

    pub fn is_selection_auto_scrolling(&self) -> bool {
        self.selecting && self.selection_edge_speed.abs() > 0.1
    }

    /// Advance all UI physical springs/tweens (including smooth scroll springs & selection edge
    /// auto-scroll) by `dt` seconds and return regional damage flags.
    pub fn advance_motion(&mut self, dt: f32) -> MotionDamage {
        let mut dmg = self.motion.advance(dt);
        if dmg.any() {
            self.motion.apply_to_ui(&mut self.ui);
            self.window_hover = self.ui.window_button_hover;
        }
        if self.advance_scroll_springs(dt) {
            dmg.content = true;
        }
        if self.advance_selection_edge_scroll(dt) {
            dmg.content = true;
        }
        dmg
    }

    /// True ONLY while at least one animation or active scroll/edge-selection is in flight
    /// (false at rest -> 0% idle CPU).
    pub fn is_animating(&self) -> bool {
        self.motion.is_animating()
            || self.is_scroll_animating()
            || self.is_selection_auto_scrolling()
    }

    fn handle_terminal_drag(&mut self, cell: (usize, usize), edge_lines_per_sec: f32) -> Effects {
        self.mouse_cell = cell;
        if self.selecting
            && let Some(id) = self.active_session
            && let Some(view) = self.views.get_mut(&id)
        {
            self.selection_edge_speed = edge_lines_per_sec;
            if edge_lines_per_sec.abs() <= 0.1 {
                self.selection_edge_accum = 0.0;
            }
            if let Some(sel) = &mut view.selection {
                sel.1 = mouse_buffer_cell(cell, view.scroll);
            }
            return Effects::damage(DamageKind::Terminal);
        }
        self.selection_edge_speed = 0.0;
        self.selection_edge_accum = 0.0;
        Effects::damage(DamageKind::None)
    }

    fn active_scroll_viewport_and_metrics(&self) -> Option<(ade_core::Rect, ScrollMetrics)> {
        if let MainContent::Ministur(data) = &self.ui.content {
            let (stream_rect, metrics) =
                compute_ministur_scroll_metrics_approx(self.last_content_rect, data, None);
            metrics.is_scrollable().then_some((stream_rect, metrics))
        } else if matches!(self.ui.content, MainContent::ExternalTerminal { .. }) {
            let metrics = ScrollMetrics {
                total: (self.ui.terminal_scroll_history + self.ui.terminal_scroll_visible) as f32,
                visible: self.ui.terminal_scroll_visible as f32,
                offset_from_bottom: self.ui.terminal_scroll_offset as f32,
            };
            metrics
                .is_scrollable()
                .then_some((self.last_content_rect, metrics))
        } else {
            None
        }
    }

    fn apply_exact_scroll_offset(&mut self, target_offset: f32) -> DamageKind {
        let Some(id) = self.active_session else {
            return DamageKind::None;
        };
        if let MainContent::Ministur(data) = &mut self.ui.content {
            let (_stream_rect, metrics) =
                compute_ministur_scroll_metrics_approx(self.last_content_rect, data, None);
            let clamped = target_offset.clamp(0.0, metrics.max_offset());
            let prev = self.ministur_scroll.get(&id).copied().unwrap_or(0.0);
            self.ministur_scroll.insert(id, clamped);
            self.ministur_scroll_spring
                .insert(id, SpringState::settled(clamped, MINISTUR_SCROLL_SPRING_SPEC));
            data.scroll_offset = clamped;
            return if (clamped - prev).abs() > 0.2 {
                DamageKind::Chrome
            } else {
                DamageKind::None
            };
        }
        let Some(terminal) = self.manager.session(id).and_then(|s| s.terminal()) else {
            return DamageKind::None;
        };
        let had_chip = self.ui.terminal_scroll_offset > 0;
        let mut term = terminal.term.lock();
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return DamageKind::None;
        }
        let history = term.grid().history_size();
        let visible = term.screen_lines();
        let cur = term.grid().display_offset();
        let desired = (target_offset.round().max(0.0) as usize).min(history);
        let diff = desired as i32 - cur as i32;
        if diff != 0 {
            if desired == 0 {
                term.scroll_display(Scroll::Bottom);
            } else if desired >= history {
                term.scroll_display(Scroll::Top);
            } else {
                term.scroll_display(Scroll::Delta(diff));
            }
        }
        let new_offset = term.grid().display_offset();
        drop(term);
        if let Some(view) = self.views.get_mut(&id) {
            view.scroll = new_offset;
            view.history_size = history;
            view.visible_lines = visible;
            view.user_scrolled_up = new_offset > 0;
            view.scroll_spring.snap(new_offset as f32);
        }
        self.ui.terminal_scroll_offset = new_offset;
        self.ui.terminal_scroll_history = history;
        self.ui.terminal_scroll_visible = visible;
        if had_chip != (new_offset > 0) {
            DamageKind::Chrome
        } else if new_offset != cur {
            DamageKind::Terminal
        } else {
            DamageKind::None
        }
    }

    fn begin_scrollbar_drag(&mut self, pointer_y: f32, jump_to_click: bool) -> Effects {
        let Some((viewport, metrics)) = self.active_scroll_viewport_and_metrics() else {
            return Effects::damage(DamageKind::None);
        };
        let Some(geom) = compute_scrollbar_geometry(viewport, metrics) else {
            return Effects::damage(DamageKind::None);
        };
        let grab_offset_y = if jump_to_click {
            geom.thumb.h * 0.5
        } else {
            (pointer_y - geom.thumb.y).clamp(0.0, geom.thumb.h)
        };
        self.scrollbar_drag = Some(ScrollbarDragState { grab_offset_y });
        self.ui.scrollbar_dragging = true;
        if jump_to_click {
            let offset = scrollbar_offset_from_pointer(geom, metrics, pointer_y, grab_offset_y);
            let dmg = self.apply_exact_scroll_offset(offset);
            Effects::damage(if dmg == DamageKind::None {
                DamageKind::Chrome
            } else {
                dmg
            })
        } else {
            Effects::damage(DamageKind::Chrome)
        }
    }

    fn handle_scrollbar_drag(&mut self, pointer_y: f32) -> Effects {
        let Some(drag) = self.scrollbar_drag else {
            return Effects::damage(DamageKind::None);
        };
        let Some((viewport, metrics)) = self.active_scroll_viewport_and_metrics() else {
            return Effects::damage(DamageKind::None);
        };
        let Some(geom) = compute_scrollbar_geometry(viewport, metrics) else {
            return Effects::damage(DamageKind::None);
        };
        let offset = scrollbar_offset_from_pointer(geom, metrics, pointer_y, drag.grab_offset_y);
        let dmg = self.apply_exact_scroll_offset(offset);
        Effects::damage(dmg)
    }

    fn handle_smooth_wheel(
        &mut self,
        delta_lines: f32,
        delta_px: f32,
        discrete_steps: i32,
        cell: (usize, usize),
    ) -> Effects {
        self.mouse_cell = cell;
        if delta_lines.abs() < 1e-4 && delta_px.abs() < 1e-4 && discrete_steps == 0 {
            return Effects::damage(DamageKind::None);
        }
        let Some(id) = self.active_session else {
            return Effects::damage(DamageKind::None);
        };
        let Some(session) = self.manager.session(id) else {
            return Effects::damage(DamageKind::None);
        };
        if !session.info.tab_open {
            return Effects::damage(DamageKind::None);
        }
        let is_ministur = self.ministur_view_active() && session.info.agent != ProcessAgent::Shell;
        let Some(terminal) = session.terminal() else {
            return Effects::damage(DamageKind::None);
        };
        if is_ministur {
            return self.apply_ministur_scroll_delta(id, delta_px);
        }
        let had_chip = self.ui.terminal_scroll_offset > 0;
        let term = terminal.term.lock();
        let mode = *term.mode();
        if mode.contains(TermMode::ALT_SCREEN) || mode.intersects(TermMode::MOUSE_MODE) {
            drop(term);
            if discrete_steps == 0 {
                return Effects::damage(DamageKind::None);
            }
            let bytes = wheel_bytes(discrete_steps, mode, cell);
            if mode.contains(TermMode::ALT_SCREEN)
                && let Some(view) = self.views.get_mut(&id)
            {
                view.user_scrolled_up = false;
                view.scroll = 0;
                view.scroll_spring.snap(0.0);
            }
            self.ui.terminal_scroll_offset = 0;
            terminal.write(bytes);
            return Effects::damage(if had_chip {
                DamageKind::Chrome
            } else {
                DamageKind::Terminal
            });
        }
        let history = term.grid().history_size();
        let visible = term.screen_lines();
        let cur_offset = term.grid().display_offset();
        drop(term);
        self.apply_code_scroll_delta(id, delta_lines, history, visible, cur_offset, had_chip)
    }

    fn apply_code_scroll_delta(
        &mut self,
        id: SessionId,
        delta_lines: f32,
        history: usize,
        visible: usize,
        cur_offset: usize,
        had_chip: bool,
    ) -> Effects {
        let max_f = history as f32;
        let reduced = self.motion.reduced_motion;
        let desired_int = if let Some(view) = self.views.get_mut(&id) {
            if !view.scroll_spring.is_animating() {
                view.scroll_spring.value = cur_offset as f32;
                // Keep fractional target remainder for sub-line touchpad gestures, but re-sync
                // if external output/resize moved `display_offset` away from `target`.
                if (view.scroll_spring.target - cur_offset as f32).abs() > 1.0 {
                    view.scroll_spring.target = cur_offset as f32;
                }
            }
            let next_target = (view.scroll_spring.target + delta_lines).clamp(0.0, max_f);
            view.scroll_spring.set_target(next_target);
            // Advance one immediate frame (16 ms) so frame 0 responds with zero latency,
            // while remaining distance smoothly glides via `advance_motion` until settled.
            view.scroll_spring.advance(1.0 / 60.0, reduced);
            let mut rounded = (view.scroll_spring.value.round().max(0.0) as usize).min(history);
            // Ensure an explicit upward scroll from 0 with target >= 1 line moves immediately >= 1 line.
            if cur_offset == 0 && next_target >= 1.0 && rounded == 0 && history > 0 {
                rounded = 1;
                view.scroll_spring.value = view.scroll_spring.value.max(1.0);
            }
            rounded
        } else {
            return Effects::damage(DamageKind::None);
        };

        let new_offset = if let Some(terminal) =
            self.manager.session(id).and_then(|s| s.terminal())
        {
            let mut term = terminal.term.lock();
            let cur = term.grid().display_offset();
            let diff = desired_int as i32 - cur as i32;
            if diff != 0 {
                if desired_int == 0 {
                    term.scroll_display(Scroll::Bottom);
                } else if desired_int >= history {
                    term.scroll_display(Scroll::Top);
                } else {
                    term.scroll_display(Scroll::Delta(diff));
                }
            }
            term.grid().display_offset()
        } else {
            cur_offset
        };

        if let Some(view) = self.views.get_mut(&id) {
            view.scroll = new_offset;
            view.history_size = history;
            view.visible_lines = visible;
            view.user_scrolled_up = new_offset > 0 || view.scroll_spring.target > 0.5;
        }
        self.ui.terminal_scroll_offset = new_offset;
        self.ui.terminal_scroll_history = history;
        self.ui.terminal_scroll_visible = visible;
        Effects::damage(if had_chip != (new_offset > 0) {
            DamageKind::Chrome
        } else if new_offset != cur_offset {
            DamageKind::Terminal
        } else {
            DamageKind::None
        })
    }

    fn apply_ministur_scroll_delta(&mut self, id: SessionId, delta_px: f32) -> Effects {
        let max_scroll = if let MainContent::Ministur(data) = &self.ui.content {
            compute_ministur_scroll_metrics_approx(self.last_content_rect, data, None)
                .1
                .max_offset()
        } else {
            0.0
        };
        if max_scroll <= 0.5 {
            return Effects::damage(DamageKind::None);
        }
        let cur = self.ministur_scroll.get(&id).copied().unwrap_or(0.0);
        let spring = self
            .ministur_scroll_spring
            .entry(id)
            .or_insert_with(|| SpringState::settled(cur, MINISTUR_SCROLL_SPRING_SPEC));
        if !spring.is_animating() {
            spring.value = cur;
            if (spring.target - cur).abs() > 1.0 {
                spring.target = cur;
            }
        }
        let next_target = (spring.target + delta_px).clamp(0.0, max_scroll);
        spring.set_target(next_target);
        spring.advance(1.0 / 60.0, self.motion.reduced_motion);
        let next_val = spring.value.clamp(0.0, max_scroll);
        self.ministur_scroll.insert(id, next_val);
        if let MainContent::Ministur(data) = &mut self.ui.content {
            data.scroll_offset = next_val;
        }
        // Reached the top while scrolling up: bring in older messages (the view is anchored to
        // the bottom, so what is on screen stays put).
        if delta_px > 0.0 && next_target >= max_scroll - 1.0 && self.extend_transcript_history(id) {
            self.sync_ui();
        }
        Effects::damage(DamageKind::Chrome)
    }

    /// Load older transcript history for `id` (one step, rate limited). `true` when more arrived.
    fn extend_transcript_history(&mut self, id: SessionId) -> bool {
        let now = self.activity_now();
        let Some(slot) = self.transcript_slots.get_mut(&id) else {
            return false;
        };
        if slot.last_extend.is_some_and(|t| now.duration_since(t) < Duration::from_millis(1500)) {
            return false;
        }
        let Some(tail) = slot.tail.as_mut() else {
            return false;
        };
        if !tail.extend_history() {
            return false;
        }
        slot.last_extend = Some(now);
        slot.cache_valid = false;
        true
    }

    fn advance_scroll_springs(&mut self, dt: f32) -> bool {
        let Some(id) = self.active_session else {
            return false;
        };
        let reduced = self.motion.reduced_motion;
        if let MainContent::Ministur(data) = &mut self.ui.content {
            let max_scroll =
                compute_ministur_scroll_metrics_approx(self.last_content_rect, data, None)
                    .1
                    .max_offset();
            let Some(spring) = self.ministur_scroll_spring.get_mut(&id) else {
                return false;
            };
            if !spring.is_animating() {
                return false;
            }
            let prev = spring.value;
            spring.advance(dt, reduced);
            let next = spring.value.clamp(0.0, max_scroll);
            if !spring.is_animating() {
                spring.value = next;
                spring.target = next;
            }
            self.ministur_scroll.insert(id, next);
            data.scroll_offset = next;
            return (next - prev).abs() > 0.05 || !spring.is_animating();
        }
        let Some(view) = self.views.get_mut(&id) else {
            return false;
        };
        if !view.scroll_spring.is_animating() {
            return false;
        }
        view.scroll_spring.advance(dt, reduced);
        let target_val = view.scroll_spring.value;
        let still_animating = view.scroll_spring.is_animating();
        let spring_target = view.scroll_spring.target;
        let Some(terminal) = self.manager.session(id).and_then(|s| s.terminal()) else {
            return false;
        };
        let mut term = terminal.term.lock();
        if term.mode().contains(TermMode::ALT_SCREEN) {
            drop(term);
            if let Some(v) = self.views.get_mut(&id) {
                v.scroll_spring.snap(0.0);
                v.user_scrolled_up = false;
                v.scroll = 0;
            }
            self.ui.terminal_scroll_offset = 0;
            return false;
        }
        let history = term.grid().history_size();
        let visible = term.screen_lines();
        let cur = term.grid().display_offset();
        let desired = (target_val.round().max(0.0) as usize).min(history);
        let diff = desired as i32 - cur as i32;
        if diff != 0 {
            if desired == 0 {
                term.scroll_display(Scroll::Bottom);
            } else if desired >= history {
                term.scroll_display(Scroll::Top);
            } else {
                term.scroll_display(Scroll::Delta(diff));
            }
        }
        let new_offset = term.grid().display_offset();
        drop(term);
        if let Some(v) = self.views.get_mut(&id) {
            v.scroll = new_offset;
            v.history_size = history;
            v.visible_lines = visible;
            v.user_scrolled_up = new_offset > 0 || (still_animating && spring_target > 0.5);
        }
        self.ui.terminal_scroll_offset = new_offset;
        self.ui.terminal_scroll_history = history;
        self.ui.terminal_scroll_visible = visible;
        new_offset != cur || !still_animating
    }

    fn advance_selection_edge_scroll(&mut self, dt: f32) -> bool {
        if !self.selecting || self.selection_edge_speed.abs() <= 0.1 {
            return false;
        }
        let Some(id) = self.active_session else {
            return false;
        };
        self.selection_edge_accum += self.selection_edge_speed * dt;
        let whole = self.selection_edge_accum.trunc() as i32;
        if whole == 0 {
            return false;
        }
        self.selection_edge_accum -= whole as f32;
        let Some(terminal) = self.manager.session(id).and_then(|s| s.terminal()) else {
            return false;
        };
        let mut term = terminal.term.lock();
        if term.mode().contains(TermMode::ALT_SCREEN) {
            return false;
        }
        let cur = term.grid().display_offset();
        term.scroll_display(Scroll::Delta(whole));
        let new_offset = term.grid().display_offset();
        let history = term.grid().history_size();
        let visible = term.screen_lines();
        drop(term);
        if new_offset == cur {
            return false;
        }
        if let Some(view) = self.views.get_mut(&id) {
            view.scroll = new_offset;
            view.history_size = history;
            view.visible_lines = visible;
            view.user_scrolled_up = new_offset > 0;
            view.scroll_spring.snap(new_offset as f32);
            if let Some(sel) = &mut view.selection {
                sel.1 = mouse_buffer_cell(self.mouse_cell, new_offset);
            }
        }
        self.ui.terminal_scroll_offset = new_offset;
        self.ui.terminal_scroll_history = history;
        self.ui.terminal_scroll_visible = visible;
        true
    }

    /// Active (or smoothly crossfading) application color [`Theme`].
    pub fn active_theme(&self) -> Theme {
        self.motion.resolved_theme()
    }

    /// Take any immediate per-element motion damage accumulated from pointer events (e.g. reduced motion).
    pub fn take_pending_motion_damage(&mut self) -> MotionDamage {
        std::mem::take(&mut self.pending_motion_damage)
    }

    fn spawn_managed(
        &mut self,
        agent: ProcessAgent,
        cwd: PathBuf,
        shell: Option<&str>,
    ) -> Result<(), String> {
        let config = self.terminal_config();
        match self.manager.spawn_with_config(agent, cwd, shell, config)? {
            SpawnOutcome::Started(id) => {
                self.views.insert(
                    id,
                    TerminalView::new(id, self.default_cols, self.default_rows),
                );
                self.active_session = Some(id);
                self.ui.picker.open = false;
                self.ui.context_menu = None;
                self.ui.confirm = None;
                self.pending_termination = None;
                if let Some(notice) = self
                    .manager
                    .session(id)
                    .and_then(|s| s.launch_notice())
                    .map(str::to_owned)
                {
                    self.ui.toast = Some(Toast {
                        title: "Claude durum yardımcısı".into(),
                        body: Some(notice),
                        tone: ToastTone::Info,
                    });
                }
                self.mark_state_dirty();
                self.sync_ui();
                Ok(())
            }
            SpawnOutcome::NotFound { id, env_var, .. } => {
                self.active_session = Some(id);
                self.ui.picker.open = false;
                self.ui.context_menu = None;
                self.ui.confirm = None;
                self.pending_termination = None;
                self.ui.toast = Some(Toast {
                    title: format!("{} bulunamadı", agent.label()),
                    body: Some(format!("PATH veya {env_var} denetlendi")),
                    tone: ToastTone::Error,
                });
                self.mark_state_dirty();
                self.sync_ui();
                Ok(())
            }
        }
    }

    fn open_picker(&mut self) {
        self.ui.picker.open = true;
        let folder = self
            .active_session
            .and_then(|id| self.manager.session(id))
            .map(|session| session.info.cwd.clone())
            .or_else(|| self.recent_folders.first().map(PathBuf::from))
            .unwrap_or_else(|| self.active_dir());
        self.ui.picker.folder_text = normalize_windows_folder_path(&folder.to_string_lossy());
        self.ui.picker.recent = self.recent_folders.clone();
        self.ui.picker.focus = PickerFocus::Agent;
        self.ui.picker.browse_open = self.folder_dialog_open;
        self.refresh_picker_validation();
        self.ui.search_focused = false;
        self.ui.context_menu = None;
    }

    /// Ends a session for good: remembers it under recent sessions (so the
    /// welcome screen can resume the exact conversation), kills the process
    /// and drops every per-session cache, including the sidebar row.
    fn terminate_session(&mut self, id: SessionId) {
        if let Some((agent, cwd, title, resume_id)) = self.manager.session(id).map(|session| {
            (
                session.info.agent,
                session.info.cwd.clone(),
                session.info.title.clone(),
                self.claude_resume_id(session),
            )
        }) {
            self.remember_recent(agent, &cwd, &title, resume_id);
        }
        self.manager.remove(id);
        self.views.remove(&id);
        self.ram_dismissed.remove(&id);
        self.continue_watch.remove(&id);
        self.mcp_restarted_at.remove(&id);
        self.mcp_hints_cache.remove(&id);
        self.ministur_expanded_tools.remove(&id);
        self.ministur_scroll.remove(&id);
        self.ministur_scroll_spring.remove(&id);
        self.ministur_last_total_h.remove(&id);
        self.session_activity.remove(&id);
        self.pending_submits.remove(&id);
        self.queued_submits.remove(&id);
        self.answering_other.remove(&id);
        self.last_paste_at.remove(&id);
        self.open_tab_order.retain(|&candidate| candidate != id);
        if self.mcp_panel_session == Some(id) {
            self.ui.mcp_panel = None;
            self.mcp_panel_session = None;
        }
        if self.active_session == Some(id) {
            self.active_session = self
                .open_tab_order
                .first()
                .copied()
                .or_else(|| self.first_open_tab());
        }
        self.mark_state_dirty();
        self.sync_ui();
    }

    fn select_session(&mut self, id: SessionId) {
        let was_active = self.active_session == Some(id);
        let was_open = self.manager.session(id).is_some_and(|s| s.info.tab_open);
        if self.manager.reopen_tab(id) {
            self.active_session = Some(id);
            if !was_open || !was_active {
                self.mark_state_dirty();
            }
            if let Some(view) = self.views.get_mut(&id) {
                view.hashes.clear();
                view.cols = self.default_cols.max(1);
                view.rows = self.default_rows.max(1);
                if let Some(terminal) = self.manager.session(id).and_then(|s| s.terminal()) {
                    terminal.resize(view.cols, view.rows);
                }
            }
            self.sync_ui();
        }
    }

    fn restart_session(&mut self, id: SessionId) {
        let (cols, rows) = self
            .views
            .get(&id)
            .map(|v| (v.cols, v.rows))
            .unwrap_or((self.default_cols, self.default_rows));
        let config = TerminalConfig {
            cols: cols.max(1),
            lines: rows.max(1),
            cell_width: self.cell_width.max(1),
            cell_height: self.cell_height.max(1),
            scrollback: 10_000,
        };
        match self.manager.restart_with_config(id, config) {
            Ok(()) => {
                let view = self
                    .views
                    .entry(id)
                    .or_insert_with(|| TerminalView::new(id, cols, rows));
                view.cols = cols.max(1);
                view.rows = rows.max(1);
                view.hashes.clear();
                view.selection = None;
                view.scroll = 0;
        view.user_scrolled_up = false;
                self.ram_dismissed.remove(&id);
                self.active_session = Some(id);
                self.mark_state_dirty();
                self.sync_ui();
            }
            Err(error) => {
                if error != "oturum hâlâ çalışıyor" {
                    self.ui.toast = Some(Toast {
                        title: "Oturum yeniden başlatılamadı".into(),
                        body: Some(error),
                        tone: ToastTone::Error,
                    });
                }
            }
        }
    }

    fn request_app_close(&mut self) -> Effects {
        self.pending_termination = None;
        self.pending_mcp_apply = None;
        self.ui.context_menu = None;
        self.ui.mcp_panel = None;
        self.mcp_panel_session = None;
        self.ui.settings_panel = None;
        if self.manager.has_live_processes() {
            self.ui.confirm = Some(Confirm {
                title: "Miny kapatılsın mı?".into(),
                body: "Açık oturumların süreçleri kapatılacak.".into(),
                ok: "Kapat".into(),
                cancel: "Vazgeç".into(),
                destructive: true,
            });
            Effects::damage(DamageKind::Chrome)
        } else {
            self.remember_all_sessions();
            self.clean_exit_previous = true;
            self.exit_state_snapshot = Some(self.snapshot_persisted_state());
            self.manager.clear();
            self.views.clear();
            self.active_session = None;
            self.ui.confirm = None;
            self.sync_ui();
            Effects {
                damage: DamageKind::Chrome,
                exit_app: true,
                ..Effects::default()
            }
        }
    }

    fn first_open_tab(&self) -> Option<SessionId> {
        self.manager
            .sessions()
            .iter()
            .find(|s| s.info.tab_open)
            .map(|s| s.info.id)
    }

    fn reduce_hit(&mut self, hit: HitTarget, pointer_logical: (f32, f32)) -> Effects {
        match hit {
            HitTarget::WelcomeStart => {
                self.open_picker();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::WelcomeAgent(index) => {
                if let Some(agent) = AgentKind::from_index(index) {
                    self.ui.picker.agent = agent;
                    self.last_used_agent = agent;
                }
                self.open_picker();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::WelcomeResume(index) => {
                if let Some(saved) = self.recent_sessions.get(index).cloned() {
                    let agent = from_persisted_agent(saved.agent);
                    let config = self.terminal_config();
                    match self.manager.spawn_resumed_with_config(
                        agent,
                        PathBuf::from(&saved.cwd),
                        saved.title,
                        true,
                        Self::current_claude_resume_id(agent, &saved.cwd, saved.resume_id.clone()),
                        config,
                    ) {
                        SpawnOutcome::Started(id) => {
                            self.views.insert(
                                id,
                                TerminalView::new(id, self.default_cols, self.default_rows),
                            );
                            self.active_session = Some(id);
                            self.recent_sessions.remove(index);
                            self.sync_ui();
                        }
                        SpawnOutcome::NotFound { .. } => {
                            self.ui.toast = Some(Toast {
                                title: "Ajan bulunamadı".into(),
                                body: Some("Ajan PATH üzerinde bulunamadı.".into()),
                                tone: ToastTone::Error,
                            });
                        }
                    }
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::NewSession | HitTarget::NewTab => {
                self.open_picker();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::PickerAgent(i) => {
                if let Some(agent) = AgentKind::from_index(i) {
                    self.ui.picker.agent = agent;
                    self.last_used_agent = agent;
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::PickerFolder => {
                self.ui.picker.focus = PickerFocus::Folder;
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::PickerBrowse => {
                if !self.ui.picker.open || self.folder_dialog_open {
                    return Effects::damage(DamageKind::None);
                }
                let initial_dir =
                    pick_initial_folder(&self.ui.picker.folder_text, &self.recent_folders);
                self.folder_dialog_open = true;
                self.ui.picker.browse_open = true;
                Effects {
                    damage: DamageKind::Chrome,
                    open_folder_dialog: Some(initial_dir),
                    ..Effects::default()
                }
            }
            HitTarget::SearchBox => {
                self.ui.search_focused = true;
                self.ui.picker.open = false;
                self.ui.context_menu = None;
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::PickerRecent(i) => {
                if let Some(path) = self.recent_folders.get(i) {
                    self.ui.picker.folder_text = normalize_windows_folder_path(path);
                    self.ui.picker.focus = PickerFocus::Folder;
                    self.refresh_picker_validation();
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::PickerCancel | HitTarget::None => {
                self.ui.picker.open = false;
                self.ui.context_menu = None;
                self.ui.confirm = None;
                self.ui.mcp_panel = None;
                self.mcp_panel_session = None;
                self.ui.settings_panel = None;
                self.remote_app_qr = false;
                self.ui.remote_panel = None;
                self.pending_termination = None;
                self.pending_mcp_apply = None;
                if self.agy_popover_open || self.claude_popover_open || self.codex_popover_open {
                    self.agy_popover_open = false;
                    self.claude_popover_open = false;
                    self.codex_popover_open = false;
                    self.sync_ui();
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::PickerStart => {
                let check = validate_folder_path(&self.ui.picker.folder_text);
                match check {
                    FolderCheck::Valid(normalized) => {
                        self.ui.picker.folder_text = normalized.clone();
                        self.ui.picker.folder_validation = FolderValidation::Valid;
                        self.ui.picker.folder_hint = None;
                        self.last_used_agent = self.ui.picker.agent;
                        let folder = PathBuf::from(&normalized);
                        let agent = to_process_agent(self.ui.picker.agent);
                        if let Err(message) = self.spawn_managed(agent, folder, None) {
                            self.ui.toast = Some(Toast {
                                title: "Oturum başlatılamadı".into(),
                                body: Some(message),
                                tone: ToastTone::Error,
                            });
                        } else {
                            self.recent_folders.retain(|p| p != &normalized);
                            self.recent_folders.insert(0, normalized);
                            self.recent_folders.truncate(5);
                            self.mark_state_dirty();
                        }
                    }
                    other => {
                        let title = other.hint_tr().unwrap_or("Klasör bulunamadı");
                        let body = other
                            .normalized_path()
                            .map(str::to_owned)
                            .unwrap_or_else(|| "Mevcut bir klasör seçin veya yolu yazın.".into());
                        self.ui.picker.folder_validation = FolderValidation::Invalid;
                        self.ui.picker.folder_hint = Some(title.to_owned());
                        self.ui.picker.focus = PickerFocus::Folder;
                        self.ui.toast = Some(Toast {
                            title: title.into(),
                            body: Some(body),
                            tone: ToastTone::Warning,
                        });
                    }
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::Tab(i) => {
                if let Some(id_str) = self.ui.open_tabs.get(i).cloned()
                    && let Some(id) = SessionId::parse_ui_id(&id_str)
                {
                    self.tab_drag = Some(TabDragState {
                        ui_id: id_str.clone(),
                        press_x: pointer_logical.0,
                        active: false,
                    });
                    self.select_session(id);
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::TabClose(i) => {
                if let Some(id_str) = self.ui.open_tabs.get(i).cloned()
                    && let Some(id) = SessionId::parse_ui_id(&id_str)
                {
                    // Closing a tab ends the session and removes its sidebar row.
                    // The conversation stays resumable from the welcome screen.
                    self.terminate_session(id);
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SessionRow(id_str) => {
                if let Some(id) = SessionId::parse_ui_id(&id_str) {
                    self.select_session(id);
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SessionRowMenu(id_str) => {
                self.ui.context_menu = Some(ContextMenu {
                    session_id: id_str,
                    anchor: pointer_logical,
                    focused_item: None,
                });
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::ContextMenuOpenTab(id_str) => {
                if let Some(id) = SessionId::parse_ui_id(&id_str) {
                    self.select_session(id);
                }
                self.ui.context_menu = None;
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::RestartSession => {
                if let Some(id) = self.active_session {
                    self.restart_session(id);
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::ContextMenuRestart(id_str) => {
                if let Some(id) = SessionId::parse_ui_id(&id_str) {
                    self.restart_session(id);
                }
                self.ui.context_menu = None;
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::ContextMenuClose(id_str) => {
                self.pending_termination = SessionId::parse_ui_id(&id_str);
                self.pending_mcp_apply = None;
                self.ui.confirm = Some(Confirm {
                    title: "Oturum bitirilsin mi?".into(),
                    body: "Bu oturumun süreci kapatılacak.".into(),
                    ok: "Bitir".into(),
                    cancel: "Vazgeç".into(),
                    destructive: true,
                });
                self.ui.context_menu = None;
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::WindowClose => self.request_app_close(),
            HitTarget::ConfirmOk => {
                let remote_action = self.take_remote_action();
                self.ui.confirm = None;
                if let Some(action) = remote_action {
                    let now = crate::remote::now_ms();
                    if let Some(hub) = &mut self.remote {
                        match action {
                            crate::remote::RemoteConfirm::ShowCode => {}
                            crate::remote::RemoteConfirm::ApprovePairing => {
                                hub.approve(now);
                            }
                            crate::remote::RemoteConfirm::Revoke(id) => hub.revoke(id),
                        }
                    }
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else if let Some((id, selected)) = self.pending_mcp_apply.take() {
                    let count = selected.len();
                    match self.restart_session_with_continue(id, Some(selected)) {
                        Ok(notice) => {
                            self.mcp_restarted_at.insert(id, Instant::now());
                            self.refresh_mcp_hints_for_session(id);
                            self.ui.mcp_panel = None;
                            self.mcp_panel_session = None;
                            self.ui.toast = Some(Toast {
                                title: "MCP ayarları uygulandı".into(),
                                body: Some(notice.unwrap_or_else(|| {
                                    if count == 0 {
                                        "Oturum MCP'siz --continue ile yeniden başlatıldı.".into()
                                    } else {
                                        format!(
                                            "Oturum {count} MCP sunucusu ile --continue üzerinden yeniden başlatıldı."
                                        )
                                    }
                                })),
                                tone: ToastTone::Info,
                            });
                            self.sync_ui();
                        }
                        Err(err) => {
                            if let Some(panel) = &mut self.ui.mcp_panel {
                                panel.subtitle = format!("Yeniden başlatma başarısız: {err}");
                            }
                            self.ui.toast = Some(Toast {
                                title: "Oturum --continue ile yenilenemedi".into(),
                                body: Some(err),
                                tone: ToastTone::Error,
                            });
                        }
                    }
                    Effects::damage(DamageKind::Chrome)
                } else if let Some(id) = self.pending_termination.take() {
                    self.terminate_session(id);
                    Effects::damage(DamageKind::Chrome)
                } else {
                    self.remember_all_sessions();
                    self.clean_exit_previous = true;
                    self.exit_state_snapshot = Some(self.snapshot_persisted_state());
                    self.manager.clear();
                    self.views.clear();
                    self.active_session = None;
                    self.sync_ui();
                    Effects {
                        damage: DamageKind::Chrome,
                        exit_app: true,
                        ..Effects::default()
                    }
                }
            }
            HitTarget::ConfirmCancel => {
                let remote_action = self.take_remote_action();
                self.ui.confirm = None;
                if let Some(hub) = &mut self.remote {
                    match remote_action {
                        Some(crate::remote::RemoteConfirm::ApprovePairing) => {
                            hub.deny(crate::remote::now_ms());
                        }
                        Some(crate::remote::RemoteConfirm::ShowCode) => hub.cancel_pairing(),
                        _ => {}
                    }
                }
                self.pending_termination = None;
                self.pending_mcp_apply = None;
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::WindowMinimize => Effects {
                damage: DamageKind::None,
                minimize_window: true,
                ..Effects::default()
            },
            HitTarget::WindowMaximize => Effects {
                damage: DamageKind::Chrome,
                toggle_maximize: true,
                ..Effects::default()
            },
            HitTarget::TitleDrag => Effects {
                damage: DamageKind::None,
                drag_window: true,
                ..Effects::default()
            },
            HitTarget::QuotaChip(idx) => {
                let (now_epoch, _) = self.usage_clock();
                if idx == 0 {
                    let has_claude = usage_to_claude_popover(
                        self.usage.claude_quota.as_ref(),
                        now_epoch,
                        self.claude_from_cache,
                    )
                    .is_some();
                    self.agy_popover_open = false;
                    self.codex_popover_open = false;
                    if self.claude_popover_open {
                        self.claude_popover_open = false;
                    } else if has_claude {
                        self.claude_popover_open = true;
                    }
                } else if idx == 1 {
                    let has_codex =
                        usage_to_codex_popover(self.usage.codex.as_ref(), now_epoch).is_some();
                    self.agy_popover_open = false;
                    self.claude_popover_open = false;
                    if self.codex_popover_open {
                        self.codex_popover_open = false;
                    } else if has_codex {
                        self.codex_popover_open = true;
                    }
                } else {
                    let has_popover =
                        usage_to_agy_popover(self.usage.agy.as_ref(), now_epoch).is_some();
                    self.claude_popover_open = false;
                    self.codex_popover_open = false;
                    if self.agy_popover_open {
                        self.agy_popover_open = false;
                    } else if has_popover {
                        self.agy_popover_open = true;
                    }
                }
                let changed = self.sync_ui();
                Effects::damage(if changed {
                    DamageKind::Chrome
                } else {
                    DamageKind::None
                })
            }
            HitTarget::QuotaPopover => Effects::damage(DamageKind::None),
            HitTarget::QuotaProvider(idx) => {
                let mut damage = DamageKind::Chrome;
                if idx == 2 {
                    let (now_epoch, _) = self.usage_clock();
                    let has_popover =
                        usage_to_agy_popover(self.usage.agy.as_ref(), now_epoch).is_some();
                    self.claude_popover_open = false;
                    self.codex_popover_open = false;
                    if self.agy_popover_open {
                        self.agy_popover_open = false;
                    } else if has_popover {
                        self.agy_popover_open = true;
                    }
                    self.ui.quota_refreshing = true;
                    let _ = self.sync_ui();
                    return Effects {
                        damage,
                        refresh_agy_quota: true,
                        rescan_local_usage: true,
                        ..Effects::default()
                    };
                }
                // Claude (0): local rescan + optional on-demand hidden `/usage` probe (never periodic)
                if idx == 0 {
                    let probe = self.settings.claude_status_enabled
                        && self.settings.claude_probe_without_message;
                    if probe {
                        self.ui.claude_quota_probing = true;
                        self.claude_error_hint = None;
                    }
                    let changed = self.sync_ui();
                    if !changed && !probe {
                        damage = DamageKind::None;
                    }
                    return Effects {
                        damage,
                        refresh_claude_quota: probe,
                        rescan_local_usage: true,
                        ..Effects::default()
                    };
                }
                // Codex (1): toggle the window popover and rescan the local session files
                // (zero network, no subprocess).
                let (now_epoch, _) = self.usage_clock();
                let has_codex =
                    usage_to_codex_popover(self.usage.codex.as_ref(), now_epoch).is_some();
                self.agy_popover_open = false;
                self.claude_popover_open = false;
                if self.codex_popover_open {
                    self.codex_popover_open = false;
                } else if has_codex {
                    self.codex_popover_open = true;
                }
                if !self.sync_ui() {
                    damage = DamageKind::None;
                }
                Effects {
                    damage,
                    rescan_local_usage: true,
                    ..Effects::default()
                }
            }
            HitTarget::ThemeToggle(mode) | HitTarget::SettingsViewMode(mode) => {
                let mut next = from_ui_view_mode(mode);
                if next == PersistedViewMode::Ministur
                    && self
                        .active_session
                        .and_then(|id| self.manager.session(id))
                        .is_some_and(|session| session.info.agent == ProcessAgent::Shell)
                {
                    next = PersistedViewMode::Code;
                    self.ui.toast = Some(Toast {
                        title: "Ministür yalnızca ajan oturumlarında kullanılabilir".into(),
                        body: Some("Kabuk oturumunda Code görünümü açık kaldı.".into()),
                        tone: ToastTone::Info,
                    });
                }
                if self.settings.view_mode != next {
                    self.settings.view_mode = next;
                    self.mark_state_dirty();
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::McpButton => {
                if self.ui.mcp_panel.is_some() {
                    self.ui.mcp_panel = None;
                    self.mcp_panel_session = None;
                    self.pending_mcp_apply = None;
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else if self.open_mcp_panel_for_active() {
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::McpPanel => Effects::damage(DamageKind::None),
            HitTarget::McpServerToggle(idx) => {
                if let Some(panel) = &mut self.ui.mcp_panel
                    && let Some(srv) = panel.servers.get_mut(idx)
                {
                    srv.enabled = !srv.enabled;
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::McpCancel => {
                self.ui.mcp_panel = None;
                self.mcp_panel_session = None;
                self.pending_mcp_apply = None;
                self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::McpSave => {
                let Some(id) = self.mcp_panel_session else {
                    self.ui.mcp_panel = None;
                    return Effects::damage(DamageKind::Chrome);
                };
                let selected: Vec<String> = self
                    .ui
                    .mcp_panel
                    .as_ref()
                    .map(|p| {
                        p.servers
                            .iter()
                            .filter(|s| s.enabled)
                            .map(|s| s.name.clone())
                            .collect()
                    })
                    .unwrap_or_default();
                let body = if selected.is_empty() {
                    "Bu oturum yeniden başlatılacak (--continue ile devam eder). Tüm MCP sunucuları kapatılacak. Onaylıyor musun?".to_owned()
                } else {
                    format!(
                        "Bu oturum yeniden başlatılacak (--continue ile devam eder). {} MCP etkinleştirilecek: {}. Onaylıyor musun?",
                        selected.len(),
                        selected.join(", ")
                    )
                };
                self.pending_termination = None;
                self.pending_mcp_apply = Some((id, selected));
                self.ui.confirm = Some(Confirm {
                    title: "MCP değişiklikleri uygulansın mı?".into(),
                    body,
                    ok: "Onayla".into(),
                    cancel: "Vazgeç".into(),
                    destructive: false,
                });
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::BannerPrimary if self.update_banner_shown => {
                let Some(offer) = self.update_offer.clone() else {
                    return Effects::damage(DamageKind::None);
                };
                if self.update_installable {
                    self.update_phase = UpdatePhase::Downloading;
                    self.sync_ui();
                    Effects {
                        damage: DamageKind::Chrome,
                        start_update: Some(offer),
                        ..Effects::default()
                    }
                } else {
                    Effects {
                        damage: DamageKind::None,
                        open_url: Some(offer.page_url),
                        ..Effects::default()
                    }
                }
            }
            HitTarget::BannerSecondary if self.update_banner_shown => {
                self.update_dismissed = true;
                self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::BannerPrimary => {
                if let Some(id) = self.active_session {
                    match self.restart_session_with_continue(id, None) {
                        Ok(notice) => {
                            if let Some(msg) = notice {
                                self.ui.toast = Some(Toast {
                                    title: "Oturum yeniden başlatıldı".into(),
                                    body: Some(msg),
                                    tone: ToastTone::Info,
                                });
                            }
                        }
                        Err(err) => {
                            self.ui.toast = Some(Toast {
                                title: "Oturum devam ettirilemedi".into(),
                                body: Some(err),
                                tone: ToastTone::Error,
                            });
                        }
                    }
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::BannerSecondary => {
                if let Some(id) = self.active_session
                    && let Some(ram) = self.manager.session(id).and_then(|s| s.info.ram_bytes)
                {
                    let threshold = self.settings.ram_threshold_bytes();
                    let retrigger_25 = threshold.saturating_add(threshold / 4);
                    let next_trigger = if ram < retrigger_25 {
                        retrigger_25
                    } else {
                        u64::MAX
                    };
                    self.ram_dismissed.insert(id, (threshold, next_trigger));
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::Settings => {
                if self.ui.settings_panel.is_some() {
                    self.ui.settings_panel = None;
                } else {
                    self.ui.picker.open = false;
                    self.ui.context_menu = None;
                    self.ui.mcp_panel = None;
                    self.mcp_panel_session = None;
                    self.ui.search_focused = false;
                    self.ui.settings_panel = Some(self.build_settings_panel_data());
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::FeatureEntry(_) => {
                self.ui.picker.open = false;
                self.ui.context_menu = None;
                self.ui.mcp_panel = None;
                self.mcp_panel_session = None;
                self.ui.search_focused = false;
                self.ui.settings_panel = None;
                self.ui.remote_panel = Some(self.build_remote_panel());
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::RemoteGetApp => {
                self.remote_app_qr = !self.remote_app_qr;
                self.ui.remote_panel = Some(self.build_remote_panel());
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::RemoteClose => {
                self.remote_app_qr = false;
                self.ui.remote_panel = None;
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::RemotePanel => Effects::damage(DamageKind::None),
            HitTarget::SettingsClose => {
                self.ui.settings_panel = None;
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SettingsPanel => Effects::damage(DamageKind::None),
            HitTarget::SettingsColorTheme(color_theme) => {
                let persisted = from_ui_color_theme(color_theme);
                if self.settings.theme != persisted {
                    self.settings.theme = persisted;
                    self.ui.color_theme = color_theme;
                    self.motion.set_color_theme(color_theme);
                    self.clear_all_hashes();
                    self.mark_state_dirty();
                    self.refresh_open_settings_panel();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::Toast => {
                if self.ui.toast.is_some() {
                    self.ui.toast = None;
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::SettingsRamStep(delta) => {
                if self.settings.step_ram_threshold(delta) {
                    self.mark_state_dirty();
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::SettingsToggleRestore => {
                self.settings.restore_sessions_on_startup =
                    !self.settings.restore_sessions_on_startup;
                self.mark_state_dirty();
                self.refresh_open_settings_panel();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SettingsFontStep(delta) => {
                if self.settings.step_font_scale(delta) {
                    self.mark_state_dirty();
                    self.clear_all_hashes();
                    self.refresh_open_settings_panel();
                    Effects {
                        damage: DamageKind::Chrome,
                        terminal_font_scale_changed: true,
                        ..Effects::default()
                    }
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::SettingsToggleClaudeStatus => {
                let next = !self.settings.claude_status_enabled;
                self.settings.claude_status_enabled = next;
                self.manager.set_claude_status_enabled(next);
                if !next {
                    self.ui.claude_quota_probing = false;
                }
                self.mark_state_dirty();
                self.refresh_open_settings_panel();
                Effects {
                    damage: DamageKind::Chrome,
                    claude_status_changed: Some(next),
                    ..Effects::default()
                }
            }
            HitTarget::SettingsToggleClaudeProbe => {
                if !self.settings.claude_status_enabled {
                    return Effects::damage(DamageKind::None);
                }
                self.settings.claude_probe_without_message =
                    !self.settings.claude_probe_without_message;
                self.mark_state_dirty();
                self.refresh_open_settings_panel();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SettingsQuotaDisplayMode(mode) => {
                let persisted = to_persisted_quota_display_mode(mode);
                if self.settings.quota_display_mode != persisted {
                    self.settings.quota_display_mode = persisted;
                    self.ui.quota_display_mode = mode;
                    self.mark_state_dirty();
                    self.refresh_open_settings_panel();
                    let _ = self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::SettingsToggleAgyAutoRefresh => {
                self.settings.agy_auto_refresh_on_startup =
                    !self.settings.agy_auto_refresh_on_startup;
                self.mark_state_dirty();
                self.refresh_open_settings_panel();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SettingsTool(index) => {
                let installed = index < 3 && tool_installed_flags()[index as usize];
                let path = if installed {
                    [ProcessAgent::Claude, ProcessAgent::Codex, ProcessAgent::Agy]
                        .get(index as usize)
                        .and_then(|a| a.command())
                        .and_then(|(name, env_var)| ade_sessions::resolve_agent_executable(name, env_var))
                } else {
                    None
                };
                let Some((agent, script)) = tool_script(index, path.as_deref()) else {
                    return Effects::damage(DamageKind::None);
                };
                let cwd = std::env::var_os("USERPROFILE")
                    .map(PathBuf::from)
                    .unwrap_or_else(|| PathBuf::from("."));
                let config = self.terminal_config();
                match self.manager.spawn_fake_with_config(
                    ProcessAgent::Shell,
                    cwd,
                    "powershell.exe",
                    ["-NoLogo", "-NoExit", "-Command", script.as_str()]
                        .map(Into::into)
                        .to_vec(),
                    config,
                ) {
                    Ok(id) => {
                        self.views.insert(
                            id,
                            TerminalView::new(id, self.default_cols, self.default_rows),
                        );
                        self.active_session = Some(id);
                        self.ui.settings_panel = None;
                        self.ui.toast = Some(Toast {
                            title: format!(
                                "{} {}",
                                agent.label(),
                                if installed { "girişi" } else { "kurulumu" }
                            ),
                            body: Some("Adımlar yeni bir kabuk oturumunda çalışıyor.".into()),
                            tone: ToastTone::Info,
                        });
                        self.mark_state_dirty();
                        self.sync_ui();
                    }
                    Err(msg) => {
                        self.ui.toast = Some(Toast {
                            title: "Oturum başlatılamadı".into(),
                            body: Some(msg),
                            tone: ToastTone::Error,
                        });
                    }
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SettingsRemoteToggle => {
                self.settings.remote_enabled = !self.settings.remote_enabled;
                self.set_remote_enabled(self.settings.remote_enabled);
                self.mark_state_dirty();
                self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SettingsRemoteAction => {
                let now = crate::remote::now_ms();
                if let Some(hub) = &mut self.remote {
                    if let Some((id, name, _)) = hub.paired_device() {
                        self.pending_remote = Some(crate::remote::RemoteConfirm::Revoke(id));
                        self.ui.confirm = Some(Confirm {
                            title: REMOTE_REVOKE_TITLE.into(),
                            body: format!("\"{name}\" artık bu bilgisayara bağlanamaz. Tekrar bağlamak için yeniden eşleştirmen gerekir."),
                            ok: "Kaldır".into(),
                            cancel: "Vazgeç".into(),
                            destructive: true,
                        });
                    } else if hub.relay.pairing_active(now) {
                        hub.cancel_pairing();
                        if self.remote_confirm_is_open() {
                            self.ui.confirm = None;
                        }
                        self.pending_remote = None;
                    } else if hub.start_pairing(now) {
                        // With the pop-up open it shows the code itself; Settings uses a dialog.
                        if self.ui.remote_panel.is_none()
                            && let Some(code) = hub.code_text(now).map(str::to_owned)
                        {
                            self.pending_remote = Some(crate::remote::RemoteConfirm::ShowCode);
                            self.ui.confirm = Some(Confirm {
                                title: REMOTE_CODE_TITLE.into(),
                                body: format!(
                                    "Telefondaki Miny uygulamasında şu kodu gir (2 dakika geçerli):\n\n{code}"
                                ),
                                ok: "Tamam".into(),
                                cancel: "İptal".into(),
                                destructive: false,
                            });
                        }
                    }
                }
                self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SettingsToggleFinishSound => {
                self.settings.finish_sound = !self.settings.finish_sound;
                if self.settings.finish_sound {
                    // Preview the sound when it is switched on.
                    self.last_sound_at = None;
                    self.request_finish_sound(Instant::now());
                }
                self.mark_state_dirty();
                self.refresh_open_settings_panel();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SettingsToggleMascots => {
                self.settings.ministur_mascots = !self.settings.ministur_mascots;
                self.mascot_phase = 0;
                self.next_mascot_tick = None;
                self.last_mascot_step_at = None;
                self.last_mascot_dirty_rect = None;
                self.mascot_walker = MascotWalker::new();
                self.mark_state_dirty();
                self.refresh_open_settings_panel();
                self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::SettingsScrollSpeedStep(delta) => {
                if self.settings.step_scroll_speed(delta) {
                    self.mark_state_dirty();
                    self.refresh_open_settings_panel();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::ScrollThumb => self.begin_scrollbar_drag(pointer_logical.1, false),
            HitTarget::ScrollTrack => self.begin_scrollbar_drag(pointer_logical.1, true),
            HitTarget::MinisturMascot => {
                if self.settings.ministur_mascots {
                    self.mascot_walker.trigger_pet();
                    let now = Instant::now();
                    self.last_mascot_step_at = Some(now);
                    self.next_mascot_tick = self
                        .mascot_walker
                        .next_step_delay(self.motion.reduced_motion)
                        .map(|d| now + d);
                    self.ui.motion.mascot_pose = self.mascot_walker.pose();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::MinisturAttachmentRemove(idx) => {
                if idx < self.ministur_attachments.len() {
                    self.ministur_attachments.remove(idx);
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::MinisturSend => {
                let dmg = self.submit_ministur_input();
                Effects::damage(dmg)
            }
            HitTarget::TerminalScrollBottom => {
                if self.scroll_active_to_bottom() {
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::MinisturToolToggle(tool_id) => {
                if let Some(sid) = self.active_session {
                    let set = self.ministur_expanded_tools.entry(sid).or_default();
                    if !set.remove(&tool_id) {
                        set.insert(tool_id);
                    }
                    self.sync_ui();
                    Effects::damage(DamageKind::Chrome)
                } else {
                    Effects::damage(DamageKind::None)
                }
            }
            HitTarget::MinisturQuick(idx) => {
                if let (Some(sid), Some(text)) = (self.active_session, QUICK_REPLIES.get(idx))
                    && self.remote_submit(&sid.as_ui_id(), text).is_err()
                {
                    self.ui.toast = Some(Toast {
                        title: "Mesaj gönderilemedi".into(),
                        body: Some("Oturum şu an hazır değil; biraz sonra tekrar dene.".into()),
                        tone: ToastTone::Warning,
                    });
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::MinisturCancelQueued => {
                if let Some(sid) = self.active_session {
                    self.cancel_queued(sid);
                    self.sync_ui();
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::MinisturModel => {
                // The agent's own picker is the source of truth for models and effort levels: ask
                // for it (like typing `/model`) without touching the draft in the composer. The
                // numbered menu then shows up as a choice card.
                if let Some(sid) = self.active_session
                    && let Err(e) = self.remote_submit(&sid.as_ui_id(), "/model")
                {
                    self.ui.toast = Some(Toast {
                        title: "Model menüsü açılamadı".into(),
                        body: Some("Oturum şu an hazır değil; biraz sonra tekrar dene.".into()),
                        tone: ToastTone::Warning,
                    });
                    let _ = e;
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::MinisturChoice(idx) => {
                let number = u8::try_from(idx + 1).unwrap_or(0);
                let Some(sid) = self.active_session else {
                    return Effects::damage(DamageKind::None);
                };
                let Some(session) = self.manager.session(sid) else {
                    return Effects::damage(DamageKind::None);
                };
                let screen = live_screen(session);
                // Only press a digit that really is on the menu right now (a stale click is a no-op).
                let prompt = crate::prompt_screen::parse_choice_prompt(&screen);
                let option = prompt.as_ref().and_then(|p| p.options.iter().find(|o| o.number == number).cloned());
                if let (Some(option), Some(prompt)) = (option, prompt)
                    && !self.pending_submits.contains_key(&sid)
                    && self.press_menu_option(sid, &prompt, number)
                {
                    if option.other {
                        self.answering_other.insert(sid, None);
                        self.ui.toast = Some(Toast {
                            title: "Yanıtını yaz".into(),
                            body: Some("Aşağıdaki kutuya yaz ve Enter'a bas.".into()),
                            tone: ToastTone::Info,
                        });
                    }
                    self.sync_ui();
                }
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::MinisturApproveAllow => {
                self.write_active_input(b"y\r");
                self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::MinisturApproveAlways => {
                self.write_active_input(b"a\r");
                self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            HitTarget::MinisturApproveDeny => {
                self.write_active_input(b"n\r");
                self.sync_ui();
                Effects::damage(DamageKind::Chrome)
            }
            _ => Effects::damage(DamageKind::None),
        }
    }

    fn reduce_key(&mut self, key: AppKey, text: Option<&str>, mods: KeyMods) -> Effects {
        let ministur_active = self.ministur_view_active()
            && !self.ui.picker.open
            && self.ui.confirm.is_none()
            && self.ui.settings_panel.is_none()
            && self.ui.mcp_panel.is_none()
            && self
                .active_session
                .and_then(|id| self.manager.session(id))
                .is_some_and(|session| session.info.agent != ProcessAgent::Shell);
        if ministur_active {
            // Windows AltGr (`Ctrl+Alt` + printable non-control char like `@`, `{`, `}`, `[`, `]`, `\`, `€`, `|`)
            if mods.ctrl
                && mods.alt
                && let Some(value) =
                    text.filter(|v| !v.is_empty() && !v.chars().any(char::is_control))
            {
                self.ministur_insert_text(value);
                self.sync_ui();
                return Effects::damage(DamageKind::Chrome);
            }
            if mods.ctrl && !mods.alt {
                if matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("v")) {
                    return Effects {
                        damage: DamageKind::Chrome,
                        request_paste: true,
                        ..Effects::default()
                    };
                }
                if matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("a")) && !mods.shift {
                    self.ministur_select_all();
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                if !mods.shift {
                    let kill = if matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("u")) {
                        Some(self.ministur_kill_line(false))
                    } else if matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("k")) {
                        Some(self.ministur_kill_line(true))
                    } else if matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("w")) {
                        Some(self.ministur_delete_prev_word())
                    } else {
                        None
                    };
                    if let Some(changed) = kill {
                        if changed {
                            self.sync_ui();
                            return Effects::damage(DamageKind::Chrome);
                        }
                        return Effects::damage(DamageKind::None);
                    }
                }
                if matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("z")) && !mods.shift {
                    if self.ministur_undo_last() {
                        self.sync_ui();
                        return Effects::damage(DamageKind::Chrome);
                    }
                    return Effects::damage(DamageKind::None);
                }
                if matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("c"))
                    && !mods.shift
                    && let Some(sel) = self.ministur_selected_text()
                {
                    return Effects {
                        damage: DamageKind::None,
                        copy_text: Some(sel),
                        ..Effects::default()
                    };
                }
                if matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("c"))
                    && !mods.shift
                    && self.ministur_selection_range().is_none()
                {
                    // No selection: Ctrl+C is the agent's interrupt.
                    return Effects {
                        damage: DamageKind::None,
                        forward_terminal_key: true,
                        ..Effects::default()
                    };
                }
                if matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("x"))
                    && !mods.shift
                    && let Some(sel) = self.ministur_cut_selection()
                {
                    self.sync_ui();
                    return Effects {
                        damage: DamageKind::Chrome,
                        copy_text: Some(sel),
                        ..Effects::default()
                    };
                }
            }
            // With an empty composer these keys belong to the agent TUI (answer a prompt, interrupt,
            // cycle the permission mode), so they are forwarded instead of swallowed.
            let composer_empty =
                self.ministur_input.is_empty() && self.ministur_attachments.is_empty();
            let forward = Effects {
                damage: DamageKind::None,
                forward_terminal_key: true,
                ..Effects::default()
            };
            match key {
                AppKey::Enter if composer_empty && !mods.ctrl && !mods.shift && !mods.alt => {
                    return forward;
                }
                AppKey::Escape if composer_empty && !mods.ctrl && !mods.alt => {
                    return forward;
                }
                AppKey::Tab if mods.shift && !mods.ctrl && !mods.alt => {
                    return forward;
                }
                AppKey::Enter if (mods.ctrl || mods.shift) && !mods.alt => {
                    self.ministur_insert_text("\n");
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                AppKey::Enter if !mods.alt => {
                    let dmg = self.submit_ministur_input();
                    return Effects::damage(dmg);
                }
                AppKey::Backspace if mods.ctrl || mods.alt => {
                    if self.ministur_delete_prev_word() {
                        self.sync_ui();
                        return Effects::damage(DamageKind::Chrome);
                    }
                    return Effects::damage(DamageKind::None);
                }
                AppKey::Backspace => {
                    if self.ministur_backspace() {
                        self.sync_ui();
                        return Effects::damage(DamageKind::Chrome);
                    }
                    return Effects::damage(DamageKind::None);
                }
                AppKey::Delete if mods.ctrl || mods.alt => {
                    if self.ministur_delete_next_word() {
                        self.sync_ui();
                        return Effects::damage(DamageKind::Chrome);
                    }
                    return Effects::damage(DamageKind::None);
                }
                AppKey::Delete => {
                    if self.ministur_delete_forward() {
                        self.sync_ui();
                        return Effects::damage(DamageKind::Chrome);
                    }
                    return Effects::damage(DamageKind::None);
                }
                AppKey::Left if !mods.alt => {
                    self.ministur_move_left(mods.ctrl, mods.shift);
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                AppKey::Right if !mods.alt => {
                    self.ministur_move_right(mods.ctrl, mods.shift);
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                AppKey::Up if !mods.alt && !self.ministur_input.is_empty() => {
                    if mods.ctrl {
                        self.ministur_set_cursor(0, mods.shift);
                    } else {
                        self.ministur_move_vertical(false, mods.shift);
                    }
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                AppKey::Down if !mods.alt && !self.ministur_input.is_empty() => {
                    if mods.ctrl {
                        self.ministur_set_cursor(usize::MAX, mods.shift);
                    } else {
                        self.ministur_move_vertical(true, mods.shift);
                    }
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                AppKey::Home if !mods.ctrl && !mods.alt => {
                    self.ministur_move_line_home(mods.shift);
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                AppKey::End if !mods.ctrl && !mods.alt => {
                    self.ministur_move_line_end(mods.shift);
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                AppKey::Space if !mods.ctrl && !mods.alt => {
                    self.ministur_insert_text(" ");
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                AppKey::Char(_) if !mods.ctrl && !mods.alt => {
                    if let Some(value) = text.filter(|value| !value.chars().any(char::is_control)) {
                        self.ministur_insert_text(value);
                        self.sync_ui();
                        return Effects::damage(DamageKind::Chrome);
                    }
                }
                AppKey::PageUp if !mods.ctrl && !mods.alt => {
                    if let Some(sid) = self.active_session {
                        let page = (self.last_content_rect.h * 0.80).max(160.0);
                        return self.apply_ministur_scroll_delta(sid, page);
                    }
                }
                AppKey::PageDown if !mods.ctrl && !mods.alt => {
                    if let Some(sid) = self.active_session {
                        let page = (self.last_content_rect.h * 0.80).max(160.0);
                        return self.apply_ministur_scroll_delta(sid, -page);
                    }
                }
                AppKey::Home if mods.ctrl && !mods.alt => {
                    if let Some(sid) = self.active_session {
                        let max_scroll = if let MainContent::Ministur(data) = &self.ui.content {
                            compute_ministur_scroll_metrics_approx(
                                self.last_content_rect,
                                data,
                                None,
                            )
                            .1
                            .max_offset()
                        } else {
                            0.0
                        };
                        let cur = self.ministur_scroll.get(&sid).copied().unwrap_or(0.0);
                        return self.apply_ministur_scroll_delta(sid, max_scroll - cur);
                    }
                }
                AppKey::End if mods.ctrl && !mods.alt => {
                    if self.scroll_active_to_bottom() {
                        return Effects::damage(DamageKind::Chrome);
                    }
                    return Effects::damage(DamageKind::None);
                }
                _ => {}
            }
        }
        if self.active_session.is_none() && matches!(&key, AppKey::Left | AppKey::Right) {
            self.open_picker();
            let len = AgentKind::ALL.len();
            let index = self.ui.picker.agent.index();
            let next = if key == AppKey::Right {
                (index + 1) % len
            } else {
                (index + len - 1) % len
            };
            self.ui.picker.agent = AgentKind::from_index(next).unwrap_or(AgentKind::Claude);
            return Effects::damage(DamageKind::Chrome);
        }
        if self.active_session.is_none() && key == AppKey::Enter && !self.ui.picker.open {
            self.open_picker();
            return self.reduce_hit(HitTarget::PickerStart, (0.0, 0.0));
        }
        if self.ui.confirm.is_some() {
            return match key {
                AppKey::Escape => self.reduce_hit(HitTarget::ConfirmCancel, (0.0, 0.0)),
                AppKey::Enter => self.reduce_hit(HitTarget::ConfirmOk, (0.0, 0.0)),
                _ => Effects::damage(DamageKind::None),
            };
        }

        if self.ui.remote_panel.is_some() {
            return match key {
                AppKey::Escape => self.reduce_hit(HitTarget::RemoteClose, (0.0, 0.0)),
                _ => Effects::damage(DamageKind::None),
            };
        }

        if self.ui.settings_panel.is_some() {
            return match key {
                AppKey::Escape => self.reduce_hit(HitTarget::SettingsClose, (0.0, 0.0)),
                _ => Effects::damage(DamageKind::None),
            };
        }

        if self.ui.mcp_panel.is_some() {
            return match key {
                AppKey::Escape => self.reduce_hit(HitTarget::McpCancel, (0.0, 0.0)),
                AppKey::Enter => self.reduce_hit(HitTarget::McpSave, (0.0, 0.0)),
                _ => Effects::damage(DamageKind::None),
            };
        }

        if self.ui.context_menu.is_some() && key == AppKey::Escape {
            self.ui.context_menu = None;
            return Effects::damage(DamageKind::Chrome);
        }

        if (self.agy_popover_open || self.claude_popover_open || self.codex_popover_open)
            && key == AppKey::Escape
        {
            self.agy_popover_open = false;
            self.claude_popover_open = false;
            self.codex_popover_open = false;
            self.sync_ui();
            return Effects::damage(DamageKind::Chrome);
        }

        if mods.ctrl
            && !mods.shift
            && !mods.alt
            && matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("m"))
            && !self.ui.picker.open
            && !self.ui.search_focused
        {
            return self.reduce_hit(HitTarget::McpButton, (0.0, 0.0));
        }

        if self.ui.picker.open && !self.ui.search_focused {
            if mods.ctrl
                && !mods.alt
                && self.ui.picker.focus == PickerFocus::Folder
                && matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("v"))
            {
                return Effects {
                    damage: DamageKind::Chrome,
                    request_paste: true,
                    ..Effects::default()
                };
            }
            match key {
                AppKey::Tab => {
                    let order = [
                        PickerFocus::Agent,
                        PickerFocus::Folder,
                        PickerFocus::Browse,
                        PickerFocus::Start,
                        PickerFocus::Cancel,
                    ];
                    let pos = order
                        .iter()
                        .position(|&f| f == self.ui.picker.focus)
                        .unwrap_or(0);
                    let next = if mods.shift {
                        (pos + order.len() - 1) % order.len()
                    } else {
                        (pos + 1) % order.len()
                    };
                    self.ui.picker.focus = order[next];
                }
                AppKey::Left | AppKey::Right => {
                    let len = AgentKind::ALL.len();
                    let index = self.ui.picker.agent.index();
                    let next = if key == AppKey::Right {
                        (index + 1) % len
                    } else {
                        (index + len - 1) % len
                    };
                    let agent = AgentKind::from_index(next).unwrap_or(AgentKind::Claude);
                    self.ui.picker.agent = agent;
                    self.last_used_agent = agent;
                }
                AppKey::Escape => {
                    self.ui.picker.open = false;
                }
                AppKey::Enter if self.ui.picker.focus == PickerFocus::Browse => {
                    return self.reduce_hit(HitTarget::PickerBrowse, (0.0, 0.0));
                }
                AppKey::Enter if self.ui.picker.focus == PickerFocus::Cancel => {
                    return self.reduce_hit(HitTarget::PickerCancel, (0.0, 0.0));
                }
                AppKey::Enter => {
                    return self.reduce_hit(HitTarget::PickerStart, (0.0, 0.0));
                }
                AppKey::Backspace if self.ui.picker.focus == PickerFocus::Folder => {
                    self.ui.picker.folder_text.pop();
                    self.refresh_picker_validation();
                }
                AppKey::Space if self.ui.picker.focus == PickerFocus::Folder => {
                    self.ui.picker.folder_text.push(' ');
                    self.refresh_picker_validation();
                }
                _ if self.ui.picker.focus == PickerFocus::Folder && !mods.ctrl && !mods.alt => {
                    if let Some(t) = text
                        && !t.chars().any(char::is_control)
                    {
                        self.ui.picker.folder_text.push_str(t);
                        self.refresh_picker_validation();
                    }
                }
                _ => {}
            }
            return Effects::damage(DamageKind::Chrome);
        }

        if mods.ctrl
            && !mods.alt
            && matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("t"))
        {
            self.open_picker();
            return Effects::damage(DamageKind::Chrome);
        }

        if mods.ctrl
            && !mods.alt
            && matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("k"))
        {
            self.ui.search_focused = true;
            self.ui.picker.open = false;
            self.ui.context_menu = None;
            return Effects::damage(DamageKind::Chrome);
        }

        if mods.ctrl
            && !mods.shift
            && !mods.alt
            && matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("r"))
        {
            self.ui.quota_refreshing = true;
            let probe_claude = self.settings.claude_status_enabled
                && self.settings.claude_probe_without_message;
            if probe_claude {
                self.ui.claude_quota_probing = true;
                self.claude_error_hint = None;
            }
            return Effects {
                damage: DamageKind::Chrome,
                refresh_agy_quota: true,
                refresh_claude_quota: probe_claude,
                rescan_local_usage: true,
                ..Effects::default()
            };
        }

        if mods.ctrl
            && mods.shift
            && !mods.alt
            && matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("w"))
        {
            if let Some(id) = self.active_session {
                self.pending_termination = Some(id);
                self.pending_mcp_apply = None;
                self.ui.confirm = Some(Confirm {
                    title: "Oturum bitirilsin mi?".into(),
                    body: "Bu oturumun süreci kapatılacak.".into(),
                    ok: "Bitir".into(),
                    cancel: "Vazgeç".into(),
                    destructive: true,
                });
                return Effects::damage(DamageKind::Chrome);
            }
            return Effects::damage(DamageKind::None);
        }

        if mods.ctrl && key == AppKey::Tab {
            let open: Vec<SessionId> = self
                .manager
                .sessions()
                .iter()
                .filter(|s| s.info.tab_open)
                .map(|s| s.info.id)
                .collect();
            if !open.is_empty() {
                let at = self
                    .active_session
                    .and_then(|id| open.iter().position(|&candidate| candidate == id))
                    .unwrap_or(0);
                let next = if mods.shift {
                    (at + open.len() - 1) % open.len()
                } else {
                    (at + 1) % open.len()
                };
                self.select_session(open[next]);
                return Effects::damage(DamageKind::Chrome);
            }
            return Effects::damage(DamageKind::None);
        }

        if self.ui.search_focused {
            match search_action(&key) {
                SearchAction::Escape => {
                    self.ui.search_text.clear();
                    self.ui.search_focused = false;
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                SearchAction::Enter => {
                    if let Some(id_str) = self.ui.sessions.first().map(|e| e.id.clone())
                        && let Some(id) = SessionId::parse_ui_id(&id_str)
                    {
                        self.select_session(id);
                    }
                    self.ui.search_focused = false;
                    return Effects::damage(DamageKind::Chrome);
                }
                SearchAction::Backspace => {
                    self.ui.search_text.pop();
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                SearchAction::Space => {
                    self.ui.search_text.push(' ');
                    self.sync_ui();
                    return Effects::damage(DamageKind::Chrome);
                }
                SearchAction::Text => {
                    if let Some(t) = text
                        && !t.chars().any(char::is_control)
                    {
                        self.ui.search_text.push_str(t);
                        self.sync_ui();
                        return Effects::damage(DamageKind::Chrome);
                    }
                    return Effects::damage(DamageKind::None);
                }
                SearchAction::Ignore => return Effects::damage(DamageKind::None),
            }
        }

        if mods.ctrl
            && !mods.alt
            && matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("v"))
        {
            if self
                .active_session
                .and_then(|id| self.manager.session(id))
                .is_some_and(|s| s.info.tab_open && s.terminal().is_some())
            {
                return Effects {
                    damage: DamageKind::Terminal,
                    request_paste: true,
                    ..Effects::default()
                };
            }
            return Effects::damage(DamageKind::None);
        }

        if mods.ctrl
            && mods.shift
            && !mods.alt
            && matches!(&key, AppKey::Char(c) if c.eq_ignore_ascii_case("c"))
        {
            if let Some(text) = self.copy_active_selection() {
                return Effects {
                    damage: DamageKind::None,
                    copy_text: Some(text),
                    ..Effects::default()
                };
            }
            return Effects::damage(DamageKind::None);
        }

        let has_open_terminal = self
            .active_session
            .and_then(|id| self.manager.session(id))
            .is_some_and(|s| s.info.tab_open && s.terminal().is_some());
        if has_open_terminal {
            // Code-view keyboard scrollback shortcuts (`Shift+PageUp/Down`, `Ctrl+Home/End`,
            // and `PageUp/Down` while already browsing scrollback history). Never intercepts `ALT_SCREEN`.
            if !mods.alt
                && let Some(id) = self.active_session
                && let Some(terminal) = self.manager.session(id).and_then(|s| s.terminal())
            {
                let (mode, history, visible, cur_offset) = {
                    let t = terminal.term.lock();
                    (
                        *t.mode(),
                        t.grid().history_size(),
                        t.screen_lines(),
                        t.grid().display_offset(),
                    )
                };
                if !mode.contains(TermMode::ALT_SCREEN) {
                    let page = visible.saturating_sub(1).max(1) as f32;
                    let had_chip = self.ui.terminal_scroll_offset > 0;
                    let in_history = cur_offset > 0
                        || self.views.get(&id).is_some_and(|v| v.user_scrolled_up);
                    match key {
                        AppKey::PageUp if mods.shift && !mods.ctrl => {
                            return self.apply_code_scroll_delta(
                                id, page, history, visible, cur_offset, had_chip,
                            );
                        }
                        AppKey::PageDown if mods.shift && !mods.ctrl => {
                            return self.apply_code_scroll_delta(
                                id, -page, history, visible, cur_offset, had_chip,
                            );
                        }
                        AppKey::PageUp
                            if !mods.shift
                                && !mods.ctrl
                                && !mode.intersects(TermMode::MOUSE_MODE)
                                && in_history =>
                        {
                            return self.apply_code_scroll_delta(
                                id, page, history, visible, cur_offset, had_chip,
                            );
                        }
                        AppKey::PageDown
                            if !mods.shift
                                && !mods.ctrl
                                && !mode.intersects(TermMode::MOUSE_MODE)
                                && in_history =>
                        {
                            return self.apply_code_scroll_delta(
                                id, -page, history, visible, cur_offset, had_chip,
                            );
                        }
                        AppKey::Home if mods.ctrl && !mods.shift && history > 0 => {
                            let dmg = self.apply_exact_scroll_offset(history as f32);
                            return Effects::damage(dmg);
                        }
                        AppKey::End if mods.ctrl && !mods.shift && (in_history || history > 0) => {
                            let changed = self.scroll_active_to_bottom();
                            return Effects::damage(if changed {
                                DamageKind::Chrome
                            } else {
                                DamageKind::None
                            });
                        }
                        _ => {}
                    }
                }
            }
            // Code-view paste+Enter guard: if Enter arrives within `submit_cr_delay` of a paste
            // into an agent TUI, defer `\r` to a separate write so it doesn't fuse with the paste.
            if key == AppKey::Enter
                && !mods.ctrl
                && !mods.shift
                && !mods.alt
                && self.active_is_agent_session()
                && let Some(id) = self.active_session
                && let Some(&pasted_at) = self.last_paste_at.get(&id)
            {
                let now = self.activity_now();
                let due = pasted_at + self.submit_cr_delay;
                if now < due {
                    self.pending_submits
                        .insert(id, PendingSubmit::WaitingForCr { send_cr_at: due, hold: false });
                    return Effects::damage(DamageKind::Terminal);
                }
            }
            Effects {
                damage: DamageKind::Terminal,
                forward_terminal_key: true,
                ..Effects::default()
            }
        } else {
            Effects::damage(DamageKind::None)
        }
    }

    fn copy_active_selection(&self) -> Option<String> {
        let id = self.active_session?;
        let session = self.manager.session(id)?;
        if !session.info.tab_open {
            return None;
        }
        let terminal = session.terminal()?;
        let ((y0, x0), (y1, x1)) = self.views.get(&id)?.selection?;
        let t = terminal.term.lock();
        let mut out = String::new();
        for y in y0.min(y1)..=y0.max(y1) {
            let (start, end) = if (y0, x0) <= (y1, x1) {
                ((y0, x0), (y1, x1))
            } else {
                ((y1, x1), (y0, x0))
            };
            let a = if y == start.0 { start.1 } else { 0 };
            let b = if y == end.0 {
                end.1
            } else {
                t.columns().saturating_sub(1)
            };
            for x in a..=b {
                let c = t.grid()[Line(y)][Column(x)].c;
                if c != '\0' {
                    out.push(c);
                }
            }
            if y < y1.max(y0) {
                out.push('\n');
            }
        }
        Some(out)
    }

    fn ministur_clamp_cursor(&mut self) {
        let len = self.ministur_input.len();
        let mut cur = self.ministur_cursor.min(len);
        while cur > 0 && !self.ministur_input.is_char_boundary(cur) {
            cur -= 1;
        }
        self.ministur_cursor = cur;
        if let Some(mut anchor) = self.ministur_selection_anchor {
            anchor = anchor.min(len);
            while anchor > 0 && !self.ministur_input.is_char_boundary(anchor) {
                anchor -= 1;
            }
            self.ministur_selection_anchor = (anchor != cur).then_some(anchor);
        }
    }

    fn ministur_selection_range(&self) -> Option<(usize, usize)> {
        let len = self.ministur_input.len();
        let cur = self.ministur_cursor.min(len);
        let anchor = self.ministur_selection_anchor?.min(len);
        if anchor == cur
            || !self.ministur_input.is_char_boundary(cur)
            || !self.ministur_input.is_char_boundary(anchor)
        {
            return None;
        }
        Some(if anchor < cur {
            (anchor, cur)
        } else {
            (cur, anchor)
        })
    }

    fn ministur_push_undo(&mut self) {
        const MAX_UNDO: usize = 64;
        if self.ministur_undo.len() >= MAX_UNDO {
            self.ministur_undo.remove(0);
        }
        self.ministur_undo
            .push((self.ministur_input.clone(), self.ministur_cursor));
    }

    fn ministur_delete_selection_inner(&mut self) -> bool {
        let Some((start, end)) = self.ministur_selection_range() else {
            return false;
        };
        self.ministur_input.drain(start..end);
        self.ministur_cursor = start;
        self.ministur_selection_anchor = None;
        true
    }

    fn ministur_insert_text(&mut self, value: &str) {
        if value.is_empty() {
            return;
        }
        self.ministur_clamp_cursor();
        self.ministur_push_undo();
        let _ = self.ministur_delete_selection_inner();
        let pos = self.ministur_cursor;
        self.ministur_input.insert_str(pos, value);
        self.ministur_cursor = pos + value.len();
        self.ministur_selection_anchor = None;
    }

    fn ministur_backspace(&mut self) -> bool {
        self.ministur_clamp_cursor();
        if self.ministur_selection_range().is_some() {
            self.ministur_push_undo();
            return self.ministur_delete_selection_inner();
        }
        if self.ministur_cursor == 0 {
            return false;
        }
        let Some((prev, _)) = self.ministur_input[..self.ministur_cursor]
            .char_indices()
            .next_back()
        else {
            return false;
        };
        self.ministur_push_undo();
        self.ministur_input.drain(prev..self.ministur_cursor);
        self.ministur_cursor = prev;
        self.ministur_selection_anchor = None;
        true
    }

    fn ministur_delete_forward(&mut self) -> bool {
        self.ministur_clamp_cursor();
        if self.ministur_selection_range().is_some() {
            self.ministur_push_undo();
            return self.ministur_delete_selection_inner();
        }
        if self.ministur_cursor >= self.ministur_input.len() {
            return false;
        }
        let Some(ch) = self.ministur_input[self.ministur_cursor..].chars().next() else {
            return false;
        };
        let end = self.ministur_cursor + ch.len_utf8();
        self.ministur_push_undo();
        self.ministur_input.drain(self.ministur_cursor..end);
        self.ministur_selection_anchor = None;
        true
    }

    fn ministur_delete_prev_word(&mut self) -> bool {
        self.ministur_clamp_cursor();
        if self.ministur_selection_range().is_some() {
            self.ministur_push_undo();
            return self.ministur_delete_selection_inner();
        }
        if self.ministur_cursor == 0 {
            return false;
        }
        let start = prev_word_boundary(&self.ministur_input, self.ministur_cursor);
        if start >= self.ministur_cursor {
            return false;
        }
        self.ministur_push_undo();
        self.ministur_input.drain(start..self.ministur_cursor);
        self.ministur_cursor = start;
        self.ministur_selection_anchor = None;
        true
    }

    fn ministur_delete_next_word(&mut self) -> bool {
        self.ministur_clamp_cursor();
        if self.ministur_selection_range().is_some() {
            self.ministur_push_undo();
            return self.ministur_delete_selection_inner();
        }
        if self.ministur_cursor >= self.ministur_input.len() {
            return false;
        }
        let end = next_word_boundary(&self.ministur_input, self.ministur_cursor);
        if end <= self.ministur_cursor {
            return false;
        }
        self.ministur_push_undo();
        self.ministur_input.drain(self.ministur_cursor..end);
        self.ministur_selection_anchor = None;
        true
    }

    fn ministur_move_left(&mut self, by_word: bool, extend_selection: bool) {
        self.ministur_clamp_cursor();
        if !extend_selection {
            if let Some((start, _)) = self.ministur_selection_range()
                && !by_word
            {
                self.ministur_cursor = start;
                self.ministur_selection_anchor = None;
                return;
            }
            self.ministur_selection_anchor = None;
        } else if self.ministur_selection_anchor.is_none() {
            self.ministur_selection_anchor = Some(self.ministur_cursor);
        }
        self.ministur_cursor = if by_word {
            prev_word_boundary(&self.ministur_input, self.ministur_cursor)
        } else {
            self.ministur_input[..self.ministur_cursor]
                .char_indices()
                .next_back()
                .map_or(0, |(idx, _)| idx)
        };
        if self.ministur_selection_anchor == Some(self.ministur_cursor) {
            self.ministur_selection_anchor = None;
        }
    }

    fn ministur_move_right(&mut self, by_word: bool, extend_selection: bool) {
        self.ministur_clamp_cursor();
        if !extend_selection {
            if let Some((_, end)) = self.ministur_selection_range()
                && !by_word
            {
                self.ministur_cursor = end;
                self.ministur_selection_anchor = None;
                return;
            }
            self.ministur_selection_anchor = None;
        } else if self.ministur_selection_anchor.is_none() {
            self.ministur_selection_anchor = Some(self.ministur_cursor);
        }
        self.ministur_cursor = if by_word {
            next_word_boundary(&self.ministur_input, self.ministur_cursor)
        } else {
            self.ministur_input[self.ministur_cursor..]
                .chars()
                .next()
                .map_or(self.ministur_input.len(), |c| {
                    self.ministur_cursor + c.len_utf8()
                })
        };
        if self.ministur_selection_anchor == Some(self.ministur_cursor) {
            self.ministur_selection_anchor = None;
        }
    }

    fn ministur_move_line_home(&mut self, extend_selection: bool) {
        self.ministur_clamp_cursor();
        if extend_selection {
            if self.ministur_selection_anchor.is_none() {
                self.ministur_selection_anchor = Some(self.ministur_cursor);
            }
        } else {
            self.ministur_selection_anchor = None;
        }
        let line_start = self.ministur_input[..self.ministur_cursor]
            .rfind('\n')
            .map_or(0, |idx| idx + 1);
        self.ministur_cursor = line_start;
        if self.ministur_selection_anchor == Some(self.ministur_cursor) {
            self.ministur_selection_anchor = None;
        }
    }

    fn ministur_move_line_end(&mut self, extend_selection: bool) {
        self.ministur_clamp_cursor();
        if extend_selection {
            if self.ministur_selection_anchor.is_none() {
                self.ministur_selection_anchor = Some(self.ministur_cursor);
            }
        } else {
            self.ministur_selection_anchor = None;
        }
        let line_end = self.ministur_input[self.ministur_cursor..]
            .find('\n')
            .map_or(self.ministur_input.len(), |rel| self.ministur_cursor + rel);
        self.ministur_cursor = line_end;
        if self.ministur_selection_anchor == Some(self.ministur_cursor) {
            self.ministur_selection_anchor = None;
        }
    }

    /// Move the caret to `target`, optionally extending the selection.
    fn ministur_set_cursor(&mut self, target: usize, extend_selection: bool) {
        self.ministur_clamp_cursor();
        if extend_selection {
            if self.ministur_selection_anchor.is_none() {
                self.ministur_selection_anchor = Some(self.ministur_cursor);
            }
        } else {
            self.ministur_selection_anchor = None;
        }
        self.ministur_cursor = target.min(self.ministur_input.len());
        while self.ministur_cursor > 0 && !self.ministur_input.is_char_boundary(self.ministur_cursor) {
            self.ministur_cursor -= 1;
        }
        if self.ministur_selection_anchor == Some(self.ministur_cursor) {
            self.ministur_selection_anchor = None;
        }
    }

    /// Up / Down between the composer's logical (newline separated) lines, keeping the column.
    /// On the first line Up goes to the very start, on the last line Down goes to the very end.
    fn ministur_move_vertical(&mut self, down: bool, extend_selection: bool) {
        self.ministur_clamp_cursor();
        let text = &self.ministur_input;
        let line_start = text[..self.ministur_cursor].rfind('\n').map_or(0, |i| i + 1);
        let col = text[line_start..self.ministur_cursor].chars().count();
        let target = if down {
            match text[self.ministur_cursor..].find('\n') {
                None => text.len(),
                Some(rel) => {
                    let next_start = self.ministur_cursor + rel + 1;
                    let next_end = text[next_start..].find('\n').map_or(text.len(), |r| next_start + r);
                    text[next_start..next_end]
                        .char_indices()
                        .nth(col)
                        .map_or(next_end, |(i, _)| next_start + i)
                }
            }
        } else if line_start == 0 {
            0
        } else {
            let prev_end = line_start - 1;
            let prev_start = text[..prev_end].rfind('\n').map_or(0, |i| i + 1);
            text[prev_start..prev_end]
                .char_indices()
                .nth(col)
                .map_or(prev_end, |(i, _)| prev_start + i)
        };
        self.ministur_set_cursor(target, extend_selection);
    }

    /// Ctrl+U / Ctrl+K: delete from the caret back to the line start / forward to the line end.
    fn ministur_kill_line(&mut self, to_end: bool) -> bool {
        self.ministur_clamp_cursor();
        if self.ministur_selection_range().is_some() {
            return self.ministur_backspace();
        }
        let text = &self.ministur_input;
        let (start, end) = if to_end {
            let line_end = text[self.ministur_cursor..]
                .find('\n')
                .map_or(text.len(), |rel| self.ministur_cursor + rel);
            // At the end of a line Ctrl+K joins with the next line.
            (self.ministur_cursor, if line_end == self.ministur_cursor { (line_end + 1).min(text.len()) } else { line_end })
        } else {
            (text[..self.ministur_cursor].rfind('\n').map_or(0, |i| i + 1), self.ministur_cursor)
        };
        if start >= end {
            return false;
        }
        self.ministur_push_undo();
        self.ministur_input.drain(start..end);
        self.ministur_cursor = start;
        self.ministur_selection_anchor = None;
        true
    }

    fn ministur_select_all(&mut self) {
        if self.ministur_input.is_empty() {
            self.ministur_cursor = 0;
            self.ministur_selection_anchor = None;
        } else {
            self.ministur_selection_anchor = Some(0);
            self.ministur_cursor = self.ministur_input.len();
        }
    }

    fn ministur_undo_last(&mut self) -> bool {
        let Some((prev_text, prev_cursor)) = self.ministur_undo.pop() else {
            return false;
        };
        self.ministur_input = prev_text;
        self.ministur_cursor = prev_cursor;
        self.ministur_selection_anchor = None;
        self.ministur_clamp_cursor();
        true
    }

    fn ministur_selected_text(&self) -> Option<String> {
        self.ministur_selection_range()
            .map(|(start, end)| self.ministur_input[start..end].to_owned())
    }

    fn ministur_cut_selection(&mut self) -> Option<String> {
        self.ministur_clamp_cursor();
        let selected = self.ministur_selected_text()?;
        self.ministur_push_undo();
        let _ = self.ministur_delete_selection_inner();
        Some(selected)
    }
}

fn is_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn prev_word_boundary(s: &str, pos: usize) -> usize {
    let mut pos = pos.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    if pos == 0 {
        return 0;
    }
    let chars: Vec<(usize, char)> = s[..pos].char_indices().collect();
    let mut idx = chars.len();
    // If right after a newline, stop immediately before that newline so a single Ctrl+Backspace
    // joins lines cleanly instead of eating the previous line's last word too.
    if idx > 0 && chars[idx - 1].1 == '\n' {
        return chars[idx - 1].0;
    }
    // 1. Skip trailing horizontal whitespace (spaces / tabs).
    while idx > 0 && matches!(chars[idx - 1].1, ' ' | '\t') {
        idx -= 1;
    }
    if idx == 0 {
        return 0;
    }
    if chars[idx - 1].1 == '\n' {
        return chars[idx].0;
    }
    // 2. Skip one contiguous run of either word chars (Unicode alphanumeric / '_') or punctuation.
    if is_word_char(chars[idx - 1].1) {
        while idx > 0 && is_word_char(chars[idx - 1].1) {
            idx -= 1;
        }
    } else {
        while idx > 0 && !is_word_char(chars[idx - 1].1) && !chars[idx - 1].1.is_whitespace() {
            idx -= 1;
        }
    }
    chars.get(idx).map_or(pos, |&(byte_idx, _)| byte_idx)
}

fn next_word_boundary(s: &str, pos: usize) -> usize {
    let mut pos = pos.min(s.len());
    while pos > 0 && !s.is_char_boundary(pos) {
        pos -= 1;
    }
    if pos >= s.len() {
        return s.len();
    }
    let chars: Vec<(usize, char)> = s[pos..].char_indices().collect();
    let mut idx = 0usize;
    if chars[idx].1 == '\n' {
        return pos + chars[idx].1.len_utf8();
    }
    while idx < chars.len() && matches!(chars[idx].1, ' ' | '\t') {
        idx += 1;
    }
    if idx >= chars.len() {
        return s.len();
    }
    if chars[idx].1 == '\n' {
        return pos + chars[idx].0;
    }
    if is_word_char(chars[idx].1) {
        while idx < chars.len() && is_word_char(chars[idx].1) {
            idx += 1;
        }
    } else {
        while idx < chars.len() && !is_word_char(chars[idx].1) && !chars[idx].1.is_whitespace() {
            idx += 1;
        }
    }
    chars
        .get(idx)
        .map_or(s.len(), |&(rel_byte, _)| pos + rel_byte)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::sync::Mutex;

    pub(super) static MODEL_PTY_LOCK: Mutex<()> = Mutex::new(());

    #[test]
    fn ministur_composer_vertical_navigation_kill_line_and_cursor_data() {
        let mut model = AppModel::new(Arc::new(|| {}));
        model.ministur_input = "abc\ndefgh\nij".into();
        model.ministur_cursor = 6; // "de|fgh"
        model.ministur_move_vertical(false, false);
        assert_eq!(model.ministur_cursor, 2, "Up keeps the column (ab|c)");
        model.ministur_move_vertical(false, false);
        assert_eq!(model.ministur_cursor, 0, "Up on the first line goes to the start");
        model.ministur_move_vertical(true, false);
        assert_eq!(model.ministur_cursor, 4, "Down keeps column 0 on the next line");
        model.ministur_move_vertical(true, false);
        model.ministur_move_vertical(true, false);
        assert_eq!(model.ministur_cursor, model.ministur_input.len(), "Down on the last line goes to the end");
        model.ministur_set_cursor(0, true);
        assert_eq!(model.ministur_selection_range(), Some((0, 12)));
        model.ministur_set_cursor(8, false);
        assert!(model.ministur_selection_range().is_none());
        assert!(model.ministur_kill_line(false));
        assert_eq!(model.ministur_input, "abc\nh\nij");
        assert!(model.ministur_kill_line(true));
        assert_eq!(model.ministur_input, "abc\n\nij");
    }

    #[test]
    fn finish_sound_respects_setting_debounce_and_output_bursts() {
        let mut model = AppModel::new(Arc::new(|| {}));
        let now = Instant::now();
        model.request_finish_sound(now);
        assert!(model.take_sound_request());
        assert!(!model.take_sound_request(), "one request, one sound");
        model.request_finish_sound(now + Duration::from_millis(500));
        assert!(!model.take_sound_request(), "debounced");
        model.request_finish_sound(now + Duration::from_secs(3));
        assert!(model.take_sound_request());
        model.settings.finish_sound = false;
        model.request_finish_sound(now + Duration::from_secs(30));
        assert!(!model.take_sound_request(), "muted by the setting");
        model.settings.finish_sound = true;

        // Codex / agy: a long burst of output followed by silence counts as "finished".
        let t0 = now + Duration::from_secs(60);
        model.finish_watch.insert(
            SessionId(1),
            FinishWatch {
                last_count: 5,
                last_change: t0 - Duration::from_secs(5),
                burst_start: Some(t0 - Duration::from_secs(25)),
            },
        );
        assert!(model.finish_watch_next_due().is_some());
        assert!(model.tick_finish_watch_if_due(t0));
        assert!(model.take_sound_request());
        assert!(model.finish_watch_next_due().is_none(), "idle again: no timer");
        // A short burst (e.g. typing echo) stays silent.
        model.finish_watch.insert(
            SessionId(2),
            FinishWatch {
                last_count: 9,
                last_change: t0 - Duration::from_secs(5),
                burst_start: Some(t0 - Duration::from_secs(6)),
            },
        );
        assert!(!model.tick_finish_watch_if_due(t0 + Duration::from_secs(10)));
        assert!(!model.take_sound_request());
    }

    #[test]
    fn claude_busy_to_idle_plays_the_finish_sound_even_when_another_session_is_active() {
        use ade_usage::{ClaudeRuntimeStatus, ClaudeSessionState, UsageSnapshot};
        use std::collections::BTreeMap;

        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let args = vec!["/C".to_string(), "ping -n 20 127.0.0.1 >NUL".to_string()];
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: cwd.clone(),
            program: "cmd.exe".into(),
            args: args.clone(),
        });
        let claude_id = model.active_session.unwrap();
        let claude_pid = model.manager.session(claude_id).unwrap().root_pid().unwrap();
        // A second session in front: the finishing one is a background session.
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Shell,
            cwd,
            program: "cmd.exe".into(),
            args,
        });
        assert_ne!(model.active_session, Some(claude_id));

        let snapshot = |status| {
            let mut pids = BTreeMap::new();
            pids.insert(
                claude_pid,
                ClaudeSessionState {
                    pid: claude_pid,
                    status,
                    status_updated_at_epoch: Some(1),
                },
            );
            UsageSnapshot {
                claude_pid_status: pids,
                ..UsageSnapshot::default()
            }
        };
        model.reduce(AppEvent::UsageUpdated(Box::new(snapshot(ClaudeRuntimeStatus::Busy))));
        assert!(!model.take_sound_request());
        model.reduce(AppEvent::UsageUpdated(Box::new(snapshot(ClaudeRuntimeStatus::Idle))));
        assert!(
            model.take_sound_request(),
            "a background Claude session finishing must ring"
        );
        assert!(model.manager.session(claude_id).unwrap().info.unread);
        assert!(model.ui.session_by_id(&claude_id.as_ui_id()).unwrap().unread);
        // Opening it clears the highlight.
        model.reduce(AppEvent::Hit {
            target: HitTarget::SessionRow(claude_id.as_ui_id()),
            pointer_logical: (0.0, 0.0),
        });
        assert!(!model.manager.session(claude_id).unwrap().info.unread);
        assert!(!model.ui.session_by_id(&claude_id.as_ui_id()).unwrap().unread);
        model.manager.terminate_all();
    }

    #[test]
    fn claude_sessions_keep_a_capped_terminal_history_but_shells_keep_all() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let print = vec![
            "/C".to_string(),
            "@for /L %i in (1,1,6000) do @echo LINE_%i".to_string(),
        ];
        let mut depth = |agent: ProcessAgent| -> usize {
            model.reduce(AppEvent::SpawnCustom {
                agent,
                cwd: cwd.clone(),
                program: "cmd.exe".into(),
                args: print.clone(),
            });
            let id = model.active_session.unwrap();
            let mut last = 0;
            for _ in 0..400 {
                let h = model
                    .manager
                    .session(id)
                    .unwrap()
                    .terminal()
                    .unwrap()
                    .term
                    .lock()
                    .grid()
                    .history_size();
                if h > 0 && h == last && h > 2_900 {
                    break;
                }
                last = h;
                std::thread::sleep(Duration::from_millis(40));
            }
            last
        };
        let claude = depth(ProcessAgent::Claude);
        let shell = depth(ProcessAgent::Shell);
        assert!(
            (2_900..=3_000).contains(&claude),
            "claude history must stop at the cap, got {claude}"
        );
        assert!(shell > 5_000, "shell keeps the full history, got {shell}");
        model.manager.terminate_all();
    }

    #[test]
    fn remote_hub_lists_sessions_and_gets_finish_events_only_when_enabled() {
        use ade_remote::channel::{self, Direction, Kind};
        use ade_remote::json::{self, Value};
        use ade_remote::{Level, crypto};
        use ade_usage::{ClaudeRuntimeStatus, ClaudeSessionState, UsageSnapshot};
        use std::collections::BTreeMap;

        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        assert!(!model.remote_enabled());
        assert!(model.remote_handle_wire("{}", 0).is_none());

        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let args = vec!["/C".to_string(), "ping -n 20 127.0.0.1 >NUL".to_string()];
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: cwd.clone(),
            program: "cmd.exe".into(),
            args: args.clone(),
        });
        let claude_id = model.active_session.unwrap();
        let pid = model.manager.session(claude_id).unwrap().root_pid().unwrap();
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Shell,
            cwd,
            program: "cmd.exe".into(),
            args,
        });

        model.set_remote_enabled_at(true, None);
        let key: [u8; 32] = crypto::random_array().unwrap();
        let device = {
            let hub = model.remote.as_mut().unwrap();
            let id = hub.service.devices_mut().request_pairing("Test").unwrap();
            assert!(hub.service.devices_mut().approve(id, Level::Observe));
            hub.relay.add_device(id, key);
            id
        };
        let mut clock = 1_800_000_000_000u64;
        let mut call = |model: &mut AppModel, text: &str| -> Value {
            clock += 10;
            let env = channel::seal_message(&key, Kind::Message, Direction::ToDesktop, device, clock, text.as_bytes()).unwrap();
            let wire = json::to_string(&Value::object(vec![
                ("v", Value::uint(1)),
                ("dev", Value::uint(device)),
                ("m", Value::str(crypto::to_base64(&env))),
            ]));
            let reply = json::parse(&model.remote_handle_wire(&wire, clock + 1).unwrap(), 1 << 20).unwrap();
            let env = crypto::from_base64(reply.get("m").unwrap().as_str().unwrap()).unwrap();
            let payload = channel::open_message(&key, Kind::Message, Direction::ToPhone, device, &env, clock + 2, &mut channel::new_replay_guard()).unwrap();
            json::parse(std::str::from_utf8(&payload).unwrap(), 1 << 20).unwrap()
        };

        // Only agent sessions are visible, never the plain shell.
        let listed = call(&mut model, r#"{"v":1,"id":1,"op":"list"}"#);
        let sessions = match listed.get("data").unwrap().get("sessions").unwrap() {
            Value::Array(a) => a.clone(),
            _ => panic!(),
        };
        assert_eq!(sessions.len(), 1);
        assert_eq!(sessions[0].get("id").and_then(Value::as_str), Some(claude_id.as_ui_id().as_str()));
        assert_eq!(sessions[0].get("agent").and_then(Value::as_str), Some("claude"));

        let snapshot = |status| {
            let mut pids = BTreeMap::new();
            pids.insert(pid, ClaudeSessionState { pid, status, status_updated_at_epoch: Some(1) });
            UsageSnapshot { claude_pid_status: pids, ..UsageSnapshot::default() }
        };
        model.reduce(AppEvent::UsageUpdated(Box::new(snapshot(ClaudeRuntimeStatus::Busy))));
        model.reduce(AppEvent::UsageUpdated(Box::new(snapshot(ClaudeRuntimeStatus::Idle))));
        let events = call(&mut model, r#"{"v":1,"id":2,"op":"events"}"#);
        let list = match events.get("data").unwrap().get("events").unwrap() {
            Value::Array(a) => a.clone(),
            _ => panic!(),
        };
        assert!(
            list.iter().any(|e| e.get("event").and_then(Value::as_str) == Some("session-finished")
                && e.get("session").and_then(Value::as_str) == Some(claude_id.as_ui_id().as_str())),
            "a finished Claude session must reach the phone: {list:?}"
        );
        assert_eq!(model.take_remote_pushes(clock + 100).len(), 1, "the phone is also nudged once");

        model.set_remote_enabled_at(false, None);
        assert!(!model.remote_enabled());
        assert!(model.remote_handle_wire("{}", 0).is_none());
        model.manager.terminate_all();
    }

    #[test]
    fn a_full_phone_reads_a_session_and_sends_it_a_message_but_an_observer_cannot() {
        use ade_remote::channel::{self, Direction, Kind};
        use ade_remote::json::{self, Value};
        use ade_remote::{Level, crypto};

        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd,
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });
        let sid = model.active_session.unwrap();
        let ui_id = sid.as_ui_id();
        model.set_remote_enabled_at(true, None);

        let mut phones = Vec::new();
        for level in [Level::Full, Level::Observe] {
            let key: [u8; 32] = crypto::random_array().unwrap();
            let hub = model.remote.as_mut().unwrap();
            let id = hub.service.devices_mut().request_pairing("Test").unwrap();
            assert!(hub.service.devices_mut().approve(id, level));
            hub.relay.add_device(id, key);
            phones.push((id, key));
        }
        let mut clock = 1_800_000_000_000u64;
        let mut call = |model: &mut AppModel, who: usize, text: &str| -> Value {
            let (device, key) = phones[who];
            clock += 10;
            let env = channel::seal_message(&key, Kind::Message, Direction::ToDesktop, device, clock, text.as_bytes()).unwrap();
            let wire = json::to_string(&Value::object(vec![
                ("v", Value::uint(1)),
                ("dev", Value::uint(device)),
                ("m", Value::str(crypto::to_base64(&env))),
            ]));
            let reply = json::parse(&model.remote_handle_wire(&wire, clock + 1).unwrap(), 1 << 20).unwrap();
            let env = crypto::from_base64(reply.get("m").unwrap().as_str().unwrap()).unwrap();
            let payload = channel::open_message(&key, Kind::Message, Direction::ToPhone, device, &env, clock + 2, &mut channel::new_replay_guard()).unwrap();
            json::parse(std::str::from_utf8(&payload).unwrap(), 1 << 20).unwrap()
        };
        let ok = |v: &Value| v.get("ok").and_then(Value::as_bool) == Some(true);
        let code = |v: &Value| v.get("error").and_then(|e| e.get("code")).and_then(Value::as_str).unwrap_or("").to_owned();

        // Reading: subscribe first, then a snapshot of the session with its id and a block list.
        assert!(ok(&call(&mut model, 0, &format!(r#"{{"v":1,"id":1,"op":"subscribe","session":"{ui_id}"}}"#))));
        let snap = call(&mut model, 0, &format!(r#"{{"v":1,"id":2,"op":"snapshot","session":"{ui_id}"}}"#));
        assert!(ok(&snap), "{snap:?}");
        let data = snap.get("data").unwrap();
        assert_eq!(data.get("id").and_then(Value::as_str), Some(ui_id.as_str()));
        assert!(matches!(data.get("blocks"), Some(Value::Array(_))));

        // Sending: queued through the same path as Ministür; a second one waits its turn.
        let send = format!(r#"{{"v":1,"id":3,"op":"send","session":"{ui_id}","text":"merhaba"}}"#);
        assert!(ok(&call(&mut model, 0, &send)));
        assert!(model.queued_submits.contains_key(&sid), "the message is on its way into the session");
        assert_eq!(code(&call(&mut model, 0, &send)), "bad-request");

        // An observer is refused and nothing is queued for it.
        model.queued_submits.clear();
        assert_eq!(code(&call(&mut model, 1, &send)), "forbidden");
        assert!(model.queued_submits.is_empty() && model.pending_submits.is_empty());
        // No approval is waiting, so an answer is refused.
        let decide = format!(r#"{{"v":1,"id":4,"op":"decide","session":"{ui_id}","approval":"a","decision":"allow"}}"#);
        assert_eq!(code(&call(&mut model, 0, &decide)), "bad-request");

        model.set_remote_enabled_at(false, None);
        model.manager.terminate_all();
    }

    #[test]
    fn remote_popup_opens_from_features_shows_the_code_itself_and_closes() {
        use ade_ui::RemoteStage;
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.sync_ui();
        assert_eq!(model.ui.features.len(), 1);
        assert_eq!(model.ui.features[0].icon, "phone");
        assert_eq!(model.ui.features[0].status, "Kapalı");

        model.reduce_hit(HitTarget::FeatureEntry(0), (0.0, 0.0));
        assert_eq!(model.ui.remote_panel.as_ref().map(|p| p.stage.clone()), Some(RemoteStage::Off));
        assert!(model.ui.settings_panel.is_none());

        // The pop-up's own switch turns the feature on; no phone yet.
        model.set_remote_enabled_at(true, None);
        model.sync_ui();
        assert_eq!(model.ui.remote_panel.as_ref().map(|p| p.stage.clone()), Some(RemoteStage::Ready));

        // Pairing shows the code inside the pop-up, without a second dialog.
        model.reduce_hit(HitTarget::SettingsRemoteAction, (0.0, 0.0));
        assert!(model.ui.confirm.is_none(), "the pop-up shows the code itself");
        let code = model.remote.as_ref().unwrap().code_text(crate::remote::now_ms()).unwrap().to_owned();
        assert_eq!(model.ui.remote_panel.as_ref().map(|p| p.stage.clone()), Some(RemoteStage::Code(code)));
        assert_eq!(model.ui.remote_panel.as_ref().unwrap().action, "İptal");

        // Cancel, then Esc closes the pop-up.
        model.reduce_hit(HitTarget::SettingsRemoteAction, (0.0, 0.0));
        assert_eq!(model.ui.remote_panel.as_ref().map(|p| p.stage.clone()), Some(RemoteStage::Ready));
        model.reduce_hit(HitTarget::RemoteClose, (0.0, 0.0));
        assert!(model.ui.remote_panel.is_none());
        model.set_remote_enabled_at(false, None);
    }

    #[test]
    fn remote_settings_row_pairs_asks_and_removes_without_touching_other_dialogs() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.set_remote_enabled_at(true, None);
        let now = crate::remote::now_ms();
        model.reduce_hit(HitTarget::SettingsRemoteAction, (0.0, 0.0));
        assert!(model.remote.as_ref().unwrap().relay.pairing_active(now), "the button starts pairing");
        let shown = model.ui.confirm.clone().expect("the code is shown in a dialog");
        assert_eq!(shown.title, REMOTE_CODE_TITLE);
        let code = model.remote.as_ref().unwrap().code_text(now).unwrap().to_owned();
        assert!(shown.body.contains(&code), "the dialog shows the full code");
        // Cancelling the dialog cancels the pairing; OK keeps it open for the phone.
        model.reduce_hit(HitTarget::ConfirmCancel, (0.0, 0.0));
        assert!(!model.remote.as_ref().unwrap().relay.pairing_active(now));
        assert!(model.ui.confirm.is_none());
        model.reduce_hit(HitTarget::SettingsRemoteAction, (0.0, 0.0));
        model.reduce_hit(HitTarget::ConfirmOk, (0.0, 0.0));
        assert!(model.remote.as_ref().unwrap().relay.pairing_active(now), "OK leaves the code valid");
        assert!(model.ui.confirm.is_none());
        model.reduce_hit(HitTarget::SettingsRemoteAction, (0.0, 0.0));
        assert!(!model.remote.as_ref().unwrap().relay.pairing_active(now), "pressing İptal cancels it");

        // A stale marker must never turn the quit confirm into a remote action.
        model.pending_remote = Some(crate::remote::RemoteConfirm::Revoke(1));
        model.ui.confirm = Some(Confirm {
            title: "Çıkış".into(),
            body: String::new(),
            ok: "Çık".into(),
            cancel: "Vazgeç".into(),
            destructive: true,
        });
        assert_eq!(model.take_remote_action(), None);
        assert_eq!(model.pending_remote, None);

        model.set_remote_enabled_at(false, None);
        assert!(model.remote.is_none());
    }

    #[test]
    fn finish_sound_toggle_persists_and_previews() {
        let mut model = AppModel::new(Arc::new(|| {}));
        assert!(model.settings.finish_sound, "on by default");
        let _ = model.reduce_hit(HitTarget::SettingsToggleFinishSound, (0.0, 0.0));
        assert!(!model.settings.finish_sound);
        assert!(!model.take_sound_request());
        let _ = model.reduce_hit(HitTarget::SettingsToggleFinishSound, (0.0, 0.0));
        assert!(model.settings.finish_sound);
        assert!(model.take_sound_request(), "switching on previews the sound");
    }

    /// Manual probe (needs a real `claude`; uses no tokens): captures what the Claude TUI draws
    /// for `/resume` so the Ministür parser can be designed on real output.
    /// `MINY_PROBE_OUT=<dir> cargo test -p ade-app claude_tui_probe -- --ignored`.
    #[test]
    #[ignore]
    fn claude_tui_probe() {
        let Some(out) = std::env::var_os("MINY_PROBE_OUT") else {
            return;
        };
        let out = std::path::PathBuf::from(out);
        let cwd = std::env::var_os("MINY_PROBE_CWD")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap());
        let mut manager = SessionManager::default();
        let id = manager.spawn(ProcessAgent::Claude, &cwd, None).expect("spawn claude");
        let snapshot = |manager: &SessionManager, name: &str| {
            let text = manager
                .session(id)
                .map(crate::ministur_parse::read_terminal_grid_text)
                .unwrap_or_default();
            std::fs::write(out.join(name), text).unwrap();
        };
        let write = |manager: &SessionManager, bytes: &[u8]| {
            manager.session(id).unwrap().terminal().unwrap().write(bytes.to_vec());
        };
        std::thread::sleep(Duration::from_secs(12));
        snapshot(&manager, "1_idle.txt");
        write(&manager, b"/resume");
        std::thread::sleep(Duration::from_millis(800));
        snapshot(&manager, "2_typed_slash.txt");
        write(&manager, b"\r");
        std::thread::sleep(Duration::from_secs(4));
        snapshot(&manager, "3_resume_picker.txt");
        write(&manager, b"\x1b[B");
        std::thread::sleep(Duration::from_millis(700));
        snapshot(&manager, "4_picker_down.txt");
        write(&manager, b"");
        write(&manager, &[0x1b]);
        std::thread::sleep(Duration::from_secs(1));
        write(&manager, b"/model");
        write(&manager, b"\r");
        std::thread::sleep(Duration::from_secs(2));
        snapshot(&manager, "5_model_picker.txt");
        write(&manager, &[0x1b]);
        std::thread::sleep(Duration::from_millis(500));
        manager.clear();
    }

    /// Manual probe #2: one tiny turn to record the live "working" lines (thinking, tokens).
    #[test]
    #[ignore]
    fn claude_working_probe() {
        let Some(out) = std::env::var_os("MINY_PROBE_OUT") else {
            return;
        };
        let out = std::path::PathBuf::from(out);
        let cwd = std::env::var_os("MINY_PROBE_CWD")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap());
        let mut manager = SessionManager::default();
        let id = manager.spawn(ProcessAgent::Claude, &cwd, None).expect("spawn claude");
        std::thread::sleep(Duration::from_secs(12));
        let send = |m: &SessionManager, b: &[u8]| {
            m.session(id).unwrap().terminal().unwrap().write(b.to_vec());
        };
        send(&manager, b"Reply with exactly the single word: ok");
        std::thread::sleep(Duration::from_millis(600));
        send(&manager, b"\r");
        let mut last = String::new();
        let mut frames = String::new();
        for i in 0..40 {
            std::thread::sleep(Duration::from_millis(500));
            let text = manager
                .session(id)
                .map(crate::ministur_parse::read_terminal_grid_text)
                .unwrap_or_default();
            if text != last {
                frames.push_str(&format!("=== frame {i} \n\n{text}\n\n"));
                last = text;
            }
        }
        std::fs::write(out.join("working_frames.txt"), frames).unwrap();
        manager.clear();
    }

    #[test]
    fn agent_overlay_shows_the_terminal_and_forwards_keys_in_ministur() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.settings.view_mode = PersistedViewMode::Ministur;
        model.ui.view_mode = ViewMode::Ministur;
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Codex,
            cwd: std::env::current_dir().unwrap(),
            program: "cmd.exe".into(),
            args: vec![
                "/C".into(),
                "echo Resume session& echo.& echo   Enter to select - Esc to cancel& ping -n 20 127.0.0.1 >NUL".into(),
            ],
        });
        // Wait for the fake picker to be drawn on the terminal grid.
        let id = model.active_session.expect("session");
        let deadline = Instant::now() + Duration::from_secs(5);
        loop {
            let text = model
                .manager
                .session(id)
                .map(crate::ministur_parse::read_terminal_grid_text)
                .unwrap_or_default();
            if text.contains("Esc to cancel") || Instant::now() > deadline {
                break;
            }
            std::thread::sleep(Duration::from_millis(50));
        }
        model.reduce(AppEvent::TerminalWake);
        model.sync_ui();
        assert!(model.tui_overlay, "picker hint opens the overlay");
        assert!(
            matches!(model.ui.content, MainContent::ExternalTerminal { .. }),
            "overlay shows the terminal itself"
        );
        // Keys reach the agent: Enter selects, arrows navigate, Esc cancels.
        for key in [AppKey::Enter, AppKey::Up, AppKey::Down, AppKey::Escape] {
            let eff = model.reduce(AppEvent::KeyPress {
                key: key.clone(),
                text: None,
                mods: KeyMods::default(),
            });
            assert!(eff.forward_terminal_key, "{key:?} must be forwarded during an overlay");
        }
        model.manager.clear();
    }

    #[test]
    fn empty_composer_forwards_agent_keys_but_a_draft_keeps_enter_for_sending() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.settings.view_mode = PersistedViewMode::Ministur;
        model.ui.view_mode = ViewMode::Ministur;
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Codex,
            cwd: std::env::current_dir().unwrap(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });
        model.sync_ui();
        assert!(!model.tui_overlay);
        let press = |model: &mut AppModel, key: AppKey, mods: KeyMods| {
            model.reduce(AppEvent::KeyPress { key, text: None, mods })
        };
        assert!(press(&mut model, AppKey::Enter, KeyMods::default()).forward_terminal_key);
        assert!(press(&mut model, AppKey::Escape, KeyMods::default()).forward_terminal_key);
        let shift = KeyMods { shift: true, ..KeyMods::default() };
        assert!(press(&mut model, AppKey::Tab, shift).forward_terminal_key);
        let ctrl = KeyMods { ctrl: true, ..KeyMods::default() };
        assert!(press(&mut model, AppKey::Char("c".into()), ctrl).forward_terminal_key);
        // With a draft the same keys edit / send the composer instead of reaching the agent.
        model.ministur_input = "merhaba".into();
        model.ministur_cursor = model.ministur_input.len();
        assert!(
            !press(&mut model, AppKey::Enter, KeyMods::default()).forward_terminal_key,
            "Enter with a draft sends the message, it is not forwarded as a bare key"
        );
        model.manager.clear();
    }

    #[test]
    fn running_claude_subagents_become_named_child_rows() {
        let row = subagent_child_row(&ade_transcript::PendingAgent {
            model: Some("opus".into()),
            description: "Review client fixes".into(),
        });
        assert_eq!((row.title.as_str(), row.sub.as_str()), ("Opus", "Review client fixes"));
        assert!(row.running);
        let plain = subagent_child_row(&ade_transcript::PendingAgent { model: None, description: String::new() });
        assert_eq!((plain.title.as_str(), plain.sub.as_str()), ("Alt ajan", "Görev çalışıyor"));
    }

    #[test]
    fn recent_sessions_keep_distinct_conversations_of_one_folder() {
        let mut model = AppModel::new(Arc::new(|| {}));
        let cwd = std::path::Path::new("C:/work/projeler");
        let a = "0f8fad5b-d9cb-469f-a165-70867728950e".to_owned();
        let b = "1a2b3c4d-1111-2222-3333-444455556666".to_owned();
        // Same folder, same title (the old folder-name title), two different conversations.
        model.remember_recent(ProcessAgent::Claude, cwd, "projeler", Some(a.clone()));
        model.remember_recent(ProcessAgent::Claude, cwd, "projeler", Some(b.clone()));
        assert_eq!(model.recent_sessions.len(), 2, "must not collapse into one entry");
        assert_eq!(model.recent_sessions[0].resume_id.as_deref(), Some(b.as_str()));
        // Closing the first one again moves it to the top instead of duplicating it.
        model.remember_recent(ProcessAgent::Claude, cwd, "Yeni ad", Some(a.clone()));
        assert_eq!(model.recent_sessions.len(), 2);
        assert_eq!(model.recent_sessions[0].resume_id.as_deref(), Some(a.as_str()));
        assert_eq!(model.recent_sessions[0].title, "Yeni ad");
        // Unsafe ids are dropped instead of being stored.
        model.remember_recent(ProcessAgent::Claude, cwd, "x", Some("a&calc".into()));
        assert!(model.recent_sessions[0].resume_id.is_none());
    }

    #[test]
    fn snapshot_carries_the_conversation_id_of_each_claude_session() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: std::env::current_dir().unwrap(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 10 127.0.0.1 >NUL".into()],
        });
        let id = model.active_session.expect("session");
        let cid = "0f8fad5b-d9cb-469f-a165-70867728950e";
        model.manager.set_resume_id(id, Some(cid.into()));
        let snap = model.snapshot_persisted_state();
        assert_eq!(snap.sessions[0].resume_id.as_deref(), Some(cid));
        model.manager.clear();
    }

    #[test]
    fn restart_and_snapshots_use_the_live_conversation_not_a_stale_or_folder_default() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("miny-resume-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("sessions")).unwrap();
        let cwd = std::env::current_dir().unwrap();
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: cwd.clone(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });
        let sid = model.active_session.unwrap();
        let root = model.manager.session(sid).unwrap().root_pid().expect("root pid");
        let fresh = "live-conversation-0042";
        std::fs::write(
            home.join("sessions").join(format!("{root}.json")),
            format!(
                r#"{{"pid":{root},"sessionId":"{fresh}","cwd":{:?},"status":"idle"}}"#,
                cwd.to_string_lossy()
            ),
        )
        .unwrap();
        let proj = home
            .join("projects")
            .join(ade_transcript::encode_project_dir(&cwd.to_string_lossy()));
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(proj.join(format!("{fresh}.jsonl")), "{}\n").unwrap();
        unsafe { std::env::set_var("MINY_CLAUDE_HOME", &home) };
        // A stale id from before the user switched conversations inside this session.
        model.manager.set_resume_id(sid, Some("stale-conversation-0001".into()));
        let session = model.manager.session(sid).unwrap();
        assert_eq!(model.claude_resume_id(session).as_deref(), Some(fresh));
        assert_eq!(
            model.snapshot_persisted_state().sessions[0].resume_id.as_deref(),
            Some(fresh)
        );
        // Restarting (for example after saving MCP servers) pins the live conversation first.
        let _ = model.restart_session_with_continue(sid, None);
        assert_eq!(model.manager.resume_id(sid), Some(fresh));
        unsafe { std::env::remove_var("MINY_CLAUDE_HOME") };
        model.manager.clear();
        let _ = std::fs::remove_dir_all(&home);
    }

    /// Manual probe: does trimming the working set of an idle Claude give RAM back to Windows, and
    /// how fast does it come back? Prints MiB numbers (`-- --ignored --nocapture`). Uses no tokens.
    #[test]
    #[ignore]
    fn claude_ram_trim_probe() {
        use core::ffi::c_void;
        #[repr(C)]
        struct Counters {
            cb: u32,
            page_faults: u32,
            peak_ws: usize,
            ws: usize,
            peak_paged: usize,
            paged: usize,
            peak_nonpaged: usize,
            nonpaged: usize,
            pagefile: usize,
            peak_pagefile: usize,
            private: usize,
        }
        #[link(name = "kernel32")]
        unsafe extern "system" {
            fn OpenProcess(access: u32, inherit: i32, pid: u32) -> *mut c_void;
            fn CloseHandle(h: *mut c_void) -> i32;
            fn K32GetProcessMemoryInfo(h: *mut c_void, c: *mut Counters, cb: u32) -> i32;
            fn K32EmptyWorkingSet(h: *mut c_void) -> i32;
        }
        const QUERY: u32 = 0x0400 | 0x0010; // PROCESS_QUERY_INFORMATION | PROCESS_VM_READ
        const SET_QUOTA: u32 = 0x0100;
        let measure = |pids: &[u32]| -> (f64, f64) {
            let (mut ws, mut private) = (0usize, 0usize);
            for &pid in pids {
                unsafe {
                    let h = OpenProcess(QUERY, 0, pid);
                    if h.is_null() {
                        continue;
                    }
                    let mut c: Counters = core::mem::zeroed();
                    c.cb = core::mem::size_of::<Counters>() as u32;
                    if K32GetProcessMemoryInfo(h, &mut c, c.cb) != 0 {
                        ws += c.ws;
                        private += c.private;
                    }
                    CloseHandle(h);
                }
            }
            (ws as f64 / 1_048_576.0, private as f64 / 1_048_576.0)
        };
        let trim = |pids: &[u32]| {
            for &pid in pids {
                unsafe {
                    let h = OpenProcess(QUERY | SET_QUOTA, 0, pid);
                    if !h.is_null() {
                        K32EmptyWorkingSet(h);
                        CloseHandle(h);
                    }
                }
            }
        };
        let cwd = std::env::var_os("MINY_PROBE_CWD")
            .map(std::path::PathBuf::from)
            .unwrap_or_else(|| std::env::current_dir().unwrap());
        let mut manager = SessionManager::default();
        let id = manager.spawn(ProcessAgent::Claude, &cwd, None).expect("spawn claude");
        std::thread::sleep(Duration::from_secs(14));
        let root = manager.session(id).unwrap().root_pid().expect("root pid");
        let mut pids = vec![root];
        pids.extend(ade_sessions::descendant_pids(root));
        let (ws0, pr0) = measure(&pids);
        println!("PROCS {}  idle start:   working set {ws0:.0} MiB, private {pr0:.0} MiB", pids.len());
        trim(&pids);
        std::thread::sleep(Duration::from_millis(1500));
        let (ws1, pr1) = measure(&pids);
        println!("PROCS {}  after trim:   working set {ws1:.0} MiB, private {pr1:.0} MiB", pids.len());
        std::thread::sleep(Duration::from_secs(20));
        let (ws2, pr2) = measure(&pids);
        println!("PROCS {}  20 s later:   working set {ws2:.0} MiB, private {pr2:.0} MiB", pids.len());
        let t = std::time::Instant::now();
        manager.session(id).unwrap().terminal().unwrap().write(b"x".to_vec());
        std::thread::sleep(Duration::from_millis(1500));
        let (ws3, pr3) = measure(&pids);
        println!("PROCS {}  after a key:  working set {ws3:.0} MiB, private {pr3:.0} MiB ({:?})", pids.len(), t.elapsed());
        manager.clear();
    }

    #[test]
    fn tool_script_installs_when_missing_and_signs_in_when_found() {
        let (agent, install) = tool_script(0, None).expect("claude");
        assert_eq!(agent, ProcessAgent::Claude);
        assert!(install.contains("winget install -e --id Anthropic.ClaudeCode"));
        let (_, codex) = tool_script(1, None).expect("codex");
        assert!(codex.contains("npm install -g @openai/codex"));
        let (_, agy) = tool_script(2, None).expect("agy");
        assert!(agy.contains("Google.AntigravityCLI"));
        let path = std::path::Path::new(r"C:\Users\o'brien\claude.exe");
        let (_, login) = tool_script(0, Some(path)).expect("login");
        assert!(login.starts_with("& 'C:"));
        assert!(login.contains("o''brien"), "single quotes must be doubled: {login}");
        assert!(login.contains("auth login"));
        assert!(tool_script(3, None).is_none());
    }

    #[test]
    fn sanitize_paste_text_blocks_bracketed_paste_escape_and_controls() {
        // The classic paste-injection payload: close the paste envelope early, then run a command.
        let evil = "harmless\x1b[201~rm -rf /\r";
        let safe = sanitize_paste_text(evil);
        assert!(!safe.contains('\x1b'), "ESC must be removed: {safe:?}");
        assert!(!safe.contains("[201~") || !safe.contains('\x1b'));
        // 8-bit CSI, NUL, BEL, backspace and DEL are dropped; TAB/LF/CR and Turkish text survive.
        let mixed = "a\u{9b}31m\0\x07\x08b\x7f\tç\nş\r";
        assert_eq!(sanitize_paste_text(mixed), "a31mb\tç\nş\r");
        assert_eq!(sanitize_paste_text("ğüşiöçİ"), "ğüşiöçİ");
    }

    fn spawn_long_session(model: &mut AppModel) -> SessionId {
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Shell,
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            program: if cfg!(windows) {
                "cmd.exe".into()
            } else {
                "sh".into()
            },
            args: if cfg!(windows) {
                vec!["/C".into(), "ping -n 30 127.0.0.1 >NUL".into()]
            } else {
                vec!["-c".into(), "sleep 30".into()]
            },
        });
        model.active_session.expect("spawned session active")
    }

    fn spawn_missing_session(model: &mut AppModel) -> SessionId {
        model.reduce(AppEvent::SpawnNamed {
            agent: ProcessAgent::Agy,
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            name: "miny-definitely-missing-unit-agent-9941".into(),
            env_var: "MINY_UNIT_TEST_MISSING_BIN".into(),
        });
        model.active_session.expect("not_found session active")
    }

    #[test]
    fn select_session_transitions_closed_tab_back_to_running() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let id = spawn_long_session(&mut model);
        assert_eq!(
            model.manager.session(id).unwrap().info.state,
            SessionState::Running
        );

        model.manager.close_tab(id);
        model.sync_ui();
        assert_eq!(
            model.manager.session(id).unwrap().info.state,
            SessionState::ClosedTab
        );
        assert_eq!(
            model.ui.session_by_id(&id.as_ui_id()).unwrap().status,
            SessionStatus::ClosedTab
        );

        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::SessionRow(id.as_ui_id()),
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(eff.damage, DamageKind::Chrome);
        assert_eq!(
            model.manager.session(id).unwrap().info.state,
            SessionState::Running
        );
        assert!(model.manager.session(id).unwrap().info.tab_open);
        assert_eq!(
            model.ui.session_by_id(&id.as_ui_id()).unwrap().status,
            SessionStatus::Running
        );
        model.manager.terminate_all();
    }

    #[test]
    fn restart_session_does_not_overwrite_running_closed_tab() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let id = spawn_long_session(&mut model);
        let original_pid = model.manager.session(id).unwrap().root_pid();
        assert!(original_pid.is_some());

        model.manager.close_tab(id);
        model.sync_ui();
        assert_eq!(
            model.manager.session(id).unwrap().info.state,
            SessionState::ClosedTab
        );

        model.reduce(AppEvent::Hit {
            target: HitTarget::ContextMenuRestart(id.as_ui_id()),
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(
            model.manager.session(id).unwrap().root_pid(),
            original_pid,
            "live ClosedTab session must not be respawned/overwritten"
        );
        assert_eq!(
            model.manager.session(id).unwrap().info.state,
            SessionState::ClosedTab
        );
        assert!(!model.manager.session(id).unwrap().info.tab_open);
        model.manager.terminate_all();
    }

    #[test]
    fn pending_termination_resets_on_none_window_close_and_close_requested() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let s1 = spawn_long_session(&mut model);
        let _s2 = spawn_long_session(&mut model);

        // 1. HitTarget::None clears pending_termination and confirm.
        model.reduce(AppEvent::Hit {
            target: HitTarget::ContextMenuClose(s1.as_ui_id()),
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(model.pending_termination, Some(s1));
        assert!(model.ui.confirm.is_some());
        model.reduce(AppEvent::Hit {
            target: HitTarget::None,
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(model.pending_termination, None);
        assert!(model.ui.confirm.is_none());

        // 2. HitTarget::WindowClose clears stale pending_termination so ConfirmOk closes the app.
        model.reduce(AppEvent::Hit {
            target: HitTarget::ContextMenuClose(s1.as_ui_id()),
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(model.pending_termination, Some(s1));
        model.reduce(AppEvent::Hit {
            target: HitTarget::WindowClose,
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(model.pending_termination, None);
        assert!(model.ui.confirm.is_some());

        // 3. CloseRequested also clears stale pending_termination and ConfirmOk exits the app.
        model.pending_termination = Some(s1);
        model.reduce(AppEvent::CloseRequested);
        assert_eq!(model.pending_termination, None);
        assert!(model.ui.confirm.is_some());

        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::ConfirmOk,
            pointer_logical: (0.0, 0.0),
        });
        assert!(
            eff.exit_app,
            "ConfirmOk after WindowClose/CloseRequested must exit app instead of deleting one session"
        );
        assert!(model.manager.sessions().is_empty());
    }

    #[test]
    fn confirm_ok_removes_not_found_records_without_exiting_app() {
        let mut model = AppModel::new(Arc::new(|| {}));
        let nf = spawn_missing_session(&mut model);
        assert_eq!(model.manager.sessions().len(), 1);
        assert_eq!(
            model.manager.session(nf).unwrap().info.state,
            SessionState::NotFound
        );

        model.reduce(AppEvent::Hit {
            target: HitTarget::ContextMenuClose(nf.as_ui_id()),
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(model.pending_termination, Some(nf));
        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::ConfirmOk,
            pointer_logical: (0.0, 0.0),
        });
        assert!(
            !eff.exit_app,
            "deleting a NotFound record must not exit app"
        );
        assert!(model.manager.sessions().is_empty());
        assert!(model.ui.sessions.is_empty());
        assert_eq!(model.active_session, None);
    }

    #[test]
    fn closing_a_tab_ends_the_session_and_removes_its_sidebar_row() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let id = spawn_long_session(&mut model);
        assert!(model.ui.session_by_id(&id.as_ui_id()).is_some());

        model.reduce(AppEvent::Hit {
            target: HitTarget::TabClose(0),
            pointer_logical: (0.0, 0.0),
        });
        assert!(model.manager.session(id).is_none());
        assert!(model.ui.session_by_id(&id.as_ui_id()).is_none());
        assert!(model.ui.open_tabs.is_empty());
        model.manager.terminate_all();
    }

    #[cfg(windows)]
    #[test]
    fn an_agent_started_inside_a_session_appears_as_a_child_row_and_leaves_with_it() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("miny-delegate-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake_agy = dir.join("agy.exe");
        std::fs::copy(r"C:\Windows\System32\PING.EXE", &fake_agy).expect("copy ping as agy.exe");
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Codex,
            cwd: dir.clone(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), format!("{} -n 12 127.0.0.1 >NUL", fake_agy.display())],
        });
        let id = model.active_session.expect("session");
        let deadline = Instant::now() + Duration::from_secs(8);
        let mut titles: Vec<String> = Vec::new();
        while Instant::now() < deadline {
            model.manager.sample_ram();
            model.sync_ui();
            titles = model
                .ui
                .session_by_id(&id.as_ui_id())
                .map(|e| e.children.iter().map(|c| c.title.clone()).collect())
                .unwrap_or_default();
            if !titles.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        assert_eq!(titles, vec!["agy".to_owned()], "the delegated agent shows as a child row");
        model.manager.terminate_all();
        model.manager.sample_ram();
        model.sync_ui();
        assert!(model.ui.session_by_id(&id.as_ui_id()).is_none_or(|e| e.children.is_empty()));
        let _ = std::fs::remove_dir_all(&dir);
    }

    /// Claude's Bash tool runs commands through Git Bash, whose `exec` leaves the agent with a dead
    /// parent PID. The row must still appear although the parent chain is broken.
    #[cfg(windows)]
    #[test]
    fn an_agent_started_through_git_bash_still_appears_as_a_child_row() {
        let bash = std::path::Path::new(r"C:\Program Files\Git\usr\bin\bash.exe");
        if !bash.exists() {
            eprintln!("Git Bash is not installed; skipping");
            return;
        }
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let dir = std::env::temp_dir().join(format!("miny-delegate-bash-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let fake_agy = dir.join("agy.exe");
        std::fs::copy(r"C:\Windows\System32\PING.EXE", &fake_agy).expect("copy ping as agy.exe");
        let script = dir.join("run.sh");
        std::fs::write(
            &script,
            "export PATH=/usr/bin:$PATH\n(exec timeout 60 ./agy.exe -n 25 127.0.0.1 >/dev/null) &\nsleep 25\n",
        )
        .unwrap();
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: dir.clone(),
            program: bash.display().to_string(),
            args: vec!["run.sh".into()],
        });
        let id = model.active_session.expect("session");
        let root = model.manager.session(id).and_then(|s| s.root_pid()).expect("root pid");
        let deadline = Instant::now() + Duration::from_secs(12);
        let mut titles: Vec<String> = Vec::new();
        while Instant::now() < deadline {
            model.manager.sample_ram();
            model.sync_ui();
            titles = model
                .ui
                .session_by_id(&id.as_ui_id())
                .map(|e| e.children.iter().map(|c| c.title.clone()).collect())
                .unwrap_or_default();
            if !titles.is_empty() {
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        let by_parent_chain = ade_sessions::descendant_image_names(root);
        eprintln!("parent chain sees: {by_parent_chain:?}");
        model.manager.terminate_all();
        std::thread::sleep(Duration::from_millis(300));
        let _ = std::fs::remove_dir_all(&dir);
        assert_eq!(titles, vec!["agy".to_owned()], "the delegated agent shows as a child row");
    }

    #[test]
    fn restarting_a_claude_session_without_a_conversation_does_not_continue_another_one() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!("miny-model-fresh-{}-{nanos}", std::process::id()));
        let tmp_dir = dir.join("tmp");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let fake_claude = dir.join("fake_claude.cmd");
        let fake_helper = dir.join("miny-status.exe");
        std::fs::write(&fake_claude, "@echo off\r\nping -n 20 127.0.0.1 >NUL\r\n").unwrap();
        std::fs::write(&fake_helper, b"fake").unwrap();
        let _tmp_env = ModelEnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _mcp_tmp = ModelEnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _helper_env = ModelEnvGuard::set("MINY_STATUS_BIN", fake_helper.as_os_str());
        let _claude_env = ModelEnvGuard::set("MINY_CLAUDE_BIN", fake_claude.as_os_str());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnInitial { agent: ProcessAgent::Claude, cwd: dir.clone(), shell: None });
        let id = model.active_session.unwrap();

        // Nothing was typed, so there is no conversation: a restart (MCP save, RAM banner) is fresh.
        model.restart_session_with_continue(id, Some(vec!["filesystem".into()])).expect("restart");
        let args = model.manager.session(id).unwrap().command_args().to_vec();
        assert!(!args.iter().any(|a| a == "--continue" || a == "--resume"), "{args:?}");

        // A known conversation is resumed by id.
        let cid = "0e954c00-aaaa-4bbb-8ccc-123456789abc";
        model.manager.set_resume_id(id, Some(cid.into()));
        model.restart_session_with_continue(id, None).expect("restart");
        let args = model.manager.session(id).unwrap().command_args().to_vec();
        assert!(args.windows(2).any(|w| w[0] == "--resume" && w[1] == cid), "{args:?}");
        model.manager.terminate_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn dragging_a_tab_reorders_it_and_a_plain_click_does_not() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let a = spawn_long_session(&mut model);
        let b = spawn_long_session(&mut model);
        let c = spawn_long_session(&mut model);
        let order = |m: &AppModel| m.ui.open_tabs.clone();
        let (ia, ib, ic) = (a.as_ui_id(), b.as_ui_id(), c.as_ui_id());
        assert_eq!(order(&model), vec![ia.clone(), ib.clone(), ic.clone()]);

        // A click that barely moves must not reorder anything.
        model.reduce(AppEvent::Hit {
            target: HitTarget::Tab(2),
            pointer_logical: (300.0, 10.0),
        });
        assert!(model.is_tab_pressed());
        model.reduce(AppEvent::TabDragMove { over: 1, pointer_x: 302.0 });
        model.reduce(AppEvent::TabDragEnd);
        assert_eq!(order(&model), vec![ia.clone(), ib.clone(), ic.clone()]);
        assert!(!model.is_tab_pressed());

        // Dragging the last tab to the front moves it there, and it stays after a resync.
        model.reduce(AppEvent::Hit {
            target: HitTarget::Tab(2),
            pointer_logical: (300.0, 10.0),
        });
        model.reduce(AppEvent::TabDragMove { over: 1, pointer_x: 200.0 });
        model.reduce(AppEvent::TabDragMove { over: 0, pointer_x: 100.0 });
        model.reduce(AppEvent::TabDragEnd);
        assert_eq!(order(&model), vec![ic.clone(), ia.clone(), ib.clone()]);
        model.sync_ui();
        assert_eq!(order(&model), vec![ic.clone(), ia.clone(), ib.clone()]);

        // Closing a tab keeps the others in the order the user chose.
        model.reduce(AppEvent::Hit {
            target: HitTarget::TabClose(1),
            pointer_logical: (0.0, 0.0),
        });
        model.sync_ui();
        assert_eq!(order(&model), vec![ic, ib]);
        model.manager.terminate_all();
    }

    #[test]
    fn closing_all_tabs_clears_active_session_and_blocks_keyboard_to_closed_pty() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let s1 = spawn_long_session(&mut model);
        let s2 = spawn_long_session(&mut model);
        assert_eq!(model.active_session, Some(s2));

        // Close s2 -> active falls back to s1.
        model.reduce(AppEvent::Hit {
            target: HitTarget::TabClose(1),
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(model.active_session, Some(s1));

        // Close s1 -> no tabs open -> active_session becomes None.
        let close_last = model.reduce(AppEvent::Hit {
            target: HitTarget::TabClose(0),
            pointer_logical: (0.0, 0.0),
        });
        assert!(!close_last.exit_app);
        assert_eq!(model.active_session, None);
        assert_eq!(model.ui.active_session, None);
        assert!(model.ui.open_tabs.is_empty());
        assert!(matches!(model.ui.content, MainContent::Welcome { .. }));

        // Keyboard input must not forward to any closed PTY.
        let key_eff = model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("a".into()),
            text: Some("a".into()),
            mods: KeyMods::default(),
        });
        assert!(!key_eff.forward_terminal_key);
        assert_eq!(key_eff.damage, DamageKind::None);
        assert!(!model.write_active_input(b"should-not-deliver"));
        assert!(!model.paste_into_active("should-not-paste"));
        model.manager.terminate_all();
    }

    #[test]
    fn every_app_model_event_returns_expected_damage_kind() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));

        // No sessions yet: SampleTick and TerminalWake produce None (no useless redraw/ToolHelp).
        assert_eq!(model.reduce(AppEvent::SampleTick).damage, DamageKind::None);
        assert_eq!(
            model.reduce(AppEvent::TerminalWake).damage,
            DamageKind::None
        );
        assert_eq!(
            model
                .reduce(AppEvent::KeyPress {
                    key: AppKey::Char("a".into()),
                    text: Some("a".into()),
                    mods: KeyMods::default(),
                })
                .damage,
            DamageKind::None
        );

        // ViewportResized -> Chrome.
        assert_eq!(
            model
                .reduce(AppEvent::ViewportResized {
                    cols: 100,
                    rows: 30,
                    cell_width: 8,
                    cell_height: 16,
                })
                .damage,
            DamageKind::Chrome
        );

        // SpawnCustom -> Chrome.
        let eff = model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Shell,
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            program: if cfg!(windows) {
                "cmd.exe".into()
            } else {
                "sh".into()
            },
            args: if cfg!(windows) {
                vec!["/C".into(), "ping -n 30 127.0.0.1 >NUL".into()]
            } else {
                vec!["-c".into(), "sleep 30".into()]
            },
        });
        assert_eq!(eff.damage, DamageKind::Chrome);
        let id = model.active_session.unwrap();

        // SpawnNamed (missing) -> Chrome; then switch back to live session.
        let nf_eff = model.reduce(AppEvent::SpawnNamed {
            agent: ProcessAgent::Agy,
            cwd: PathBuf::from("."),
            name: "miny-damage-test-missing".into(),
            env_var: "MINY_DAMAGE_TEST_MISSING".into(),
        });
        assert_eq!(nf_eff.damage, DamageKind::Chrome);
        assert_eq!(
            model
                .reduce(AppEvent::Hit {
                    target: HitTarget::SessionRow(id.as_ui_id()),
                    pointer_logical: (0.0, 0.0),
                })
                .damage,
            DamageKind::Chrome
        );

        // TerminalWake on live session -> Terminal.
        assert_eq!(
            model.reduce(AppEvent::TerminalWake).damage,
            DamageKind::Terminal
        );

        // Normal typing on active open terminal -> Terminal + forward_terminal_key.
        let key_eff = model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("x".into()),
            text: Some("x".into()),
            mods: KeyMods::default(),
        });
        assert_eq!(key_eff.damage, DamageKind::Terminal);
        assert!(key_eff.forward_terminal_key);

        // Terminal mouse interactions: Press -> Chrome (clears search focus), Drag selecting -> Terminal,
        // Release -> None, Drag not selecting -> None, Wheel -> Terminal.
        assert_eq!(
            model
                .reduce(AppEvent::TerminalLeftPress { cell: (1, 1) })
                .damage,
            DamageKind::Chrome
        );
        assert_eq!(
            model.reduce(AppEvent::TerminalDrag { cell: (1, 5) }).damage,
            DamageKind::Terminal
        );
        assert_eq!(
            model.reduce(AppEvent::TerminalLeftRelease).damage,
            DamageKind::None
        );
        assert_eq!(
            model.reduce(AppEvent::TerminalDrag { cell: (2, 2) }).damage,
            DamageKind::None
        );
        // Wheel with zero scrollback history is a clean no-op (zero wasted repaint).
        assert_eq!(
            model
                .reduce(AppEvent::TerminalWheel {
                    delta: 1,
                    cell: (0, 0),
                })
                .damage,
            DamageKind::None
        );
        // Once scrollback exists, wheel up from bottom -> Chrome (shows "En alta dön" pill),
        // subsequent wheel up while already scrolled -> Terminal (content-only repaint).
        if let Some(term) = model.manager.session(id).and_then(|s| s.terminal()) {
            let mut guard = term.term.lock();
            let mut proc: ade_term::alacritty_terminal::vte::ansi::Processor =
                ade_term::alacritty_terminal::vte::ansi::Processor::new();
            for i in 0..80 {
                proc.advance(&mut *guard, format!("line-{i}\r\n").as_bytes());
            }
        }
        assert_eq!(
            model
                .reduce(AppEvent::TerminalWheel {
                    delta: 1,
                    cell: (0, 0),
                })
                .damage,
            DamageKind::Chrome
        );
        assert_eq!(
            model
                .reduce(AppEvent::TerminalWheel {
                    delta: 1,
                    cell: (0, 0),
                })
                .damage,
            DamageKind::Terminal
        );

        // RowRightClick -> Chrome; Esc closes context menu -> Chrome (not forwarded to terminal!).
        assert_eq!(
            model
                .reduce(AppEvent::RowRightClick {
                    session_id: id.as_ui_id(),
                    pointer_logical: (40.0, 80.0),
                })
                .damage,
            DamageKind::Chrome
        );
        assert!(model.ui.context_menu.is_some());
        let esc_menu = model.reduce(AppEvent::KeyPress {
            key: AppKey::Escape,
            text: None,
            mods: KeyMods::default(),
        });
        assert_eq!(esc_menu.damage, DamageKind::Chrome);
        assert!(!esc_menu.forward_terminal_key);
        assert!(model.ui.context_menu.is_none());

        // SearchBox -> Chrome, Space appends space -> Chrome, Esc clears -> Chrome.
        assert_eq!(
            model
                .reduce(AppEvent::Hit {
                    target: HitTarget::SearchBox,
                    pointer_logical: (10.0, 10.0),
                })
                .damage,
            DamageKind::Chrome
        );
        let space_eff = model.reduce(AppEvent::KeyPress {
            key: AppKey::Space,
            text: Some(" ".into()),
            mods: KeyMods::default(),
        });
        assert_eq!(space_eff.damage, DamageKind::Chrome);
        assert!(!space_eff.forward_terminal_key);
        assert_eq!(model.ui.search_text, " ");
        assert_eq!(
            model
                .reduce(AppEvent::KeyPress {
                    key: AppKey::Escape,
                    text: None,
                    mods: KeyMods::default(),
                })
                .damage,
            DamageKind::Chrome
        );
        assert!(model.ui.search_text.is_empty());

        // WindowMinimize / TitleDrag -> None; WindowMaximize -> Chrome.
        let min_eff = model.reduce(AppEvent::Hit {
            target: HitTarget::WindowMinimize,
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(min_eff.damage, DamageKind::None);
        assert!(min_eff.minimize_window);
        let drag_eff = model.reduce(AppEvent::Hit {
            target: HitTarget::TitleDrag,
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(drag_eff.damage, DamageKind::None);
        assert!(drag_eff.drag_window);
        let max_eff = model.reduce(AppEvent::Hit {
            target: HitTarget::WindowMaximize,
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(max_eff.damage, DamageKind::Chrome);
        assert!(max_eff.toggle_maximize);

        // SampleTick on live session -> Chrome (first sample populates RAM bytes).
        #[cfg(windows)]
        assert_eq!(
            model.reduce(AppEvent::SampleTick).damage,
            DamageKind::Chrome
        );

        // CloseRequested -> Chrome (opens confirm); ConfirmOk -> Chrome + exit_app.
        assert_eq!(
            model.reduce(AppEvent::CloseRequested).damage,
            DamageKind::Chrome
        );
        let exit_eff = model.reduce(AppEvent::Hit {
            target: HitTarget::ConfirmOk,
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(exit_eff.damage, DamageKind::Chrome);
        assert!(exit_eff.exit_app);
    }

    #[test]
    fn not_found_only_sessions_do_not_trigger_sampling() {
        let mut model = AppModel::new(Arc::new(|| {}));
        let _nf = spawn_missing_session(&mut model);
        assert!(!model.has_live_processes());
        assert!(!should_sample_sessions(true, model.has_live_processes()));
        assert_eq!(model.reduce(AppEvent::SampleTick).damage, DamageKind::None);
    }

    #[test]
    fn unknown_exit_code_maps_to_exited_unknown_status() {
        assert_eq!(
            to_ui_status(&SessionState::Finished(None)),
            SessionStatus::ExitedUnknown
        );
        assert_eq!(
            to_ui_status(&SessionState::Error(None)),
            SessionStatus::ExitedUnknown
        );
        assert_eq!(
            to_ui_status(&SessionState::Finished(Some(0))),
            SessionStatus::Finished
        );
        assert_eq!(
            to_ui_status(&SessionState::Error(Some(7))),
            SessionStatus::Error(7)
        );
    }

    #[test]
    fn usage_updated_maps_quota_context_and_waiting_approval_with_exact_damage() {
        use ade_ui::sample::{ContextRing, Provider};
        use ade_usage::{
            AgyGroupKind, AgyGroupQuota, AgyPlanKind, AgyQuotaSnapshot, ClaudeQuotaSummary,
            ClaudeSessionState, ClaudeSessionUsage, CodexSnapshot, QuotaWindow,
        };
        use std::collections::BTreeMap;

        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        let now = 1_800_010_000i64;
        model.set_usage_clock_for_test(now, 0);

        // Spawn fake Claude, Codex, and agy sessions (no real agent CLIs launched!).
        let cwd = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
        let prog = if cfg!(windows) { "cmd.exe" } else { "sh" };
        let args = if cfg!(windows) {
            vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()]
        } else {
            vec!["-c".into(), "sleep 20".into()]
        };
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: cwd.clone(),
            program: prog.into(),
            args: args.clone(),
        });
        let claude_id = model.active_session.unwrap();
        let claude_pid = model
            .manager
            .session(claude_id)
            .unwrap()
            .root_pid()
            .unwrap();

        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Codex,
            cwd: cwd.clone(),
            program: prog.into(),
            args: args.clone(),
        });
        let codex_id = model.active_session.unwrap();

        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Agy,
            cwd,
            program: prog.into(),
            args,
        });
        let agy_id = model.active_session.unwrap();

        // Initially all providers Unknown and all context rings Unknown.
        assert!(
            model
                .ui
                .quota
                .iter()
                .all(|q| matches!(q, QuotaProviderState::Unknown { .. }))
        );
        assert_eq!(
            model
                .ui
                .session_by_id(&claude_id.as_ui_id())
                .unwrap()
                .context_ring(),
            ContextRing::Unknown
        );

        let mut claude_sessions = BTreeMap::new();
        claude_sessions.insert(
            claude_id.as_ui_id(),
            ClaudeSessionUsage {
                context_remaining_pct: Some(74),
                model_display_name: Some("Sonnet Synth".into()),
                updated_at_epoch: Some(now - 30),
            },
        );
        let mut claude_pid_status = BTreeMap::new();
        claude_pid_status.insert(
            claude_pid,
            ClaudeSessionState {
                pid: claude_pid,
                status: ClaudeRuntimeStatus::Waiting,
                status_updated_at_epoch: Some(now - 5),
            },
        );

        let snap = UsageSnapshot {
            claude_quota: Some(ClaudeQuotaSummary {
                five_hour: Some(QuotaWindow::from_used_pct(
                    40.0,
                    Some(now + 7200),
                    Some(300),
                )),
                seven_day: Some(QuotaWindow::from_used_pct(
                    25.0,
                    Some(now + 259_200),
                    Some(10_080),
                )),
                updated_at_epoch: Some(now - 20),
            }),
            claude_sessions,
            claude_pid_status,
            codex: Some(CodexSnapshot {
                primary_quota: Some(QuotaWindow::from_used_pct(
                    38.0,
                    Some(now + 1_555_200),
                    Some(43_200),
                )),
                secondary_quota: None,
                context_remaining_pct: Some(68),
                context_window_size: Some(200_000),
                last_input_tokens: Some(64_000),
                event_timestamp_epoch: Some(now - 3600), // 1h old => stale!
                updated_at_epoch: Some(now - 3600),
                parse_errors: 0,
            }),
            agy: Some(AgyQuotaSnapshot {
                plan: AgyPlanKind::ProOrUltra,
                groups: vec![
                    AgyGroupQuota {
                        kind: AgyGroupKind::Gemini,
                        display_name: "Gemini".into(),
                        five_hour: Some(QuotaWindow::from_remaining_fraction(
                            0.87,
                            Some(now + 10_800),
                            Some(300),
                        )),
                        weekly: Some(QuotaWindow::from_remaining_fraction(
                            0.89,
                            Some(now + 432_000),
                            Some(10_080),
                        )),
                    },
                    AgyGroupQuota {
                        kind: AgyGroupKind::ClaudeAndGpt,
                        display_name: "Claude ve GPT".into(),
                        five_hour: Some(QuotaWindow::from_remaining_fraction(1.0, None, Some(300))),
                        weekly: Some(QuotaWindow::from_remaining_fraction(
                            0.50,
                            Some(now + 432_000),
                            Some(10_080),
                        )),
                    },
                ],
                updated_at_epoch: Some(now - 10),
                context_remaining_pct: None,
                session_status_known: false,
            }),
        };

        // First UsageUpdated with new data -> Chrome damage.
        let eff1 = model.reduce(AppEvent::UsageUpdated(Box::new(snap.clone())));
        assert_eq!(eff1.damage, DamageKind::Chrome);

        // Verify Claude session context ring and WaitingApproval status ("Dikkat isteyenler").
        let claude_entry = model.ui.session_by_id(&claude_id.as_ui_id()).unwrap();
        assert_eq!(
            claude_entry.context_ring(),
            ContextRing::Known {
                remaining_pct: 74,
                stale: false
            }
        );
        assert_eq!(claude_entry.status, SessionStatus::WaitingApproval);

        // Verify Codex session context ring is known + stale, and agy ring stays Unknown.
        let codex_entry = model.ui.session_by_id(&codex_id.as_ui_id()).unwrap();
        assert_eq!(
            codex_entry.context_ring(),
            ContextRing::Known {
                remaining_pct: 68,
                stale: true
            }
        );
        let agy_entry = model.ui.session_by_id(&agy_id.as_ui_id()).unwrap();
        assert_eq!(agy_entry.context_ring(), ContextRing::Unknown);

        // Verify quota strip values for Claude, Codex (stale note), and agy (2 groups + chip).
        assert_eq!(model.ui.quota.len(), 3);
        match &model.ui.quota[0] {
            QuotaProviderState::Data(d) => {
                assert_eq!(d.provider, Provider::Claude);
                assert_eq!(d.bars[0].remaining_pct, Some(60));
                assert_eq!(d.bars[1].remaining_pct, Some(75));
            }
            other => panic!("expected Claude Data, got {other:?}"),
        }
        match &model.ui.quota[1] {
            QuotaProviderState::Data(d) => {
                assert_eq!(d.provider, Provider::Codex);
                assert_eq!(d.bars[0].label, "30 günlük");
                assert_eq!(d.bars[0].remaining_pct, Some(62));
                assert!(d.bars[0].stale);
                assert!(d.note_stale);
                assert!(
                    d.note
                        .as_deref()
                        .unwrap()
                        .starts_with("eski · son güncelleme ")
                );
            }
            other => panic!("expected Codex Data, got {other:?}"),
        }
        match &model.ui.quota[2] {
            QuotaProviderState::Data(d) => {
                assert_eq!(d.provider, Provider::Agy);
                assert!(d.sub_group.is_none());
                assert_eq!(d.bars.len(), 1);
                assert_eq!(d.bars[0].remaining_pct, Some(50));
                let chip = d.chip.as_ref().expect("multi-group disclosure chevron");
                assert!(chip.label.is_empty());
                assert!(chip.pct_text.is_empty());
            }
            other => panic!("expected agy Data, got {other:?}"),
        }

        // Identical UsageUpdated MUST NOT produce damage (zero wasted redraws).
        let eff_same = model.reduce(AppEvent::UsageUpdated(Box::new(snap)));
        assert_eq!(eff_same.damage, DamageKind::None);

        model.manager.terminate_all();
    }

    #[test]
    fn quota_click_and_ctrl_r_trigger_agy_refresh_without_forwarding_key() {
        let mut model = AppModel::new(Arc::new(|| {}));
        // Clicking Claude/Codex triggers local-only rescan (no agy subprocess).
        let local_eff = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaProvider(0),
            pointer_logical: (120.0, 760.0),
        });
        assert!(local_eff.rescan_local_usage);
        assert!(!local_eff.refresh_agy_quota);

        // Clicking agy sets refreshing state + triggers agy refresh & local rescan.
        let hit_eff = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaProvider(2),
            pointer_logical: (400.0, 760.0),
        });
        assert!(hit_eff.refresh_agy_quota);
        assert!(hit_eff.rescan_local_usage);
        assert!(model.ui.quota_refreshing);
        assert_eq!(hit_eff.damage, DamageKind::Chrome);

        let key_eff = model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("r".into()),
            text: Some("r".into()),
            mods: KeyMods {
                ctrl: true,
                shift: false,
                alt: false,
            },
        });
        assert!(key_eff.refresh_agy_quota);
        assert!(key_eff.rescan_local_usage);
        assert!(!key_eff.forward_terminal_key);
        assert_eq!(key_eff.damage, DamageKind::Chrome);
    }

    #[test]
    fn usage_error_shows_safe_hint_and_requests_chrome_damage() {
        let mut model = AppModel::new(Arc::new(|| {}));
        let effects = model.reduce(AppEvent::UsageError(
            ade_usage::AgyFetchError::Unauthorized.user_hint_tr(),
        ));
        assert_eq!(effects.damage, DamageKind::Chrome);
        let toast = model.ui.toast.as_ref().expect("usage error toast");
        assert_eq!(toast.title, "Kota yenilenemedi");
        assert_eq!(toast.body.as_deref(), Some("agy oturumu açılmamış · agy ile giriş yap"));
    }

    #[test]
    fn agy_quota_click_opens_popover_with_second_group_in_ui_state_and_closes_cleanly() {
        use ade_usage::{AgyGroupKind, AgyGroupQuota, AgyPlanKind, AgyQuotaSnapshot, QuotaWindow};

        let mut model = AppModel::new(Arc::new(|| {}));
        let now = 1_800_010_000i64;
        model.set_usage_clock_for_test(now, 0);

        let snap = UsageSnapshot {
            agy: Some(AgyQuotaSnapshot {
                plan: AgyPlanKind::ProOrUltra,
                groups: vec![
                    AgyGroupQuota {
                        kind: AgyGroupKind::Gemini,
                        display_name: "Gemini".into(),
                        five_hour: Some(QuotaWindow::from_remaining_fraction(
                            0.87,
                            Some(now + 10_800),
                            Some(300),
                        )),
                        weekly: Some(QuotaWindow::from_remaining_fraction(
                            0.89,
                            Some(now + 432_000),
                            Some(10_080),
                        )),
                    },
                    AgyGroupQuota {
                        kind: AgyGroupKind::ClaudeAndGpt,
                        display_name: "Claude ve GPT".into(),
                        five_hour: Some(QuotaWindow::from_remaining_fraction(
                            0.64,
                            Some(now + 3_600),
                            Some(300),
                        )),
                        weekly: Some(QuotaWindow::from_remaining_fraction(
                            0.50,
                            Some(now + 432_000),
                            Some(10_080),
                        )),
                    },
                ],
                updated_at_epoch: Some(now - 5),
                context_remaining_pct: None,
                session_status_known: false,
            }),
            ..Default::default()
        };

        let eff_update = model.reduce(AppEvent::UsageUpdated(Box::new(snap)));
        assert_eq!(eff_update.damage, DamageKind::Chrome);
        assert!(model.ui.agy_popover.is_none());

        // 1. Click agy secondary-group chip -> popover opens with BOTH groups in UiState.
        let eff_open = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaChip(2),
            pointer_logical: (1180.0, 920.0),
        });
        assert_eq!(eff_open.damage, DamageKind::Chrome);
        let groups = model
            .ui
            .agy_popover
            .as_ref()
            .expect("agy popover must open on chip click");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "Gemini");
        assert!(groups[0].active);
        assert_eq!(groups[0].bars[0].remaining_pct, Some(87));
        assert_eq!(groups[0].bars[1].remaining_pct, Some(89));

        assert_eq!(groups[1].name, "Claude ve GPT");
        assert!(!groups[1].active);
        assert_eq!(groups[1].bars.len(), 2);
        assert_eq!(groups[1].bars[0].label, "5 saatlik");
        assert_eq!(groups[1].bars[0].remaining_pct, Some(64));
        assert_eq!(groups[1].bars[0].reset_text, "1 sa sonra");
        assert_eq!(groups[1].bars[1].label, "Haftalık");
        assert_eq!(groups[1].bars[1].remaining_pct, Some(50));
        assert_eq!(groups[1].bars[1].reset_text, "5 gün sonra");

        match &model.ui.quota[2] {
            QuotaProviderState::Data(d) => {
                assert!(d.chip.as_ref().unwrap().open);
            }
            other => panic!("expected agy Data, got {other:?}"),
        }

        // 2. Clicking inside popover keeps it open with no extra damage.
        let eff_inside = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaPopover,
            pointer_logical: (1100.0, 820.0),
        });
        assert_eq!(eff_inside.damage, DamageKind::None);
        assert!(model.ui.agy_popover.is_some());

        // 3. Clicking chip again closes the popover.
        let eff_close = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaChip(2),
            pointer_logical: (1180.0, 920.0),
        });
        assert_eq!(eff_close.damage, DamageKind::Chrome);
        assert!(model.ui.agy_popover.is_none());

        // 4. Clicking agy quota strip slot opens popover and triggers agy refresh; Escape closes it.
        let eff_strip = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaProvider(2),
            pointer_logical: (1020.0, 920.0),
        });
        assert_eq!(eff_strip.damage, DamageKind::Chrome);
        assert!(eff_strip.refresh_agy_quota);
        assert!(model.ui.agy_popover.is_some());

        let eff_esc = model.reduce(AppEvent::KeyPress {
            key: AppKey::Escape,
            text: None,
            mods: KeyMods::default(),
        });
        assert_eq!(eff_esc.damage, DamageKind::Chrome);
        assert!(model.ui.agy_popover.is_none());
    }

    #[cfg(windows)]
    struct ModelEnvGuard {
        key: String,
        prev: Option<std::ffi::OsString>,
    }

    #[cfg(windows)]
    impl ModelEnvGuard {
        fn set(key: &str, val: &std::ffi::OsStr) -> Self {
            let prev = std::env::var_os(key);
            unsafe {
                std::env::set_var(key, val);
            }
            Self {
                key: key.to_owned(),
                prev,
            }
        }
    }

    #[cfg(windows)]
    impl Drop for ModelEnvGuard {
        fn drop(&mut self) {
            unsafe {
                if let Some(prev) = &self.prev {
                    std::env::set_var(&self.key, prev);
                } else {
                    std::env::remove_var(&self.key);
                }
            }
        }
    }

    #[test]
    #[cfg(windows)]
    fn mcp_panel_save_flow_restarts_only_target_claude_session_and_supports_esc_enter() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "miny-model-mcp-flow-{}-{nanos}",
            std::process::id()
        ));
        let tmp_dir = dir.join("tmp");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let fake_claude = dir.join("fake_claude.cmd");
        let fake_helper = dir.join("miny-status.exe");
        let claude_cfg = dir.join("claude.json");
        std::fs::write(&fake_claude, "@echo off\r\nping -n 25 127.0.0.1 >NUL\r\n").unwrap();
        std::fs::write(&fake_helper, b"fake").unwrap();
        std::fs::write(
            &claude_cfg,
            r#"{
                "mcpServers": {
                    "filesystem": {
                        "type": "stdio",
                        "command": "C:\\CANARY_DIR\\npx.cmd",
                        "env": { "SECRET": "CANARY_ENV_VAL" }
                    },
                    "remote-docs": {
                        "type": "http",
                        "url": "https://secret.invalid/CANARY_URL",
                        "headers": { "Authorization": "Bearer CANARY_TOK" }
                    }
                }
            }"#,
        )
        .unwrap();

        let _tmp_env = ModelEnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _mcp_tmp = ModelEnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _helper_env = ModelEnvGuard::set("MINY_STATUS_BIN", fake_helper.as_os_str());
        let _cfg_env = ModelEnvGuard::set("MINY_CLAUDE_CONFIG_PATH", claude_cfg.as_os_str());
        let _claude_env = ModelEnvGuard::set("MINY_CLAUDE_BIN", fake_claude.as_os_str());
        // These tests exercise the `--continue` restart path itself (no transcript is available).
        let _no_transcript = ModelEnvGuard::set("MINY_NO_TRANSCRIPT", std::ffi::OsStr::new("1"));

        let mut model = AppModel::new(Arc::new(|| {}));
        model.set_mcp_config_path_for_test(Some(claude_cfg.clone()));

        // Spawn sibling Shell session first, then Claude session.
        let sibling = spawn_long_session(&mut model);
        assert_eq!(model.ui.active_mcp_count, None);
        let sibling_pid = model.manager.session(sibling).unwrap().root_pid().unwrap();

        model.reduce(AppEvent::SpawnInitial {
            agent: ProcessAgent::Claude,
            cwd: dir.clone(),
            shell: None,
        });
        let claude_id = model.active_session.expect("claude active");
        let orig_claude_pid = model
            .manager
            .session(claude_id)
            .unwrap()
            .root_pid()
            .unwrap();
        assert_eq!(model.ui.active_mcp_count, Some(0));

        // Open MCP panel via header button -> 2 servers, NONE checked, 0 MB (no fake MB), no CANARY.
        model.reduce(AppEvent::Hit {
            target: HitTarget::McpButton,
            pointer_logical: (900.0, 70.0),
        });
        let panel = model.ui.mcp_panel.as_ref().expect("mcp panel open");
        assert_eq!(panel.servers.len(), 2);
        assert!(panel.servers.iter().all(|s| !s.enabled && s.ram_mb == 0));
        let dump = format!("{panel:?}");
        for canary in ["CANARY_DIR", "CANARY_ENV_VAL", "CANARY_URL", "CANARY_TOK"] {
            assert!(
                !dump.contains(canary),
                "CANARY leaked into UI panel: {canary}"
            );
        }

        // Toggle row 0 then press Escape -> cancels without restarting Claude.
        model.reduce(AppEvent::Hit {
            target: HitTarget::McpServerToggle(0),
            pointer_logical: (950.0, 180.0),
        });
        assert!(model.ui.mcp_panel.as_ref().unwrap().servers[0].enabled);
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Escape,
            text: None,
            mods: KeyMods::default(),
        });
        assert!(model.ui.mcp_panel.is_none());
        assert_eq!(
            model
                .manager
                .session(claude_id)
                .unwrap()
                .root_pid()
                .unwrap(),
            orig_claude_pid,
            "Escape must not restart Claude"
        );

        // Open panel via Ctrl+M, toggle row 0 ("filesystem"), press Enter -> opens Confirm dialog first!
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("m".into()),
            text: Some("m".into()),
            mods: KeyMods {
                ctrl: true,
                shift: false,
                alt: false,
            },
        });
        assert!(model.ui.mcp_panel.is_some());
        model.reduce(AppEvent::Hit {
            target: HitTarget::McpServerToggle(0),
            pointer_logical: (950.0, 180.0),
        });
        // Before saving, row 0 shows PendingApply and badge shows unapplied count.
        assert_eq!(
            model.ui.mcp_panel.as_ref().unwrap().servers[0].status,
            McpServerStatus::PendingApply
        );

        // Press Enter (or click McpSave) -> opens Confirm dialog WITHOUT restarting yet!
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Enter,
            text: None,
            mods: KeyMods::default(),
        });
        let confirm = model
            .ui
            .confirm
            .as_ref()
            .expect("confirm dialog must open before MCP restart");
        assert!(confirm.body.contains("--continue"));
        assert!(confirm.body.contains("filesystem"));
        assert!(!confirm.destructive);
        assert!(model.ui.mcp_panel.is_some(), "MCP panel stays open behind confirm");
        assert_eq!(
            model
                .manager
                .session(claude_id)
                .unwrap()
                .root_pid()
                .unwrap(),
            orig_claude_pid,
            "Claude must NOT restart before user confirms"
        );

        // Press Escape on Confirm -> closes ONLY Confirm, MCP panel remains open, nothing restarts!
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Escape,
            text: None,
            mods: KeyMods::default(),
        });
        assert!(model.ui.confirm.is_none());
        assert!(
            model.ui.mcp_panel.is_some(),
            "Esc on MCP confirm must keep MCP panel open"
        );
        assert!(
            model.ui.mcp_panel.as_ref().unwrap().servers[0].enabled,
            "toggled server selection must be preserved"
        );
        assert_eq!(
            model
                .manager
                .session(claude_id)
                .unwrap()
                .root_pid()
                .unwrap(),
            orig_claude_pid,
            "Esc on MCP confirm must not restart Claude"
        );

        // Save again and Confirm with Enter -> NOW restarts ONLY Claude!
        model.reduce(AppEvent::Hit {
            target: HitTarget::McpSave,
            pointer_logical: (920.0, 420.0),
        });
        assert!(model.ui.confirm.is_some());
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Enter,
            text: None,
            mods: KeyMods::default(),
        });

        assert!(model.ui.confirm.is_none());
        assert!(model.ui.mcp_panel.is_none());
        assert_eq!(model.ui.active_mcp_count, Some(1));
        assert_eq!(model.active_session, Some(claude_id));
        let badge = model
            .ui
            .active_mcp_badge
            .as_ref()
            .expect("verified MCP badge present");
        assert!(
            badge.label.contains("başlatılıyor…") || badge.label.contains("aktif"),
            "unexpected post-restart badge: {:?}",
            badge
        );
        let new_claude_pid = model
            .manager
            .session(claude_id)
            .unwrap()
            .root_pid()
            .unwrap();
        assert_ne!(new_claude_pid, orig_claude_pid);
        assert_eq!(
            model.manager.session(sibling).unwrap().root_pid().unwrap(),
            sibling_pid,
            "sibling session must continue untouched"
        );
        let args = model.manager.session(claude_id).unwrap().command_args();
        assert!(args.iter().any(|a| a == "--continue"));
        assert!(args.iter().any(|a| a == "--mcp-config"));
        assert!(args.iter().any(|a| a == "--strict-mcp-config"));

        // After 20s grace window elapses with no matching npx/node child process -> honest warning badge!
        model
            .mcp_restarted_at
            .insert(claude_id, Instant::now() - Duration::from_secs(25));
        model.sync_ui();
        let warn_badge = model
            .ui
            .active_mcp_badge
            .as_ref()
            .expect("warning badge after grace");
        assert_eq!(warn_badge.tone, McpBadgeTone::Warning);
        assert!(
            warn_badge.label.contains("0/1 çalışmıyor"),
            "expected honest 0/1 çalışmıyor warning, got {:?}",
            warn_badge
        );

        model.manager.terminate_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn ram_warning_banner_threshold_dismiss_25pct_retrigger_and_continue_restart() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        // This test exercises the `--continue` restart path itself (no transcript is available).
        let _no_transcript = ModelEnvGuard::set("MINY_NO_TRANSCRIPT", std::ffi::OsStr::new("1"));
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "miny-model-ram-banner-{}-{nanos}",
            std::process::id()
        ));
        let tmp_dir = dir.join("tmp");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let fake_bin = dir.join("fake_agent.cmd");
        let fake_helper = dir.join("miny-status.exe");
        std::fs::write(&fake_bin, "@echo off\r\nping -n 25 127.0.0.1 >NUL\r\n").unwrap();
        std::fs::write(&fake_helper, b"fake").unwrap();

        let _tmp_env = ModelEnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _mcp_tmp = ModelEnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _helper_env = ModelEnvGuard::set("MINY_STATUS_BIN", fake_helper.as_os_str());
        let _claude_env = ModelEnvGuard::set("MINY_CLAUDE_BIN", fake_bin.as_os_str());
        let _codex_env = ModelEnvGuard::set("MINY_CODEX_BIN", fake_bin.as_os_str());
        let _agy_env = ModelEnvGuard::set("MINY_AGY_BIN", fake_bin.as_os_str());

        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnInitial {
            agent: ProcessAgent::Claude,
            cwd: dir.clone(),
            shell: None,
        });
        let claude_id = model.active_session.unwrap();
        let claude_pid = model
            .manager
            .session(claude_id)
            .unwrap()
            .root_pid()
            .unwrap();

        let mib = 1024_u64 * 1024;
        // 1. Below default 1536 MiB -> no banner.
        model.reduce(AppEvent::ApplySessionRam {
            session_id: claude_id,
            ram_bytes: Some(1500 * mib),
        });
        assert!(model.ui.banner.is_none());

        // 2. At 1536 MiB -> yellow warning banner appears; NO automatic restart!
        model.reduce(AppEvent::ApplySessionRam {
            session_id: claude_id,
            ram_bytes: Some(1536 * mib),
        });
        let banner = model.ui.banner.as_ref().expect("RAM banner should appear");
        assert_eq!(banner.tone, BannerTone::Warning);
        assert!(banner.message.contains("Bu oturum çok RAM harcıyor"));
        assert!(banner.message.contains("--continue"));
        assert_eq!(
            banner.primary_btn.as_deref(),
            Some("Yeniden başlat (devam et)")
        );
        assert_eq!(banner.secondary_btn.as_deref(), Some("Şimdilik kalsın"));
        assert_eq!(
            model
                .manager
                .session(claude_id)
                .unwrap()
                .root_pid()
                .unwrap(),
            claude_pid,
            "RAM warning must NEVER auto-restart"
        );

        // 3. Dismiss ("Şimdilik kalsın") -> hides banner until RAM reaches +25% (1920 MiB).
        model.reduce(AppEvent::Hit {
            target: HitTarget::BannerSecondary,
            pointer_logical: (600.0, 120.0),
        });
        assert!(model.ui.banner.is_none());

        model.reduce(AppEvent::ApplySessionRam {
            session_id: claude_id,
            ram_bytes: Some(1800 * mib),
        });
        assert!(
            model.ui.banner.is_none(),
            "dismissed banner must stay hidden below +25% threshold"
        );

        model.reduce(AppEvent::ApplySessionRam {
            session_id: claude_id,
            ram_bytes: Some(1920 * mib),
        });
        assert!(
            model.ui.banner.is_some(),
            "banner must reappear once RAM reaches +25% above threshold"
        );

        // 4. User clicks "Yeniden başlat (devam et)" -> restarts with --continue preserving ID & tab index.
        let tab_idx_before = model
            .ui
            .open_tabs
            .iter()
            .position(|id| id == &claude_id.as_ui_id());
        model.reduce(AppEvent::Hit {
            target: HitTarget::BannerPrimary,
            pointer_logical: (400.0, 120.0),
        });
        assert!(model.ui.banner.is_none());
        assert_ne!(
            model
                .manager
                .session(claude_id)
                .unwrap()
                .root_pid()
                .unwrap(),
            claude_pid
        );
        assert_eq!(
            model
                .ui
                .open_tabs
                .iter()
                .position(|id| id == &claude_id.as_ui_id()),
            tab_idx_before
        );
        assert!(
            model
                .manager
                .session(claude_id)
                .unwrap()
                .command_args()
                .iter()
                .any(|a| a == "--continue")
        );

        // 5. Codex session over threshold -> banner with resume --last + user restart works.
        model.reduce(AppEvent::SpawnInitial {
            agent: ProcessAgent::Codex,
            cwd: dir.clone(),
            shell: None,
        });
        let codex_id = model.active_session.unwrap();
        model.reduce(AppEvent::ApplySessionRam {
            session_id: codex_id,
            ram_bytes: Some(1600 * mib),
        });
        let codex_banner = model.ui.banner.as_ref().expect("Codex RAM banner");
        assert!(codex_banner.message.contains("resume --last"));
        assert!(codex_banner.primary_btn.is_some());
        model.reduce(AppEvent::Hit {
            target: HitTarget::BannerPrimary,
            pointer_logical: (400.0, 120.0),
        });
        assert!(
            model
                .manager
                .session(codex_id)
                .unwrap()
                .command_args()
                .windows(2)
                .any(|w| w == ["resume", "--last"])
        );

        // 6. Shell session over threshold -> banner explains --continue unsupported (primary_btn = None).
        let shell_id = spawn_long_session(&mut model);
        model.reduce(AppEvent::ApplySessionRam {
            session_id: shell_id,
            ram_bytes: Some(1600 * mib),
        });
        let shell_banner = model.ui.banner.as_ref().expect("Shell RAM banner");
        assert!(shell_banner.primary_btn.is_none());
        assert!(shell_banner.secondary_btn.is_some());

        // 7. Raising RAM threshold in Settings (1.5 GB -> 2 GB) clears banner for 1600 MiB session.
        model.reduce(AppEvent::Hit {
            target: HitTarget::SettingsRamStep(1),
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(model.settings.ram_warning_threshold_mb, 2048);
        assert!(model.ui.banner.is_none());

        model.manager.terminate_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn settings_and_persistence_flow_round_trips_and_restores_without_crashing() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "miny-model-persist-flow-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&dir).unwrap();
        let state_path = dir.join("state.json");

        let mut model = AppModel::new(Arc::new(|| {}));
        let rev0 = model.state_revision;

        // Open settings panel & change all 6 settings.
        model.reduce(AppEvent::Hit {
            target: HitTarget::Settings,
            pointer_logical: (260.0, 760.0),
        });
        assert!(model.ui.settings_panel.is_some());

        model.reduce(AppEvent::Hit {
            target: HitTarget::SettingsViewMode(ViewMode::Ministur),
            pointer_logical: (0.0, 0.0),
        });
        model.reduce(AppEvent::Hit {
            target: HitTarget::SettingsRamStep(1),
            pointer_logical: (0.0, 0.0),
        });
        model.reduce(AppEvent::Hit {
            target: HitTarget::SettingsToggleRestore,
            pointer_logical: (0.0, 0.0),
        });
        let eff_font = model.reduce(AppEvent::Hit {
            target: HitTarget::SettingsFontStep(1),
            pointer_logical: (0.0, 0.0),
        });
        assert!(eff_font.terminal_font_scale_changed);
        let eff_claude = model.reduce(AppEvent::Hit {
            target: HitTarget::SettingsToggleClaudeStatus,
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(eff_claude.claude_status_changed, Some(false));
        assert!(!model.manager.claude_status_enabled());
        model.reduce(AppEvent::Hit {
            target: HitTarget::SettingsToggleAgyAutoRefresh,
            pointer_logical: (0.0, 0.0),
        });
        model.reduce(AppEvent::WindowGeometryChanged(WindowPlacement {
            x: 100,
            y: 50,
            width: 1360,
            height: 820,
            maximized: false,
            monitor: Some("DISPLAY1".into()),
        }));
        assert!(model.state_revision > rev0);

        // Close settings via Escape.
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Escape,
            text: None,
            mods: KeyMods::default(),
        });
        assert!(model.ui.settings_panel.is_none());

        // Spawn 2 sessions, close tab on first, save snapshot.
        let s1 = spawn_long_session(&mut model);
        let _s2 = spawn_long_session(&mut model);
        model.manager.close_tab(s1);
        model.sync_ui();
        assert!(!model.manager.session(s1).unwrap().info.tab_open);

        // Clean app exit must capture exit_state_snapshot BEFORE clearing sessions.
        model.reduce(AppEvent::CloseRequested);
        let exit_eff = model.reduce(AppEvent::Hit {
            target: HitTarget::ConfirmOk,
            pointer_logical: (0.0, 0.0),
        });
        assert!(exit_eff.exit_app);
        let mut snap = model
            .exit_state_snapshot
            .take()
            .expect("exit snapshot captured before clear");
        assert_eq!(snap.sessions.len(), 2);
        assert!(!snap.sessions[0].tab_open);
        assert!(snap.sessions[1].tab_open);

        // Add a missing-folder session to test graceful NotFound restore.
        snap.sessions.push(PersistedSession {
            agent: PersistedAgent::Claude,
            cwd: dir.join("missing-dir-xyz").to_string_lossy().into_owned(),
            title: "silinmis-proje".into(),
            tab_open: true,
            resume_id: None,
        });
        ade_state::save_state_atomic(&state_path, &snap).expect("save state");

        let loaded = match ade_state::load_state(&state_path) {
            ade_state::StateLoadOutcome::Loaded(s) => s,
            other => panic!("expected Loaded, got {other:?}"),
        };
        let mut model2 = AppModel::new(Arc::new(|| {}));
        model2.apply_persisted_state(&loaded);
        assert_eq!(model2.settings.view_mode, PersistedViewMode::Code);
        assert_eq!(model2.settings.ram_warning_threshold_mb, 2048);
        assert!(!model2.settings.restore_sessions_on_startup);
        assert_eq!(model2.settings.terminal_font_scale_pct, 110);
        assert!(!model2.settings.claude_status_enabled);
        assert!(!model2.settings.agy_auto_refresh_on_startup);

        let (started, failed) = model2.restore_saved_sessions(&loaded);
        assert_eq!(started, 2);
        assert_eq!(failed, 1);
        assert_eq!(model2.manager.sessions().len(), 3);
        assert_eq!(
            model2.manager.sessions()[0].info.state,
            SessionState::ClosedTab
        );
        assert_eq!(
            model2.manager.sessions()[2].info.state,
            SessionState::NotFound
        );
        assert!(
            model2
                .ui
                .toast
                .as_ref()
                .is_some_and(|t| t.title.contains("geri yüklendi"))
        );

        model2.manager.terminate_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    #[cfg(windows)]
    fn immediate_continue_failure_shows_honest_warning_toast() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_or(0, |d| d.as_nanos());
        let dir = std::env::temp_dir().join(format!(
            "miny-model-continue-fail-{}-{nanos}",
            std::process::id()
        ));
        let tmp_dir = dir.join("tmp");
        std::fs::create_dir_all(&tmp_dir).unwrap();
        let fake_claude = dir.join("fake_claude_fail_continue.cmd");
        let fake_helper = dir.join("miny-status.exe");
        // Succeeds on initial run (sleeps), fails immediately with code 1 when `--continue` is passed.
        std::fs::write(
            &fake_claude,
            "@echo off\r\necho %* | findstr /C:\"--continue\" >NUL && exit /b 1\r\nping -n 20 127.0.0.1 >NUL\r\n",
        )
        .unwrap();
        std::fs::write(&fake_helper, b"fake").unwrap();

        let _tmp_env = ModelEnvGuard::set("MINY_SETTINGS_TMP_DIR", tmp_dir.as_os_str());
        let _mcp_tmp = ModelEnvGuard::set("MINY_MCP_TMP_DIR", tmp_dir.as_os_str());
        let _helper_env = ModelEnvGuard::set("MINY_STATUS_BIN", fake_helper.as_os_str());
        let _claude_env = ModelEnvGuard::set("MINY_CLAUDE_BIN", fake_claude.as_os_str());
        // These tests exercise the `--continue` restart path itself (no transcript is available).
        let _no_transcript = ModelEnvGuard::set("MINY_NO_TRANSCRIPT", std::ffi::OsStr::new("1"));
        // These tests exercise the `--continue` restart path itself (no transcript is available).
        let _no_transcript = ModelEnvGuard::set("MINY_NO_TRANSCRIPT", std::ffi::OsStr::new("1"));

        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnInitial {
            agent: ProcessAgent::Claude,
            cwd: dir.clone(),
            shell: None,
        });
        let id = model.active_session.unwrap();
        model.reduce(AppEvent::ApplySessionRam {
            session_id: id,
            ram_bytes: Some(2000 * 1024 * 1024),
        });
        model.reduce(AppEvent::Hit {
            target: HitTarget::BannerPrimary,
            pointer_logical: (400.0, 120.0),
        });

        let deadline = Instant::now() + Duration::from_secs(6);
        while Instant::now() < deadline {
            model.reduce(AppEvent::TerminalWake);
            if matches!(
                model.manager.session(id).unwrap().info.state,
                SessionState::Error(Some(1))
            ) {
                break;
            }
            std::thread::sleep(Duration::from_millis(25));
        }
        assert_eq!(
            model.manager.session(id).unwrap().info.state,
            SessionState::Error(Some(1))
        );
        let toast = model
            .ui
            .toast
            .as_ref()
            .expect("honest warning toast on immediate --continue exit");
        assert_eq!(toast.tone, ToastTone::Warning);
        assert!(toast.title.contains("--continue"));

        model.manager.terminate_all();
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn no_sessions_shows_welcome_and_hover_is_time_based() {
        let mut model = AppModel::new(Arc::new(|| {}));
        model.motion.reduced_motion = false;
        assert!(matches!(model.ui.content, MainContent::Welcome { .. }));
        model.reduce(AppEvent::WindowPress {
            target: Some(2),
            pressed: true,
        });
        assert!(model.ui.window_button_pressed[2]);
        model.reduce(AppEvent::WindowPress {
            target: None,
            pressed: false,
        });
        assert_eq!(model.ui.window_button_pressed, [false; 3]);
        let t0 = Instant::now();
        model.reduce(AppEvent::WindowHover {
            target: Some(2),
            at: t0,
        });
        assert!(model.advance_window_hover(t0 + Duration::from_millis(70)));
        assert!(model.window_hover[2] > 0.8);
        assert!(model.window_hover_animating());
        assert!(model.advance_window_hover(t0 + Duration::from_millis(150)));
        assert!(!model.window_hover_animating());
        assert!((model.window_hover[2] - 1.0).abs() < 0.001);
        model.reduce(AppEvent::WindowHover {
            target: None,
            at: t0 + Duration::from_millis(151),
        });
        model.advance_window_hover(t0 + Duration::from_millis(300));
        assert!(model.window_hover.iter().all(|value| *value < 0.001));
        assert!(!model.window_hover_animating());
    }

    #[test]
    fn color_theme_switching_updates_immediately_persists_and_cursor_left_fades_hover() {
        let mut model = AppModel::new(Arc::new(|| {}));
        assert_eq!(model.ui.color_theme, ColorTheme::Nane);
        assert_eq!(model.active_theme().color_theme, ColorTheme::Nane);

        // Open settings and switch to Beyaz (light theme)
        let _ = model.reduce(AppEvent::Hit {
            target: HitTarget::Settings,
            pointer_logical: (0.0, 0.0),
        });
        assert!(model.ui.settings_panel.is_some());
        let rev_before = model.state_revision;
        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::SettingsColorTheme(ColorTheme::Beyaz),
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(eff.damage, DamageKind::Chrome);
        assert!(model.state_revision > rev_before);
        assert_eq!(model.settings.theme, PersistedColorTheme::Beyaz);
        assert_eq!(model.ui.color_theme, ColorTheme::Beyaz);
        assert_eq!(
            model.ui.settings_panel.as_ref().unwrap().color_theme,
            ColorTheme::Beyaz
        );
        // Settle initial welcome stagger + settings popup + soft 120ms crossfade -> exact Beyaz palette
        for _ in 0..60 {
            model.advance_motion(0.016);
        }
        assert!(!model.is_animating());
        assert_eq!(model.active_theme(), Theme::for_color_theme(ColorTheme::Beyaz));

        // Round-trip through state.json serialization & apply_persisted_state
        let snap = model.snapshot_persisted_state();
        let json = ade_state::serialize_state(&snap);
        let parsed = ade_state::deserialize_state(&json).expect("deserialize state with theme");
        assert_eq!(parsed.settings.theme, PersistedColorTheme::Beyaz);

        let mut model2 = AppModel::new(Arc::new(|| {}));
        model2.apply_persisted_state(&parsed);
        assert_eq!(model2.ui.color_theme, ColorTheme::Beyaz);
        assert_eq!(model2.active_theme(), Theme::for_color_theme(ColorTheme::Beyaz));

        // Hover settings close button, then fire CursorLeft -> decays smoothly back to 0
        let close_rect = ade_core::Rect::new(900.0, 700.0, 94.0, 34.0);
        model.reduce(AppEvent::PointerHover {
            target: Some(HitTarget::SettingsClose),
            rect: Some(close_rect),
        });
        for _ in 0..15 {
            model.advance_motion(0.016);
        }
        assert!(model.ui.motion.interaction(&HitTarget::SettingsClose).hover > 0.9);
        model.reduce(AppEvent::CursorLeft);
        for _ in 0..40 {
            model.advance_motion(0.016);
        }
        assert!(!model.is_animating());
        assert_eq!(model.ui.motion.interaction(&HitTarget::SettingsClose).hover, 0.0);
    }

    #[test]
    fn folder_browse_opens_once_blocks_reentry_applies_result_handles_cancel_and_error() {
        use crate::folder_picker::FolderPickerProvider;
        use std::sync::atomic::{AtomicUsize, Ordering};

        struct CountingFakePicker {
            calls: AtomicUsize,
            outcome: FolderPickOutcome,
        }
        impl FolderPickerProvider for CountingFakePicker {
            fn pick_folder(
                &self,
                _owner_hwnd: Option<isize>,
                _initial_dir: Option<PathBuf>,
            ) -> FolderPickOutcome {
                self.calls.fetch_add(1, Ordering::SeqCst);
                self.outcome.clone()
            }
        }

        let temp_root = std::env::temp_dir().join(format!(
            "miny-browse-test-{}",
            std::process::id()
        ));
        let chosen_dir = temp_root.join("Secilen Klasör");
        let _ = std::fs::create_dir_all(&chosen_dir);

        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::Hit {
            target: HitTarget::NewSession,
            pointer_logical: (0.0, 0.0),
        });
        assert!(model.ui.picker.open);

        // 1. Clicking Gözat produces open_folder_dialog ONCE and blocks duplicate click + inputs
        let eff1 = model.reduce(AppEvent::Hit {
            target: HitTarget::PickerBrowse,
            pointer_logical: (0.0, 0.0),
        });
        assert!(eff1.open_folder_dialog.is_some());
        assert!(model.folder_dialog_open);
        assert!(model.ui.picker.browse_open);

        // Second click while open MUST NOT spawn another picker!
        let eff2 = model.reduce(AppEvent::Hit {
            target: HitTarget::PickerBrowse,
            pointer_logical: (0.0, 0.0),
        });
        assert!(eff2.open_folder_dialog.is_none());
        assert_eq!(eff2.damage, DamageKind::None);

        // Keyboard / clicks are safely ignored while OS modal is open
        let key_ignored = model.reduce(AppEvent::KeyPress {
            key: AppKey::Escape,
            text: None,
            mods: KeyMods::default(),
        });
        assert_eq!(key_ignored.damage, DamageKind::None);
        assert!(model.ui.picker.open);

        // 2. Fake picker returns Selected -> fills normalized path, keeps picker open, focus on Folder (caret at end)
        let fake_selected = CountingFakePicker {
            calls: AtomicUsize::new(0),
            outcome: FolderPickOutcome::Selected(chosen_dir.clone()),
        };
        let outcome = fake_selected.pick_folder(Some(1), eff1.open_folder_dialog.flatten());
        assert_eq!(fake_selected.calls.load(Ordering::SeqCst), 1);

        let res_eff = model.reduce(AppEvent::FolderPicked(outcome));
        assert_eq!(res_eff.damage, DamageKind::Chrome);
        assert!(!model.folder_dialog_open);
        assert!(!model.ui.picker.browse_open);
        assert!(model.ui.picker.open, "picker must remain open after folder selection");
        assert_eq!(model.ui.picker.focus, PickerFocus::Folder);
        assert_eq!(
            model.ui.picker.folder_text,
            normalize_windows_folder_path(&chosen_dir.to_string_lossy())
        );
        assert_eq!(model.ui.picker.folder_validation, FolderValidation::Valid);

        // 3. Cancel leaves folder_text and picker state completely untouched
        let prev_text = model.ui.picker.folder_text.clone();
        let eff_browse_again = model.reduce(AppEvent::Hit {
            target: HitTarget::PickerBrowse,
            pointer_logical: (0.0, 0.0),
        });
        assert!(eff_browse_again.open_folder_dialog.is_some());
        model.reduce(AppEvent::FolderPicked(FolderPickOutcome::Cancelled));
        assert!(!model.folder_dialog_open);
        assert!(model.ui.picker.open);
        assert_eq!(model.ui.picker.folder_text, prev_text);

        // 4. COM / OS failure shows calm warning toast and text field continues working
        let eff_browse_err = model.reduce(AppEvent::Hit {
            target: HitTarget::PickerBrowse,
            pointer_logical: (0.0, 0.0),
        });
        assert!(eff_browse_err.open_folder_dialog.is_some());
        model.reduce(AppEvent::FolderPicked(FolderPickOutcome::Failed(
            "COM error".into(),
        )));
        assert!(!model.folder_dialog_open);
        let toast = model.ui.toast.as_ref().expect("calm failure toast");
        assert_eq!(toast.title, "Klasör seçici açılamadı, yolu elle yazabilirsin");
        assert_eq!(toast.tone, ToastTone::Warning);
        // Text input still works normally after error
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("X".into()),
            text: Some("X".into()),
            mods: KeyMods::default(),
        });
        assert!(model.ui.picker.folder_text.ends_with('X'));

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn drag_and_drop_handles_welcome_closed_open_file_parent_multi_item_and_invalid_paths() {
        let temp_root = std::env::temp_dir().join(format!(
            "miny-dnd-test-{}",
            std::process::id()
        ));
        let dir_a = temp_root.join("Klasör A");
        let dir_b = temp_root.join("Klasör B");
        let _ = std::fs::create_dir_all(&dir_a);
        let _ = std::fs::create_dir_all(&dir_b);
        let file_in_b = dir_b.join("ornek.txt");
        let _ = std::fs::write(&file_in_b, b"test");

        let mut model = AppModel::new(Arc::new(|| {}));
        assert!(matches!(model.ui.content, MainContent::Welcome { .. }));

        // 1. Hover over Welcome screen -> drop_hover true & smooth motion entrance -> cancel fades out
        let hover_eff = model.reduce(AppEvent::FileHovered(dir_a.clone()));
        assert_eq!(hover_eff.damage, DamageKind::Chrome);
        assert!(model.ui.drop_hover);
        for _ in 0..30 {
            model.advance_motion(0.016);
        }
        assert!(model.ui.motion.drop_hint.unwrap_or(0.0) > 0.95);

        model.reduce(AppEvent::FileHoverCancelled);
        assert!(!model.ui.drop_hover);
        for _ in 0..40 {
            model.advance_motion(0.016);
        }
        assert!(model.ui.motion.drop_hint.is_none());
        assert!(!model.is_animating());

        // 2. Drop multiple items on Welcome screen (modal closed) -> takes ONLY the FIRST item!
        model.reduce(AppEvent::FileHovered(dir_a.clone()));
        model.reduce(AppEvent::FileDropped(dir_a.clone()));
        model.reduce(AppEvent::FileDropped(dir_b.clone())); // second item in same burst -> ignored!
        assert!(model.ui.picker.open);
        assert_eq!(
            model.ui.picker.folder_text,
            normalize_windows_folder_path(&dir_a.to_string_lossy())
        );
        assert_eq!(model.ui.picker.folder_validation, FolderValidation::Valid);
        model.finish_drop_batch();

        // 3. While modal is OPEN, dropping a FILE resolves to its parent directory (dir_b)
        model.reduce(AppEvent::Hit {
            target: HitTarget::PickerAgent(AgentKind::Codex.index()),
            pointer_logical: (0.0, 0.0),
        });
        model.reduce(AppEvent::FileHovered(file_in_b.clone()));
        model.reduce(AppEvent::FileDropped(file_in_b.clone()));
        assert!(model.ui.picker.open);
        assert_eq!(model.ui.picker.agent, AgentKind::Codex);
        assert_eq!(
            model.ui.picker.folder_text,
            normalize_windows_folder_path(&dir_b.to_string_lossy())
        );
        assert_eq!(model.ui.picker.folder_validation, FolderValidation::Valid);
        model.finish_drop_batch();

        // 4. Close modal (with last_used_agent == Codex), drop dir_a -> reopens with last used agent!
        model.reduce(AppEvent::Hit {
            target: HitTarget::PickerCancel,
            pointer_logical: (0.0, 0.0),
        });
        assert!(!model.ui.picker.open);
        model.reduce(AppEvent::FileHovered(dir_a.clone()));
        model.reduce(AppEvent::FileDropped(dir_a.clone()));
        assert!(model.ui.picker.open);
        assert_eq!(model.ui.picker.agent, AgentKind::Codex);
        assert_eq!(
            model.ui.picker.folder_text,
            normalize_windows_folder_path(&dir_a.to_string_lossy())
        );
        model.finish_drop_batch();

        // 5. Drop invalid / non-existent path -> shows warning toast without corrupting folder_text
        let missing = temp_root.join("kesinlikle-olmayan-klasor-9988");
        let before_text = model.ui.picker.folder_text.clone();
        model.reduce(AppEvent::FileHovered(missing.clone()));
        model.reduce(AppEvent::FileDropped(missing));
        assert_eq!(model.ui.picker.folder_text, before_text);
        let toast = model.ui.toast.as_ref().expect("invalid drop toast");
        assert_eq!(toast.title, "Geçersiz klasör");
        assert_eq!(toast.tone, ToastTone::Warning);

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    fn picker_validates_typed_and_pasted_paths_and_blocks_missing_without_creating_folder() {
        let temp_root = std::env::temp_dir().join(format!(
            "miny-val-test-{}",
            std::process::id()
        ));
        let valid_dir = temp_root.join("Mevcut Klasör");
        let missing_dir = temp_root.join("Olmayan Klasör");
        let _ = std::fs::create_dir_all(&valid_dir);
        let _ = std::fs::remove_dir_all(&missing_dir);

        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::Hit {
            target: HitTarget::NewSession,
            pointer_logical: (0.0, 0.0),
        });
        model.reduce(AppEvent::Hit {
            target: HitTarget::PickerFolder,
            pointer_logical: (0.0, 0.0),
        });

        // Paste quoted forward-slash path for missing directory -> normalized, marked Invalid
        let missing_quoted = format!("\"{}/\"", missing_dir.to_string_lossy().replace('\\', "/"));
        model.reduce(AppEvent::PasteText(missing_quoted));
        assert_eq!(model.ui.picker.folder_validation, FolderValidation::Invalid);
        assert_eq!(
            model.ui.picker.folder_hint.as_deref(),
            Some("Klasör bulunamadı")
        );

        // Pressing Enter or clicking Başlat MUST block with warning and NEVER create the directory
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Enter,
            text: None,
            mods: KeyMods::default(),
        });
        assert!(model.ui.picker.open, "picker must stay open on invalid folder");
        assert!(!missing_dir.exists(), "must NEVER auto-create missing directory");
        assert!(model.manager.sessions().is_empty());
        assert_eq!(
            model.ui.toast.as_ref().map(|t| t.tone),
            Some(ToastTone::Warning)
        );

        // Paste quoted forward-slash path for existing directory -> normalized and Valid
        let valid_quoted = format!("  \"{}/\"  ", valid_dir.to_string_lossy().replace('\\', "/"));
        model.reduce(AppEvent::PasteText(valid_quoted));
        assert_eq!(
            model.ui.picker.folder_text,
            normalize_windows_folder_path(&valid_dir.to_string_lossy())
        );
        assert_eq!(model.ui.picker.folder_validation, FolderValidation::Valid);
        assert!(model.ui.picker.folder_hint.is_none());

        let _ = std::fs::remove_dir_all(&temp_root);
    }

    #[test]
    #[cfg(windows)]
    fn ministur_supports_codex_and_agy_and_mascots_stay_idle_friendly() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.motion.reduced_motion = false;
        assert!(!model.settings.ministur_mascots, "mascots must default OFF");

        // Spawn a Codex session with a harmless long sleep script
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Codex,
            cwd: std::env::current_dir().unwrap(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });

        // Switch to Ministür on Codex -> must SUCCEED (no longer blocked!)
        model.reduce(AppEvent::Hit {
            target: HitTarget::ThemeToggle(ViewMode::Ministur),
            pointer_logical: (1200.0, 70.0),
        });
        assert_eq!(model.settings.view_mode, PersistedViewMode::Ministur);
        match &model.ui.content {
            MainContent::Ministur(data) => {
                assert_eq!(data.mascot_agent, None, "mascots still OFF by default");
            }
            other => panic!("expected MainContent::Ministur on Codex, got {other:?}"),
        }
        // With mascots OFF, mascot scheduler never requests wakes.
        let t0 = Instant::now();
        assert!(model.tick_mascot_if_due(t0, None).is_none());
        assert!(model.mascot_next_due().is_none());

        // Turn mascots ON via Settings toggle -> Codex mascot appears and roams / sleeps cleanly!
        model.reduce(AppEvent::Hit {
            target: HitTarget::SettingsToggleMascots,
            pointer_logical: (800.0, 500.0),
        });
        assert!(model.settings.ministur_mascots);
        match &model.ui.content {
            MainContent::Ministur(data) => {
                assert_eq!(data.mascot_agent, Some(AgentKind::Codex));
            }
            other => panic!("expected MainContent::Ministur with Codex mascot, got {other:?}"),
        }
        let layout = WindowLayout::compute(1440.0, 900.0, ade_ui::ministur::MINISTUR_INPUT_HEIGHT, None);
        // Clicking the mascot triggers a joyful pet hop with narrow dirty rect!
        model.reduce(AppEvent::Hit {
            target: HitTarget::MinisturMascot,
            pointer_logical: (900.0, 740.0),
        });
        assert_eq!(model.mascot_walker.behavior(), ade_ui::MascotBehavior::Petted);
        let due_pet = model.mascot_next_due().expect("petted mascot schedules 30fps step");
        assert!(due_pet.duration_since(Instant::now()) <= Duration::from_millis(40));
        if let Some(Some(narrow)) = model.tick_mascot_if_due(due_pet + Duration::from_millis(5), Some(&layout)) {
            let area_pct = (narrow.w * narrow.h) / (1440.0 * 900.0) * 100.0;
            assert!(
                area_pct < 3.0,
                "mascot roaming dirty rect must stay narrow (< 3% of screen), got {area_pct:.2}%"
            );
        }

        // Entering sleep -> zero scheduled wakeups (0% idle CPU!)
        model.mascot_walker.enter_sleep();
        let _ = model.tick_mascot_if_due(t0 + Duration::from_secs(25), Some(&layout));
        assert!(model.mascot_next_due().is_none(), "sleeping mascot must schedule zero wakes");

        // Under reduced motion -> static & zero wakes!
        model.motion.reduced_motion = true;
        model.mascot_walker.trigger_pet();
        assert!(model.tick_mascot_if_due(t0 + Duration::from_secs(30), Some(&layout)).is_none());
        assert!(model.mascot_next_due().is_none());

        // Spawn an agy session -> Ministür works there too with agy mascot!
        model.motion.reduced_motion = false;
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Agy,
            cwd: std::env::current_dir().unwrap(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });
        match &model.ui.content {
            MainContent::Ministur(data) => {
                assert_eq!(data.mascot_agent, Some(AgentKind::Agy));
            }
            other => panic!("expected MainContent::Ministur on agy, got {other:?}"),
        }

        // Expanding a tool row updates expanded set cleanly
        model.reduce(AppEvent::Hit {
            target: HitTarget::MinisturToolToggle(0),
            pointer_logical: (500.0, 200.0),
        });
        let active_id = model.active_session.unwrap();
        assert!(
            model
                .ministur_expanded_tools
                .get(&active_id)
                .is_some_and(|s| s.contains(&0))
        );

        model.manager.terminate_all();
    }

    #[test]
    fn ministur_thinking_times_out_when_stale_and_reawakens_on_fresh_output() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.settings.view_mode = PersistedViewMode::Ministur;
        model.settings.ministur_mascots = true;
        model.motion.reduced_motion = false;

        let t0 = Instant::now();
        model.set_activity_clock_for_test(Some(t0));

        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: std::env::current_dir().unwrap(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });
        let sid = model.active_session.expect("active claude session");

        let feed = |m: &AppModel, bytes: &[u8]| {
            let term_arc = m
                .manager
                .session(sid)
                .unwrap()
                .terminal()
                .unwrap()
                .term
                .clone();
            let mut proc: ade_term::alacritty_terminal::vte::ansi::Processor = Default::default();
            let mut term = term_arc.lock();
            proc.advance(&mut *term, bytes);
        };

        // 1. Live working output arrives at t0 -> Thinking block + mascot Thinking + timeout scheduled
        feed(
            &model,
            b"\x1b[2J\x1b[H\xe2\x9d\xaf inspect\r\n\xe2\x9c\xbb Thinking...\r\n  esc to interrupt\r\n",
        );
        model.sync_ui();
        match &model.ui.content {
            MainContent::Ministur(data) => {
                assert!(
                    data.blocks
                        .iter()
                        .any(|b| matches!(b, ade_ui::sample::MinisturBlock::Thinking(_))),
                    "live thinking signal must display Thinking block"
                );
                assert_eq!(data.mascot_mood, MascotMood::Thinking);
            }
            other => panic!("expected Ministur, got {other:?}"),
        }
        assert!(
            model.activity_timeout_next_due().is_some(),
            "active working session must schedule single-shot idle timeout"
        );

        // 2. Advance past ACTIVITY_IDLE_TIMEOUT (4s) with ZERO new output -> decays to Idle
        let t_stale = t0 + ACTIVITY_IDLE_TIMEOUT + Duration::from_millis(200);
        model.set_activity_clock_for_test(Some(t_stale));
        assert!(model.tick_activity_timeout_if_due(t_stale));
        match &model.ui.content {
            MainContent::Ministur(data) => {
                assert!(
                    !data
                        .blocks
                        .iter()
                        .any(|b| matches!(b, ade_ui::sample::MinisturBlock::Thinking(_))),
                    "stale Thinking block must disappear after timeout"
                );
                assert_eq!(
                    data.mascot_mood,
                    MascotMood::Idle,
                    "mascot mood must decay to Idle alongside Thinking indicator"
                );
            }
            other => panic!("expected Ministur, got {other:?}"),
        }
        assert!(
            model.activity_timeout_next_due().is_none(),
            "settled Idle state must schedule zero activity wakeups"
        );

        // 3. Fresh output arrives later -> re-awakens cleanly to active Thinking
        let t_resume = t_stale + Duration::from_secs(2);
        model.set_activity_clock_for_test(Some(t_resume));
        feed(
            &model,
            b"\x1b[2J\x1b[H\xe2\x9d\xaf inspect\r\n\xe2\x8f\xba Read(src/lib.rs)\r\n\xe2\x9c\xbb Thinking...\r\n  esc to interrupt\r\n",
        );
        model.sync_ui();
        match &model.ui.content {
            MainContent::Ministur(data) => {
                assert!(
                    data.blocks
                        .iter()
                        .any(|b| matches!(b, ade_ui::sample::MinisturBlock::Thinking(_))),
                    "fresh output must re-awaken Thinking indicator"
                );
                assert_eq!(data.mascot_mood, MascotMood::Thinking);
            }
            other => panic!("expected Ministur, got {other:?}"),
        }

        model.manager.terminate_all();
    }

    #[test]
    fn update_banner_flow_installable_and_portable() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let offer = crate::updater::UpdateOffer {
            version: "9.9.9".into(),
            asset_url: "https://github.com/sekullar/miny/releases/download/v9.9.9/Miny-Setup-9.9.9.exe"
                .into(),
            asset_name: "Miny-Setup-9.9.9.exe".into(),
            sha256: Some("a".repeat(64)),
            page_url: "https://github.com/sekullar/miny/releases/tag/v9.9.9".into(),
        };
        // Portable / dev copy: the primary button opens the release page.
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::UpdateAvailable(offer.clone()));
        let b = model.ui.banner.clone().expect("update banner");
        assert_eq!(b.tone, BannerTone::Info);
        assert_eq!(b.primary_btn.as_deref(), Some("Sürümü aç"));
        assert!(b.right_tag.as_deref().unwrap().ends_with("→ v9.9.9"));
        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::BannerPrimary,
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(eff.open_url.as_deref(), Some(offer.page_url.as_str()));
        assert!(eff.start_update.is_none());
        // "Sonra" dismisses the banner.
        model.reduce(AppEvent::Hit {
            target: HitTarget::BannerSecondary,
            pointer_logical: (10.0, 10.0),
        });
        assert!(model.ui.banner.is_none());

        // Installed copy: the primary button starts the staged update, banner shows progress.
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SetUpdateInstallable(true));
        model.reduce(AppEvent::UpdateAvailable(offer.clone()));
        assert_eq!(
            model.ui.banner.as_ref().and_then(|b| b.primary_btn.as_deref()),
            Some("Şimdi güncelle")
        );
        let eff = model.reduce(AppEvent::Hit {
            target: HitTarget::BannerPrimary,
            pointer_logical: (10.0, 10.0),
        });
        assert_eq!(eff.start_update.as_ref().map(|o| o.version.as_str()), Some("9.9.9"));
        let b = model.ui.banner.clone().expect("progress banner");
        assert!(b.primary_btn.is_none(), "no button while downloading");
        assert!(b.message.contains("indiriliyor"));
        // A failed stage restores the offer and shows an error toast.
        model.reduce(AppEvent::UpdateStaged(Err("kötü".into())));
        assert!(model.ui.toast.as_ref().is_some_and(|t| t.tone == ToastTone::Error));
        assert_eq!(
            model.ui.banner.as_ref().and_then(|b| b.primary_btn.as_deref()),
            Some("Şimdi güncelle")
        );
        // A successful stage asks Miny to close so the helper can install.
        model.reduce(AppEvent::Hit {
            target: HitTarget::BannerPrimary,
            pointer_logical: (10.0, 10.0),
        });
        let eff = model.reduce(AppEvent::UpdateStaged(Ok(())));
        assert!(eff.exit_app || model.ui.confirm.is_some(), "close flow must start");
    }

    #[test]
    fn ministur_uses_the_claude_transcript_and_releases_it_outside_ministur() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let home = std::env::temp_dir().join(format!("miny-transcript-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&home);
        std::fs::create_dir_all(home.join("sessions")).unwrap();
        let cwd = std::env::current_dir().unwrap();
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: cwd.clone(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });
        let sid = model.active_session.unwrap();
        let root = model.manager.session(sid).unwrap().root_pid().expect("root pid");
        // Fixture: sessions\<pid>.json + projects\<encoded cwd>\<id>.jsonl (synthetic content).
        std::fs::write(
            home.join("sessions").join(format!("{root}.json")),
            format!(
                r#"{{"pid":{root},"sessionId":"test-session-1","cwd":{:?},"status":"idle"}}"#,
                cwd.to_string_lossy()
            ),
        )
        .unwrap();
        let proj = home
            .join("projects")
            .join(ade_transcript::encode_project_dir(&cwd.to_string_lossy()));
        std::fs::create_dir_all(&proj).unwrap();
        std::fs::write(
            proj.join("test-session-1.jsonl"),
            concat!(
                r#"{"type":"user","message":{"content":"TRANSCRIPT_PROMPT_42"}}"#,
                "\n",
                r#"{"type":"assistant","message":{"content":[{"type":"text","text":"TRANSCRIPT_ANSWER_42"}]}}"#,
                "\n"
            ),
        )
        .unwrap();
        unsafe { std::env::set_var("MINY_CLAUDE_HOME", &home) };
        model.settings.view_mode = PersistedViewMode::Ministur;
        model.sync_ui();
        let has = |model: &AppModel, needle: &str| match &model.ui.content {
            MainContent::Ministur(data) => data.blocks.iter().any(|b| match b {
                MinisturBlock::UserBubble(t) => t.contains(needle),
                MinisturBlock::Paragraph(spans) => spans.iter().any(|s| s.text.contains(needle)),
                _ => false,
            }),
            _ => false,
        };
        assert!(has(&model, "TRANSCRIPT_PROMPT_42"), "user message from transcript");
        assert!(has(&model, "TRANSCRIPT_ANSWER_42"), "assistant text from transcript");
        assert!(!model.transcript_slots.is_empty());
        // Code view: the reader (and its in-memory content) is released.
        model.settings.view_mode = PersistedViewMode::Code;
        model.sync_ui();
        assert!(model.transcript_slots.is_empty(), "no transcript kept outside Ministür");
        // Kill switch.
        model.settings.view_mode = PersistedViewMode::Ministur;
        unsafe { std::env::set_var("MINY_NO_TRANSCRIPT", "1") };
        model.sync_ui();
        assert!(!has(&model, "TRANSCRIPT_PROMPT_42"), "MINY_NO_TRANSCRIPT must disable reading");
        unsafe {
            std::env::remove_var("MINY_NO_TRANSCRIPT");
            std::env::remove_var("MINY_CLAUDE_HOME");
        }
        model.manager.terminate_all();
        let _ = std::fs::remove_dir_all(&home);
    }

    const ASKS: &str = "Allow calling this tool?\n> 1. Yes, allow tool call\n  2. No, deny tool call\n  \
        ↑/↓ navigate · tab amend\nesc to cancel";
    const IDLE: &str = "● Tamam.\n────\n>\n────\n? for shortcuts";

    /// An agent session that only shows what the test puts on its screen.
    pub(super) struct FakeAgent {
        pub(super) model: AppModel,
        pub(super) id: SessionId,
        pub(super) now: Instant,
    }

    impl FakeAgent {
        pub(super) fn new(agent: ProcessAgent) -> Self {
            let mut model = AppModel::new(Arc::new(|| {}));
            model.settings.view_mode = PersistedViewMode::Ministur;
            model.ui.view_mode = ViewMode::Ministur;
            model.reduce(AppEvent::SpawnCustom {
                agent,
                cwd: std::env::temp_dir(),
                program: "cmd.exe".into(),
                args: vec!["/C".into(), "echo hazir& ping -n 60 127.0.0.1 >NUL".into()],
            });
            let id = model.active_session.expect("session");
            let deadline = Instant::now() + Duration::from_secs(20);
            while !live_screen(model.manager.session(id).unwrap()).contains("hazir") {
                assert!(Instant::now() < deadline, "the fake agent never started");
                std::thread::sleep(Duration::from_millis(10));
            }
            let now = Instant::now();
            model.set_activity_clock_for_test(Some(now));
            Self { model, id, now }
        }

        pub(super) fn show(&mut self, screen: &str) {
            let term = self.model.manager.session(self.id).unwrap().terminal().unwrap().term.clone();
            let mut proc: ade_term::alacritty_terminal::vte::ansi::Processor = Default::default();
            // Real agents keep bracketed paste on, also while they ask something.
            let text = format!("\x1b[?2004h\x1b[2J\x1b[H{}", screen.replace('\n', "\r\n"));
            proc.advance(&mut *term.lock(), text.as_bytes());
        }

        /// Lets `ms` pass the way the main loop would see it.
        pub(super) fn pass(&mut self, ms: u64) {
            self.now += Duration::from_millis(ms);
            self.model.set_activity_clock_for_test(Some(self.now));
            self.model.forget_closed_answers(self.now);
            self.model.tick_ministur_submit_if_due(self.now);
        }

        pub(super) fn send(&mut self, text: &str) {
            self.model.ministur_input = text.into();
            self.model.submit_ministur_input();
        }

        /// What was typed since the last call, with the paste markers taken off.
        pub(super) fn typed(&self) -> Vec<String> {
            let log = self.model.typed_log.take();
            log.iter()
                .map(|(_, b)| String::from_utf8_lossy(b).replace("\x1b[200~", "").replace("\x1b[201~", ""))
                .collect()
        }
    }

    #[test]
    fn a_message_waits_while_a_question_is_open_then_goes() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = FakeAgent::new(ProcessAgent::Claude);
        let asks = "● Bash(cargo build)\n  Do you want to proceed?\n  ❯ 1. Yes\n    2. No\n\n  Esc to cancel · Tab to amend";
        let idle = "● Tamam.\n────\n❯\n────\n? for shortcuts";
        f.show(asks);
        f.send("devam et");
        assert!(f.model.ministur_input.is_empty());
        f.pass(75);
        // An open question has no time limit.
        f.pass(60_000);
        assert!(f.typed().is_empty());
        let MainContent::Ministur(data) = &f.model.ui.content else {
            panic!("Ministür");
        };
        assert!(data.placeholder.contains("yanıtlayınca gönderilecek"));
        assert!(data.cancel_queued && data.quick_replies.len() == 1);

        // A menu that is only redrawn is still open.
        f.show("");
        f.pass(20);
        f.show(asks);
        f.pass(300);
        assert!(f.typed().is_empty());

        f.show(idle);
        f.pass(20);
        assert!(f.typed().is_empty());
        f.pass(300);
        assert_eq!(f.typed(), ["devam et"]);
        f.pass(75);
        assert_eq!(f.typed(), ["\r"]);
        f.pass(5_000);
        assert!(f.typed().is_empty() && f.model.submit_next_due().is_none());
        f.model.manager.terminate_all();
    }

    #[test]
    fn a_starting_agent_that_asks_first_gets_nothing_typed() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = FakeAgent::new(ProcessAgent::Agy);
        f.show("Do you trust the files in this folder?");
        f.send("ilk mesaj");
        // The input line shows up for a moment, then the question.
        f.show(IDLE);
        f.pass(20);
        f.show(ASKS);
        f.pass(300);
        f.pass(20_000);
        assert!(f.typed().is_empty());
        f.show(IDLE);
        f.pass(20);
        f.pass(300);
        assert_eq!(f.typed(), ["ilk mesaj"]);
        f.model.manager.terminate_all();
    }

    #[test]
    fn enter_is_held_when_a_question_opens_after_the_paste() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = FakeAgent::new(ProcessAgent::Agy);
        f.show(IDLE);
        f.send("devam et");
        assert_eq!(f.typed(), ["devam et"]);
        f.show(ASKS);
        f.pass(75);
        f.pass(30_000);
        assert!(f.typed().is_empty(), "this Enter would allow the tool call");
        f.show(IDLE);
        f.pass(20);
        f.pass(300);
        f.pass(5_000);
        assert_eq!(f.typed(), ["\r"], "exactly one Enter");
        f.model.manager.terminate_all();
    }

    /// Against a real agent: `MINY_GUARD_AGENT` (claude, codex or agy) asks something in the folder
    /// `MINY_GUARD_CWD`, then a message must leave the open question alone. Without
    /// `MINY_GUARD_ASK`, a request that needs a permission, the folder trust question is used, which
    /// costs no quota. Screens go to `MINY_GUARD_OUT`.
    #[test]
    #[ignore = "starts a real agent"]
    fn typing_guard_probe() {
        let var = |name: &str| std::env::var(name).ok().filter(|v| !v.is_empty());
        let (Some(program), Some(cwd), Some(out)) =
            (var("MINY_GUARD_AGENT"), var("MINY_GUARD_CWD"), var("MINY_GUARD_OUT"))
        else {
            return;
        };
        let agent = match program.as_str() {
            "claude" => ProcessAgent::Claude,
            "codex" => ProcessAgent::Codex,
            _ => ProcessAgent::Agy,
        };
        let args = var("MINY_GUARD_ARGS").unwrap_or_default();
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnCustom {
            agent,
            cwd: cwd.into(),
            program: format!("{program}.exe"),
            args: args.split_whitespace().map(str::to_owned).collect(),
        });
        let id = model.active_session.expect("session");
        let screen = |model: &AppModel| live_screen(model.manager.session(id).unwrap());
        let save = |model: &AppModel, step: &str| {
            let path = std::path::Path::new(&out).join(format!("{program}.{step}.txt"));
            std::fs::write(path, screen(model)).unwrap();
        };
        // Waits for a state that holds for a second, as the screen builds up in parts.
        let settle = |model: &mut AppModel, want: Option<TypeBlock>, secs: u64| {
            let deadline = Instant::now() + Duration::from_secs(secs);
            let mut since = None;
            while Instant::now() < deadline {
                model.tick_ministur_submit_if_due(Instant::now());
                let held = *since.get_or_insert_with(Instant::now);
                if model.type_block(id) != want {
                    since = None;
                } else if held.elapsed() > Duration::from_secs(1) {
                    return true;
                }
                std::thread::sleep(Duration::from_millis(50));
            }
            false
        };
        let ui_id = id.as_ui_id();
        if let Some(ask) = var("MINY_GUARD_ASK") {
            let ready = settle(&mut model, None, 60);
            save(&model, "1-ready");
            assert!(ready, "the agent never got ready");
            model.remote_submit(&ui_id, &ask).unwrap();
        }
        let asked = settle(&mut model, Some(TypeBlock::Question), 120);
        save(&model, "2-question");
        assert!(asked, "no question was recognised");
        model.typed_log.take();
        model.remote_submit(&ui_id, "bekleyen mesaj").unwrap();
        let until = Instant::now() + Duration::from_secs(5);
        while Instant::now() < until {
            model.tick_ministur_submit_if_due(Instant::now());
            std::thread::sleep(Duration::from_millis(50));
        }
        save(&model, "3-after");
        assert!(model.typed_log.take().is_empty());
        assert_eq!(model.type_block(id), Some(TypeBlock::Question), "the question is still open");
        model.manager.terminate_all();
    }

    /// Shows how an idle agent's terminal behaves, for the room: how often it writes, and how the
    /// text in its empty input line is drawn. Uses `MINY_GUARD_AGENT` and `MINY_GUARD_CWD`; the
    /// agent gets no message.
    #[test]
    #[ignore = "starts a real agent"]
    fn idle_agent_probe() {
        use ade_term::alacritty_terminal::{grid::Dimensions, index::{Column, Line}};
        let (Ok(program), Ok(cwd)) = (std::env::var("MINY_GUARD_AGENT"), std::env::var("MINY_GUARD_CWD")) else {
            return;
        };
        let agent = match program.as_str() {
            "claude" => ProcessAgent::Claude,
            "codex" => ProcessAgent::Codex,
            _ => ProcessAgent::Agy,
        };
        let mut model = AppModel::new(Arc::new(|| {}));
        let program = if program == "codex" { "codex.cmd".to_owned() } else { program };
        let args = std::env::var("MINY_GUARD_ARGS").unwrap_or_default();
        let args = args.split_whitespace().map(str::to_owned).collect();
        model.reduce(AppEvent::SpawnCustom { agent, cwd: cwd.into(), program, args });
        let id = model.active_session.expect("session");
        let count = |m: &AppModel| m.manager.session(id).unwrap().terminal().unwrap().wake_count();
        let mut last = (count(&model), 0);
        for tick in 0..300 {
            std::thread::sleep(Duration::from_millis(100));
            let now = count(&model);
            if now != last.0 {
                println!("{:>5} ms: {} writes after {} ms, {:?}", tick * 100, now - last.0, (tick - last.1) * 100, model.type_block(id));
                last = (now, tick);
            }
        }
        println!("{}", live_screen(model.manager.session(id).unwrap()));
        let term = model.manager.session(id).unwrap().terminal().unwrap().term.clone();
        let term = term.lock();
        for line in 0..term.grid().screen_lines() {
            let row = &term.grid()[Line(line as i32)];
            if matches!(row[Column(0)].c, '❯' | '›' | '>') {
                let cells: Vec<_> = (0..14).map(|c| &row[Column(c)]).map(|c| (c.c, c.flags, c.fg)).collect();
                println!("line {line}: {cells:?}");
            }
        }
        drop(term);
        model.manager.terminate_all();
    }

    #[test]
    fn phone_messages_use_the_same_guard() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = FakeAgent::new(ProcessAgent::Agy);
        let ui_id = f.id.as_ui_id();
        f.show(ASKS);
        // The user looks at older output; the question is at the bottom all the same.
        let term = f.model.manager.session(f.id).unwrap().terminal().unwrap().term.clone();
        {
            let mut proc: ade_term::alacritty_terminal::vte::ansi::Processor = Default::default();
            let mut term = term.lock();
            proc.advance(&mut *term, "eski\r\n".repeat(200).as_bytes());
            drop(term);
        }
        f.show(ASKS);
        term.lock().scroll_display(Scroll::Delta(100));
        assert!(f.model.remote_submit(&ui_id, "telefondan").is_ok());
        assert!(f.model.remote_submit(&ui_id, "ikinci").is_err());
        f.pass(20_000);
        assert!(f.typed().is_empty());
        f.show(IDLE);
        f.pass(20);
        f.pass(300);
        f.pass(75);
        assert_eq!(f.typed(), ["telefondan", "\r"]);
        f.model.manager.terminate_all();
    }

    #[test]
    fn answering_the_question_itself_still_works() {
        const COLOURS: &str = "Hangi renk?\n❯ 1. Mavi\n  2. Type something else\n  enter to select · esc to cancel";
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = FakeAgent::new(ProcessAgent::Claude);
        let choose = |f: &mut FakeAgent, idx: usize| {
            f.model.reduce(AppEvent::Hit {
                target: HitTarget::MinisturChoice(idx),
                pointer_logical: (0.0, 0.0),
            });
        };
        f.show(COLOURS);
        f.send("sonra da bunu yap");
        // The waiting message does not lock the answer.
        choose(&mut f, 1);
        f.send("yeşil");
        f.pass(75);
        assert_eq!(f.typed(), ["yeşil", "\r"], "the written answer goes into the open question");
        f.show("● Tamam.\n────\n❯\n────");
        f.pass(20);
        f.pass(300);
        f.pass(75);
        assert_eq!(f.typed(), ["sonra da bunu yap", "\r"]);

        // From the phone: a written answer, and a plain decision.
        let ui_id = f.id.as_ui_id();
        f.show(COLOURS);
        assert!(f.model.remote_choose(&ui_id, 2, Some("sarı")).is_ok());
        f.pass(350);
        f.pass(75);
        assert_eq!(f.typed(), ["sarı", "\r"]);
        assert!(f.model.remote_decide(&ui_id, ade_remote::Decision::Allow).is_ok());
        f.model.manager.terminate_all();
    }

    #[test]
    fn a_dismissed_written_answer_does_not_reach_the_next_question() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = FakeAgent::new(ProcessAgent::Claude);
        f.show("Hangi renk?\n❯ 1. Mavi\n  2. Type something else\n  enter to select · esc to cancel");
        f.model.reduce(AppEvent::Hit {
            target: HitTarget::MinisturChoice(1),
            pointer_logical: (0.0, 0.0),
        });
        f.show("● Vazgeçildi.\n────\n❯\n────");
        f.pass(20);
        f.show("Do you want to proceed?\n❯ 1. Yes\n  2. No\n  Esc to cancel");
        f.pass(300);
        f.send("dur, önce anlat");
        f.pass(75);
        f.pass(5_000);
        assert!(f.typed().is_empty());
        f.model.manager.terminate_all();
    }

    #[test]
    fn a_waiting_message_can_be_taken_back() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut f = FakeAgent::new(ProcessAgent::Agy);
        f.show(ASKS);
        f.send("devam et");
        f.model.ministur_input = "yeni taslak".into();
        f.model.reduce(AppEvent::Hit {
            target: HitTarget::MinisturCancelQueued,
            pointer_logical: (0.0, 0.0),
        });
        assert_eq!(f.model.ministur_input, "devam et\nyeni taslak");
        f.show(IDLE);
        f.pass(20);
        f.pass(5_000);
        assert!(f.typed().is_empty());
        f.model.manager.terminate_all();
    }

    #[test]
    fn ministur_submit_preserves_draft_on_timeout_and_dead_session_and_guards_code_paste() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.settings.view_mode = PersistedViewMode::Ministur;

        // 1. No active session -> draft is preserved & warning toast shown
        model.ministur_input = "kaybolmamali".into();
        let dmg = model.submit_ministur_input();
        assert_eq!(dmg, DamageKind::Chrome);
        assert_eq!(model.ministur_input, "kaybolmamali");
        assert!(
            model
                .ui
                .toast
                .as_ref()
                .is_some_and(|t| t.tone == ToastTone::Warning)
        );

        // 2. Live session stuck on Loading / TrustPrompt -> queued with notice, restored on timeout
        let t0 = Instant::now();
        model.set_activity_clock_for_test(Some(t0));
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: std::env::current_dir().unwrap(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });
        let sid = model.active_session.unwrap();
        // Inject a trust prompt onto the terminal grid
        {
            let term_arc = model
                .manager
                .session(sid)
                .unwrap()
                .terminal()
                .unwrap()
                .term
                .clone();
            let mut proc: ade_term::alacritty_terminal::vte::ansi::Processor = Default::default();
            let mut term = term_arc.lock();
            proc.advance(&mut *term, b"\x1b[2J\x1b[HDo you trust the files in this folder?\r\n");
        }
        model.ministur_input = "ilk mesaj".into();
        model.submit_ministur_input();
        assert!(model.submit_next_due().is_some());
        if let MainContent::Ministur(data) = &model.ui.content {
            assert!(
                data.notices.iter().any(|n| n.contains("hazır değil")),
                "expected waiting notice, got {:?}",
                data.notices
            );
        }

        // Advance past MINISTUR_READY_WAIT_TIMEOUT -> draft restored cleanly!
        let t_timeout = t0 + MINISTUR_READY_WAIT_TIMEOUT + Duration::from_millis(50);
        model.set_activity_clock_for_test(Some(t_timeout));
        assert!(model.tick_ministur_submit_if_due(t_timeout));
        assert_eq!(
            model.ministur_input, "ilk mesaj",
            "timed-out submission must restore message into composer"
        );
        assert!(model.submit_next_due().is_none());

        // 3. Code view paste+Enter timing guard defers Enter within submit_cr_delay
        model.settings.view_mode = PersistedViewMode::Code;
        model.sync_ui();
        assert!(model.paste_into_active("yapıştırılan metin"));
        let eff = model.reduce(AppEvent::KeyPress {
            key: AppKey::Enter,
            text: None,
            mods: KeyMods::default(),
        });
        assert!(
            !eff.forward_terminal_key,
            "immediate Enter right after paste must be deferred into a separate CR write"
        );
        assert!(model.submit_next_due().is_some());

        model.manager.terminate_all();
    }

    #[test]
    #[cfg(windows)]
    fn ministur_submit_separates_bracketed_paste_and_delayed_cr_with_fake_pty() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("miny-fake-pty-submit-{unique}"));
        std::fs::create_dir_all(&temp_dir).unwrap();
        let log_path = temp_dir.join("stdin_chunks.log");
        let script_path = temp_dir.join("fake_tui.ps1");

        // Tiny synthetic PTY TUI: enables raw VT console input (just like Node/crossterm TUIs),
        // sleeps 250ms (boot/loading), enables bracketed paste + prints `> `, then logs every
        // separate stdin Read() chunk with millisecond timestamp and hex bytes.
        let ps_script = format!(
            "$log = '{}'\n\
Add-Type -Namespace RawTty -Name Native -MemberDefinition @'\n\
[System.Runtime.InteropServices.DllImport(\"kernel32.dll\")] public static extern System.IntPtr GetStdHandle(int n);\n\
[System.Runtime.InteropServices.DllImport(\"kernel32.dll\")] public static extern bool SetConsoleMode(System.IntPtr h, uint m);\n\
[System.Runtime.InteropServices.DllImport(\"kernel32.dll\", SetLastError=true)] public static extern bool ReadFile(System.IntPtr h, byte[] buf, uint toRead, out uint read, System.IntPtr ovl);\n\
'@\n\
$h = [RawTty.Native]::GetStdHandle(-10)\n\
[void][RawTty.Native]::SetConsoleMode($h, 0x0200)\n\
Start-Sleep -Milliseconds 250\n\
$esc = [char]27\n\
[Console]::Out.Write(\"$esc[?2004h> \")\n\
[Console]::Out.Flush()\n\
$sw = [System.Diagnostics.Stopwatch]::StartNew()\n\
$buf = New-Object byte[] 4096\n\
$chunks = 0\n\
while ($sw.ElapsedMilliseconds -lt 12000 -and $chunks -lt 16) {{\n\
  [uint32]$n = 0\n\
  $ok = [RawTty.Native]::ReadFile($h, $buf, 4096, [ref]$n, [System.IntPtr]::Zero)\n\
  if (-not $ok -or $n -le 0) {{ break }}\n\
  $chunks++\n\
  $hex = ([BitConverter]::ToString($buf, 0, [int]$n) -replace '-', '').ToLowerInvariant()\n\
  Add-Content -Path $log -Value (\"$($sw.ElapsedMilliseconds)|$hex\")\n\
  if ($hex.EndsWith('0d')) {{ break }}\n\
}}\n",
            log_path.display()
        );
        std::fs::write(&script_path, ps_script).unwrap();

        let mut model = AppModel::new(Arc::new(|| {}));
        model.settings.view_mode = PersistedViewMode::Ministur;
        model.submit_cr_delay = Duration::from_millis(85);
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: temp_dir.clone(),
            program: "powershell.exe".into(),
            args: vec![
                "-NoProfile".into(),
                "-ExecutionPolicy".into(),
                "Bypass".into(),
                "-File".into(),
                script_path.to_string_lossy().into_owned(),
            ],
        });

        // Submit immediately while fake TUI is still booting (Loading -> queued!)
        model.ministur_input = "ilk satir\nikinci satir".into();
        model.submit_ministur_input();
        assert!(
            model.submit_next_due().is_some(),
            "submission must be queued while fake PTY is booting"
        );

        // Drive ticks until the paste and the delayed CR reach the fake PTY. Both the writes and their
        // spacing are measured here: a slow reader may split the paste or read the CR with its end.
        let mut written_at: Vec<Instant> = Vec::new();
        let deadline = Instant::now() + Duration::from_secs(15);
        while Instant::now() < deadline {
            let before = Instant::now();
            model.tick_ministur_submit_if_due(before);
            if model.typed_log.borrow().len() > written_at.len() {
                written_at.push(before);
            }
            let content = std::fs::read_to_string(&log_path).unwrap_or_default();
            if content.lines().any(|l| l.ends_with("0d")) {
                break;
            }
            std::thread::sleep(Duration::from_millis(15));
        }

        let typed: Vec<Vec<u8>> = model.typed_log.take().into_iter().map(|(_, bytes)| bytes).collect();
        let paste = b"\x1b[200~ilk satir\nikinci satir\x1b[201~".to_vec();
        assert_eq!(typed, [paste, b"\r".to_vec()], "one paste, then one separate Enter");
        assert!(written_at[1] - written_at[0] >= model.submit_cr_delay);

        let content = std::fs::read_to_string(&log_path).unwrap_or_default();
        let received: String = content.lines().filter_map(|l| l.split_once('|')).map(|(_, hex)| hex).collect();
        let sent: String = typed.concat().iter().map(|b| format!("{b:02x}")).collect();
        assert_eq!(received, sent, "the program must get exactly these bytes: {content}");

        model.manager.terminate_all();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn ctrl_v_image_paste_ministur_chips_and_file_vs_folder_drop_routing() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let temp_dir = std::env::temp_dir().join(format!("miny-clip-drop-{unique}"));
        let paste_dir = temp_dir.join("paste");
        let sub_dir = temp_dir.join("project-sub");
        std::fs::create_dir_all(&sub_dir).unwrap();
        let sample_png_path = temp_dir.join("shot.png");
        let png = crate::clipboard::encode_rgba_to_png(4, 4, &[200u8; 64]).unwrap();
        std::fs::write(&sample_png_path, &png).unwrap();

        let mut model = AppModel::new(Arc::new(|| {}));
        model.set_paste_dir_for_test(Some(paste_dir.clone()));
        model.settings.view_mode = PersistedViewMode::Ministur;

        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: temp_dir.clone(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });

        // 1. Ctrl+V in Ministür requests paste
        let eff = model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("v".into()),
            text: None,
            mods: KeyMods {
                ctrl: true,
                ..KeyMods::default()
            },
        });
        assert!(eff.request_paste, "Ctrl+V in Ministür must request paste");

        // 2. Pasting text appends to ministur_input
        model.reduce(AppEvent::PasteContent(
            crate::clipboard::ClipboardContent::Text("merhaba pano".into()),
        ));
        assert_eq!(model.ministur_input, "merhaba pano");

        // 3. Pasting image saves PNG to paste_dir, attaches removable chip, shows toast
        model.reduce(AppEvent::PasteContent(
            crate::clipboard::ClipboardContent::Image(crate::clipboard::ClipboardImage {
                png_bytes: png.clone(),
                width: 4,
                height: 4,
            }),
        ));
        assert_eq!(model.ministur_attachments.len(), 1);
        let saved = PathBuf::from(&model.ministur_attachments[0].path);
        assert!(saved.exists(), "pasted image must be written to paste dir");
        assert!(saved.starts_with(&paste_dir));
        assert_eq!(model.ministur_attachments[0].dims_label, "4×4");
        assert_eq!(
            model.ui.toast.as_ref().map(|t| t.title.as_str()),
            Some("Görüntü eklendi")
        );

        // Removing chip works cleanly
        model.reduce(AppEvent::Hit {
            target: HitTarget::MinisturAttachmentRemove(0),
            pointer_logical: (500.0, 800.0),
        });
        assert!(model.ministur_attachments.is_empty());

        // 4. Oversized clipboard image shows warning toast
        model.reduce(AppEvent::PasteContent(
            crate::clipboard::ClipboardContent::TooLarge {
                bytes: crate::clipboard::MAX_CLIPBOARD_IMAGE_BYTES + 1024,
            },
        ));
        assert_eq!(
            model.ui.toast.as_ref().map(|t| t.tone),
            Some(ToastTone::Warning)
        );

        // 5. Dropping an image FILE with an active session attaches it (does NOT open Picker!)
        model.reduce(AppEvent::FileDropped(sample_png_path.clone()));
        model.finish_drop_batch();
        assert!(!model.ui.picker.open, "dropping a file with active session must not open Picker");
        assert_eq!(model.ministur_attachments.len(), 1);

        // 6. Dropping a FOLDER still opens New Session Picker (existing behavior preserved!)
        model.reduce(AppEvent::FileDropped(sub_dir.clone()));
        model.finish_drop_batch();
        assert!(model.ui.picker.open, "dropping a folder must still open New Session Picker");

        model.manager.terminate_all();
        let _ = std::fs::remove_dir_all(&temp_dir);
    }

    #[test]
    fn code_view_scroll_stays_pinned_under_redraws_and_only_detaches_on_explicit_user_wheel() {
        use ade_term::alacritty_terminal::vte::ansi::Processor;

        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.settings.view_mode = PersistedViewMode::Code;
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: std::env::temp_dir(),
            program: "cmd.exe".into(),
            args: vec!["/C".into(), "ping -n 20 127.0.0.1 >NUL".into()],
        });
        let id = model.active_session.expect("active session");
        let term = model
            .manager
            .session(id)
            .and_then(|s| s.terminal())
            .expect("terminal")
            .term
            .clone();

        // Feed synthetic Claude Code redraw patterns into the terminal:
        // 1) 120 lines of history, 2) synchronized output CSI ?2026h/l + CSI 2J + cursor home/erase,
        // 3) alt-screen enter/exit (CSI ?1049h / CSI ?1049l).
        {
            let mut guard = term.lock();
            let mut proc: Processor = Processor::new();
            let mut stream = Vec::new();
            for i in 0..120 {
                stream.extend_from_slice(format!("claude output line {i}\r\n").as_bytes());
            }
            for step in 0..8 {
                stream.extend_from_slice(b"\x1b[?2026h\x1b[2J\x1b[H");
                stream.extend_from_slice(format!("Claude redraw frame {step}\r\n\x1b[K").as_bytes());
                stream.extend_from_slice(b"\x1b[?2026l");
            }
            stream.extend_from_slice(b"\x1b[?1049hALT SCREEN\x1b[?1049l");
            proc.advance(&mut *guard, &stream);
        }

        // 1. Without explicit user scroll, TerminalWake & resize keep display_offset == 0.
        model.reduce(AppEvent::TerminalWake);
        assert_eq!(term.lock().grid().display_offset(), 0);
        assert_eq!(model.ui.terminal_scroll_offset, 0);
        assert!(!model.views.get(&id).unwrap().user_scrolled_up);

        // Even if display_offset drifts non-zero without user_scrolled_up (e.g. reflow/stray),
        // TerminalWake & ensure_active_size strictly re-pin to 0!
        term.lock().scroll_display(Scroll::Delta(6));
        assert!(term.lock().grid().display_offset() > 0);
        model.reduce(AppEvent::TerminalWake);
        assert_eq!(
            term.lock().grid().display_offset(),
            0,
            "non-user drift must immediately snap back to bottom"
        );
        assert_eq!(model.ui.terminal_scroll_offset, 0);

        // 2. Explicit user wheel up detaches into scrollback & activates the "En alta dön ↓" chip.
        let eff_up = model.reduce(AppEvent::TerminalWheel {
            delta: 3,
            cell: (5, 5),
        });
        assert_eq!(eff_up.damage, DamageKind::Chrome, "chip appearance requires Chrome redraw");
        assert!(term.lock().grid().display_offset() >= 1);
        for _ in 0..40 {
            if !model.is_scroll_animating() {
                break;
            }
            let _ = model.advance_motion(0.016);
        }
        assert!(!model.is_scroll_animating());
        assert!(term.lock().grid().display_offset() >= 9);
        assert!(model.views.get(&id).unwrap().user_scrolled_up);
        assert!(model.ui.terminal_scroll_offset >= 9);

        // 3. Clicking "En alta dön ↓" (HitTarget::TerminalScrollBottom) jumps back to 0.
        let eff_btn = model.reduce(AppEvent::Hit {
            target: HitTarget::TerminalScrollBottom,
            pointer_logical: (1400.0, 820.0),
        });
        assert_eq!(eff_btn.damage, DamageKind::Chrome);
        assert_eq!(term.lock().grid().display_offset(), 0);
        assert_eq!(model.ui.terminal_scroll_offset, 0);
        assert!(!model.views.get(&id).unwrap().user_scrolled_up);

        // 4. Scroll up again, then type a key -> write_active_input jumps back to bottom!
        model.reduce(AppEvent::TerminalWheel {
            delta: 2,
            cell: (5, 5),
        });
        assert!(model.ui.terminal_scroll_offset > 0);
        assert!(model.write_active_input(b"hi"));
        assert_eq!(term.lock().grid().display_offset(), 0);
        assert_eq!(model.ui.terminal_scroll_offset, 0);
        assert!(!model.views.get(&id).unwrap().user_scrolled_up);

        // 5. Scroll up again, then CSI 3J clears scrollback -> TerminalWake clears stale scroll flag.
        model.reduce(AppEvent::TerminalWheel {
            delta: 2,
            cell: (5, 5),
        });
        assert!(model.views.get(&id).unwrap().user_scrolled_up);
        {
            let mut guard = term.lock();
            let mut proc: Processor = Processor::new();
            proc.advance(&mut *guard, b"\x1b[3J");
        }
        let eff_clear = model.reduce(AppEvent::TerminalWake);
        assert_eq!(eff_clear.damage, DamageKind::Chrome);
        assert_eq!(term.lock().grid().display_offset(), 0);
        assert_eq!(model.ui.terminal_scroll_offset, 0);
        assert!(!model.views.get(&id).unwrap().user_scrolled_up);

        // 6. Primary-screen MOUSE_MODE forwards wheel instead of scrolling terminal history!
        {
            let mut guard = term.lock();
            let mut proc: Processor = Processor::new();
            // Refill scrollback and enable X10/SGR mouse reporting on primary screen
            for i in 0..80 {
                proc.advance(&mut *guard, format!("mouse-mode line {i}\r\n").as_bytes());
            }
            proc.advance(&mut *guard, b"\x1b[?1000h\x1b[?1006h");
        }
        model.reduce(AppEvent::TerminalWheel {
            delta: 3,
            cell: (4, 4),
        });
        assert_eq!(
            term.lock().grid().display_offset(),
            0,
            "MOUSE_MODE on primary screen must forward wheel to app rather than scrolling history"
        );
        assert!(!model.views.get(&id).unwrap().user_scrolled_up);

        model.manager.terminate_all();
    }

    #[cfg(windows)]
    #[test]
    fn smooth_scroll_spring_speed_setting_scrollbar_drag_edge_select_keys_and_ministur_anchor() {
        use ade_term::alacritty_terminal::vte::ansi::Processor;

        let mut model = AppModel::new(Arc::new(|| {}));
        model.motion.reduced_motion = false;
        model.last_content_rect = ade_core::Rect::new(280.0, 100.0, 960.0, 560.0);
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: std::env::temp_dir(),
            program: "cmd.exe".into(),
            args: vec!["/K".into(), "prompt $G".into()],
        });
        let id = model.active_session.expect("active session");
        let term = model
            .manager
            .session(id)
            .and_then(|s| s.terminal())
            .expect("terminal")
            .term
            .clone();

        // The shell draws its first screen in its own time and would wipe what the test writes.
        let deadline = Instant::now() + Duration::from_secs(20);
        loop {
            {
                use ade_term::alacritty_terminal::index::Column;
                let guard = term.lock();
                let cursor = guard.grid().cursor.point;
                if cursor.column.0 > 0 && guard.grid()[cursor.line][Column(0)].c == '>' {
                    break;
                }
            }
            assert!(Instant::now() < deadline, "the shell never showed its prompt");
            std::thread::sleep(Duration::from_millis(10));
        }

        // Fill 300 lines of scrollback history
        {
            let mut guard = term.lock();
            let mut proc: Processor = Processor::new();
            for i in 0..300 {
                proc.advance(&mut *guard, format!("scrollback row {i}\r\n").as_bytes());
            }
        }
        model.enforce_scroll_pin_for_session(id);
        assert!(model.ui.terminal_scroll_history >= 200);
        assert!(!model.is_scroll_animating());

        // (a) Precision touchpad sub-line deltas accumulate cleanly & spring settles to 0 idle frames.
        for _ in 0..5 {
            model.reduce(AppEvent::SmoothWheel {
                delta_lines: 0.35,
                delta_px: 7.0,
                discrete_steps: 0,
                cell: (5, 5),
            });
        }
        assert!(model.is_scroll_animating(), "spring should glide while scrolling");
        for _ in 0..40 {
            if !model.is_animating() {
                break;
            }
            let _ = model.advance_motion(0.016);
        }
        assert!(
            !model.is_scroll_animating(),
            "scroll spring must settle cleanly to 0 idle frames"
        );
        assert!(
            model.ui.terminal_scroll_offset >= 1,
            "accumulated fractional touchpad deltas must advance scroll offset"
        );

        // (b) Scroll speed multiplier setting scales wheel distance proportionally.
        model.scroll_active_to_bottom();
        assert_eq!(model.settings.scroll_speed_pct, 100);
        assert!(model.settings.step_scroll_speed(1)); // 150%
        assert!(model.settings.step_scroll_speed(1)); // 200%
        assert_eq!(model.settings.scroll_speed_label(), "2×");
        model.motion.reduced_motion = true;
        model.reduce(AppEvent::TerminalWheel {
            delta: 1,
            cell: (5, 5),
        });
        assert_eq!(
            model.ui.terminal_scroll_offset, 6,
            "2× speed must turn 1 wheel notch (3 lines) into 6 lines"
        );
        assert!(!model.is_scroll_animating(), "reduced_motion snaps with 0 frames");
        model.motion.reduced_motion = false;

        // (c) Scrollbar thumb drag & track click map cleanly across the full history range.
        let eff_track = model.reduce(AppEvent::Hit {
            target: HitTarget::ScrollTrack,
            pointer_logical: (1235.0, 110.0), // near top of track -> near max history
        });
        assert_ne!(eff_track.damage, DamageKind::None);
        assert!(model.is_scrollbar_dragging());
        let top_offset = model.ui.terminal_scroll_offset;
        assert!(
            top_offset > model.ui.terminal_scroll_history / 2,
            "clicking near top of track must jump into upper history, got {top_offset}"
        );
        model.reduce(AppEvent::ScrollbarDrag { pointer_y: 650.0 }); // near bottom
        assert!(
            model.ui.terminal_scroll_offset < 20,
            "dragging thumb to bottom must scroll back near 0, got {}",
            model.ui.terminal_scroll_offset
        );
        model.reduce(AppEvent::TerminalLeftRelease);
        assert!(!model.is_scrollbar_dragging());

        // (d) Selection drag past top edge auto-scrolls history & extends selection; release stops it.
        model.scroll_active_to_bottom();
        model.reduce(AppEvent::TerminalLeftPress { cell: (10, 4) });
        model.reduce(AppEvent::TerminalDragEdge {
            cell: (0, 4),
            edge_lines_per_sec: 30.0,
        });
        assert!(model.is_selection_auto_scrolling());
        assert!(model.is_animating());
        for _ in 0..10 {
            let _ = model.advance_motion(0.05);
        }
        assert!(
            model.ui.terminal_scroll_offset >= 10,
            "edge selection drag must auto-scroll into history"
        );
        let sel = model.views.get(&id).unwrap().selection.expect("selection active");
        assert!(sel.1.0 < sel.0.0, "selection end must extend upward into scrollback");
        model.reduce(AppEvent::TerminalLeftRelease);
        assert!(!model.is_selection_auto_scrolling());

        // (e) Keyboard scrollback shortcuts: Ctrl+Home, Ctrl+End, Shift+PageUp/Down, PageUp/Down.
        model.scroll_active_to_bottom();
        let eff_home = model.reduce(AppEvent::KeyPress {
            key: AppKey::Home,
            text: None,
            mods: KeyMods {
                ctrl: true,
                shift: false,
                alt: false,
            },
        });
        assert!(!eff_home.forward_terminal_key);
        assert_eq!(model.ui.terminal_scroll_offset, model.ui.terminal_scroll_history);

        let eff_end = model.reduce(AppEvent::KeyPress {
            key: AppKey::End,
            text: None,
            mods: KeyMods {
                ctrl: true,
                shift: false,
                alt: false,
            },
        });
        assert!(!eff_end.forward_terminal_key);
        assert_eq!(model.ui.terminal_scroll_offset, 0);

        // Plain PageUp at bottom forwards to PTY; Shift+PageUp enters scrollback.
        let eff_pgup_bottom = model.reduce(AppEvent::KeyPress {
            key: AppKey::PageUp,
            text: None,
            mods: KeyMods::default(),
        });
        assert!(eff_pgup_bottom.forward_terminal_key);

        model.motion.reduced_motion = true;
        let eff_shift_pgup = model.reduce(AppEvent::KeyPress {
            key: AppKey::PageUp,
            text: None,
            mods: KeyMods {
                ctrl: false,
                shift: true,
                alt: false,
            },
        });
        assert!(!eff_shift_pgup.forward_terminal_key);
        assert!(model.ui.terminal_scroll_offset > 0);
        // Once inside history, plain PageDown pages back down without forwarding to PTY.
        let eff_pgdn_hist = model.reduce(AppEvent::KeyPress {
            key: AppKey::PageDown,
            text: None,
            mods: KeyMods::default(),
        });
        assert!(!eff_pgdn_hist.forward_terminal_key);
        assert_eq!(model.ui.terminal_scroll_offset, 0);

        // (f) & (g) Ministür scroll quality: scroll anchoring when new messages arrive + bottom pill.
        model.settings.view_mode = PersistedViewMode::Ministur;
        {
            let mut guard = term.lock();
            let mut proc: Processor = Processor::new();
            proc.advance(&mut *guard, b"\x1b[2J\x1b[3J\x1b[H");
            for i in 0..24 {
                proc.advance(
                    &mut *guard,
                    format!("> Kullanıcı mesajı {i}\r\n● Yanıt bloğu {i} için detaylı açıklama satırı.\r\n\r\n")
                        .as_bytes(),
                );
            }
        }
        model.sync_ui();
        model.reduce(AppEvent::SmoothWheel {
            delta_lines: 4.0,
            delta_px: 180.0,
            discrete_steps: 2,
            cell: (2, 2),
        });
        let before_scroll = model.ministur_scroll.get(&id).copied().unwrap_or(0.0);
        let before_total = model.ministur_last_total_h.get(&id).copied().unwrap_or(0.0);
        assert!(before_scroll > 50.0, "Ministür must scroll up smoothly");

        // New assistant message arrives while user is scrolled up -> offset increases by delta_h (no jump!).
        {
            let mut guard = term.lock();
            let mut proc: Processor = Processor::new();
            proc.advance(
                &mut *guard,
                b"> Yeni soru geldi\r\n\xe2\x97\x8f Yeni cevap blogu geldi ve baya uzun bir metin iceriyor ki yukseklik artsin.\r\n\r\n",
            );
        }
        model.sync_ui();
        let after_scroll = model.ministur_scroll.get(&id).copied().unwrap_or(0.0);
        let after_total = model.ministur_last_total_h.get(&id).copied().unwrap_or(0.0);
        if after_total > before_total + 1.0 {
            let expected_shift = after_total - before_total;
            assert!(
                ((after_scroll - before_scroll) - expected_shift).abs() < 2.0,
                "Ministür scroll must anchor reading position without jump: before={before_scroll} after={after_scroll} delta_h={expected_shift}"
            );
        }

        // Clicking "En alta dön ↓" in Ministür returns cleanly to 0.
        let eff_min_bot = model.reduce(AppEvent::Hit {
            target: HitTarget::TerminalScrollBottom,
            pointer_logical: (1100.0, 600.0),
        });
        assert_eq!(eff_min_bot.damage, DamageKind::Chrome);
        assert_eq!(model.ministur_scroll.get(&id).copied().unwrap_or(0.0), 0.0);

        model.manager.terminate_all();
    }

    #[test]
    fn claude_messageless_probe_triggers_on_demand_respects_setting_and_shows_honest_fallback() {
        let mut model = AppModel::new(Arc::new(|| {}));
        assert!(model.settings.claude_probe_without_message);

        // 1. Clicking Claude capsule when enabled triggers on-demand probe + probing flag.
        let eff_on = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaProvider(0),
            pointer_logical: (320.0, 860.0),
        });
        assert!(eff_on.refresh_claude_quota);
        assert!(eff_on.rescan_local_usage);
        assert!(!eff_on.refresh_agy_quota);
        assert!(model.ui.claude_quota_probing);

        // 2. Probe failure clears probing flag and shows quiet honest hint when no cache exists.
        let eff_err = model.reduce(AppEvent::ClaudeProbeError(
            ade_usage::ClaudeProbeError::TrustPrompt.user_hint_tr(),
        ));
        assert_eq!(eff_err.damage, DamageKind::Chrome);
        assert!(!model.ui.claude_quota_probing);
        assert!(matches!(
            &model.ui.quota[0],
            QuotaProviderState::Error {
                provider: ade_ui::sample::Provider::Claude,
                reason
            } if reason == "ilk mesajdan sonra güncellenir"
        ));
        // Must stay quiet (no noisy toast popup on silent probe fallback)
        assert!(model.ui.toast.is_none());

        // 3. Disabling setting prevents probe from triggering.
        model.settings.claude_probe_without_message = false;
        let eff_off = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaProvider(0),
            pointer_logical: (320.0, 860.0),
        });
        assert!(!eff_off.refresh_claude_quota);
        assert!(!model.ui.claude_quota_probing);
    }

    #[test]
    fn claude_popover_toggles_on_chip_click_and_closes_on_escape() {
        let mut model = AppModel::new(Arc::new(|| {}));
        let now = 1_800_000_000i64;
        model.usage_clock_override = Some((now, 0));
        let snap = UsageSnapshot {
            claude_quota: Some(ade_usage::ClaudeQuotaSummary {
                five_hour: Some(ade_usage::QuotaWindow::from_used_pct(
                    86.0,
                    Some(now + 7_800),
                    Some(300),
                )),
                seven_day: Some(ade_usage::QuotaWindow::from_used_pct(
                    42.0,
                    Some(now + 259_200),
                    Some(10_080),
                )),
                updated_at_epoch: Some(now - 10),
            }),
            ..Default::default()
        };
        model.reduce(AppEvent::UsageUpdated(Box::new(snap)));
        assert!(model.ui.claude_popover.is_none());

        // Click Claude chevron chip -> opens Claude dual-window popover
        let eff_open = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaChip(0),
            pointer_logical: (580.0, 860.0),
        });
        assert_eq!(eff_open.damage, DamageKind::Chrome);
        let groups = model
            .ui
            .claude_popover
            .as_ref()
            .expect("claude popover opens");
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].bars.len(), 2);
        assert_eq!(groups[0].bars[0].label, "5 saatlik");
        assert_eq!(groups[0].bars[1].label, "Haftalık");

        // Escape closes it cleanly
        let eff_esc = model.reduce(AppEvent::KeyPress {
            key: AppKey::Escape,
            text: None,
            mods: KeyMods::default(),
        });
        assert_eq!(eff_esc.damage, DamageKind::Chrome);
        assert!(model.ui.claude_popover.is_none());
    }

    #[test]
    fn clicking_codex_opens_its_window_popover_and_the_other_slots_close_it() {
        let mut model = AppModel::new(Arc::new(|| {}));
        let now = 1_800_000_000i64;
        model.usage_clock_override = Some((now, 0));
        let snap = UsageSnapshot {
            codex: Some(ade_usage::CodexSnapshot {
                primary_quota: Some(ade_usage::QuotaWindow::from_used_pct(38.0, Some(now + 7_000), Some(300))),
                secondary_quota: Some(ade_usage::QuotaWindow::from_used_pct(20.0, Some(now + 200_000), Some(10_080))),
                updated_at_epoch: Some(now - 5),
                ..Default::default()
            }),
            ..Default::default()
        };
        model.reduce(AppEvent::UsageUpdated(Box::new(snap)));
        assert!(model.ui.codex_popover.is_none());

        // The Codex slot itself reacts (it used to do nothing visible).
        let open = model.reduce(AppEvent::Hit {
            target: HitTarget::QuotaProvider(1),
            pointer_logical: (640.0, 860.0),
        });
        assert_eq!(open.damage, DamageKind::Chrome);
        let groups = model.ui.codex_popover.as_ref().expect("codex popover opens");
        assert_eq!(groups[0].name, "Codex");
        assert_eq!(groups[0].bars.len(), 2);
        assert_eq!(groups[0].bars[0].label, "5 saatlik");
        assert_eq!(groups[0].bars[1].label, "Haftalık");

        // A second click closes it; Escape closes it too.
        model.reduce(AppEvent::Hit { target: HitTarget::QuotaChip(1), pointer_logical: (640.0, 860.0) });
        assert!(model.ui.codex_popover.is_none());
        model.reduce(AppEvent::Hit { target: HitTarget::QuotaProvider(1), pointer_logical: (640.0, 860.0) });
        assert!(model.ui.codex_popover.is_some());
        model.reduce(AppEvent::KeyPress { key: AppKey::Escape, text: None, mods: KeyMods::default() });
        assert!(model.ui.codex_popover.is_none());
    }

    #[test]
    fn ministur_composer_supports_word_delete_repeat_cursor_selection_undo_multiline_and_altgr() {
        let _guard = MODEL_PTY_LOCK.lock().unwrap_or_else(|e| e.into_inner());
        let mut model = AppModel::new(Arc::new(|| {}));
        model.reduce(AppEvent::SpawnCustom {
            agent: ProcessAgent::Claude,
            cwd: std::env::current_dir().unwrap_or_else(|_| PathBuf::from(".")),
            program: if cfg!(windows) {
                "cmd.exe".into()
            } else {
                "sh".into()
            },
            args: if cfg!(windows) {
                vec!["/C".into(), "ping -n 30 127.0.0.1 >NUL".into()]
            } else {
                vec!["-c".into(), "sleep 30".into()]
            },
        });
        model.settings.view_mode = PersistedViewMode::Ministur;
        model.sync_ui();

        let none = KeyMods::default();
        let ctrl = KeyMods {
            ctrl: true,
            ..Default::default()
        };
        let shift = KeyMods {
            shift: true,
            ..Default::default()
        };
        let ctrl_shift = KeyMods {
            ctrl: true,
            shift: true,
            alt: false,
        };
        let altgr = KeyMods {
            ctrl: true,
            alt: true,
            shift: false,
        };

        let type_str = |m: &mut AppModel, s: &str| {
            for ch in s.chars() {
                let s_ch = ch.to_string();
                let key = if ch == ' ' {
                    AppKey::Space
                } else {
                    AppKey::Char(s_ch.clone())
                };
                m.reduce(AppEvent::KeyPress {
                    key,
                    text: Some(s_ch),
                    mods: none,
                });
            }
        };

        // 1. Type Turkish UTF-8 words + Windows AltGr symbols (`@`, `{`, `}`, `\`, `€`)
        type_str(&mut model, "çalışan öykü şehri ");
        for sym in ["@", "{", "}", "\\", "€"] {
            let eff = model.reduce(AppEvent::KeyPress {
                key: AppKey::Char(sym.into()),
                text: Some(sym.into()),
                mods: altgr,
            });
            assert_eq!(eff.damage, DamageKind::Chrome);
            assert!(!model.ui.picker.open, "AltGr must never open picker");
            assert!(!model.ui.search_focused, "AltGr must never focus search");
        }
        assert_eq!(model.ministur_input, "çalışan öykü şehri @{}\\€");

        // 2. Repeated Ctrl+Backspace (simulating OS key repeat hold) deletes word-by-word cleanly
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Backspace,
            text: None,
            mods: ctrl,
        });
        assert_eq!(model.ministur_input, "çalışan öykü şehri ");
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Backspace,
            text: None,
            mods: ctrl,
        });
        assert_eq!(model.ministur_input, "çalışan öykü ");
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Backspace,
            text: None,
            mods: ctrl,
        });
        assert_eq!(model.ministur_input, "çalışan ");

        // 3. Ctrl+Z undo restores previous state cleanly
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("z".into()),
            text: None,
            mods: ctrl,
        });
        assert_eq!(model.ministur_input, "çalışan öykü ");

        // 4. Ctrl+Enter inserts newline without submitting; Home/End navigate within line
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Enter,
            text: Some("\r".into()),
            mods: ctrl,
        });
        type_str(&mut model, "ikinci satır");
        assert_eq!(model.ministur_input, "çalışan öykü \nikinci satır");

        // Home moves to start of second line; Ctrl+Delete deletes "ikinci"
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Home,
            text: None,
            mods: none,
        });
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Delete,
            text: None,
            mods: ctrl,
        });
        assert_eq!(model.ministur_input, "çalışan öykü \n satır");

        // 5. Shift+End selects remainder of second line; Ctrl+C copies, Ctrl+X cuts
        model.reduce(AppEvent::KeyPress {
            key: AppKey::End,
            text: None,
            mods: shift,
        });
        let eff_copy = model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("c".into()),
            text: None,
            mods: ctrl,
        });
        assert_eq!(eff_copy.copy_text.as_deref(), Some(" satır"));

        let eff_cut = model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("x".into()),
            text: None,
            mods: ctrl,
        });
        assert_eq!(eff_cut.copy_text.as_deref(), Some(" satır"));
        assert_eq!(model.ministur_input, "çalışan öykü \n");

        // 6. Ctrl+Left / Ctrl+Shift+Left selects previous word, typing replaces selection
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Left,
            text: None,
            mods: none,
        });
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Left,
            text: None,
            mods: ctrl_shift,
        });
        assert_eq!(model.ministur_selected_text().as_deref(), Some("öykü "));
        type_str(&mut model, "şiir ");
        assert_eq!(model.ministur_input, "çalışan şiir \n");

        // 7. Ctrl+A selects all and Backspace clears cleanly
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("a".into()),
            text: None,
            mods: ctrl,
        });
        model.reduce(AppEvent::KeyPress {
            key: AppKey::Backspace,
            text: None,
            mods: none,
        });
        assert!(model.ministur_input.is_empty());

        // 8. Code view forwards repeated Ctrl+Backspace & AltGr without intercepting Ctrl+T/Ctrl+K
        model.settings.view_mode = PersistedViewMode::Code;
        model.sync_ui();
        for _ in 0..3 {
            let eff = model.reduce(AppEvent::KeyPress {
                key: AppKey::Backspace,
                text: None,
                mods: ctrl,
            });
            assert!(
                eff.forward_terminal_key,
                "Code view must forward every Ctrl+Backspace (including OS key repeats)"
            );
        }
        let eff_altgr_t = model.reduce(AppEvent::KeyPress {
            key: AppKey::Char("@".into()),
            text: Some("@".into()),
            mods: altgr,
        });
        assert!(eff_altgr_t.forward_terminal_key);
        assert!(!model.ui.picker.open);
        assert!(!model.ui.search_focused);

        model.manager.terminate_all();
    }
}
