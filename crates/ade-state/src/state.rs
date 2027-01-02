//! Versioned, atomic, debounced local persistence for Miny (`%LOCALAPPDATA%\Miny\state.json`).
//!
//! Privacy invariants:
//! - Persists ONLY UI/session layout metadata (agent kind, folder path, title, open/closed tab
//!   order, active tab index), window geometry/screen, recent folders (<= 5), and at most 7
//!   user settings.
//! - NEVER persists chat content, transcripts, tokens, credentials, environment variables,
//!   or MCP server definitions/env/headers/args/url.
//! - Corrupt or unsupported-version `state.json` is moved aside to `state.json.bad` and
//!   defaults are returned cleanly without crashing.

use std::{
    env, fmt, fs,
    path::{Path, PathBuf},
    sync::atomic::{AtomicU64, Ordering},
    time::{Duration, Instant},
};

use crate::json::{JsonScanner, quote_string};

/// Current on-disk schema version for `state.json`.
pub const STATE_SCHEMA_VERSION: u32 = 1;

/// Maximum permitted size for reading `state.json` (1 MiB).
pub const MAX_STATE_FILE_BYTES: usize = 1024 * 1024;

/// Default debounce interval between state changes and disk writes (2 seconds).
pub const DEFAULT_SAVE_DEBOUNCE: Duration = Duration::from_secs(2);

/// Allowed RAM warning threshold options in MiB (1 GB, 1.5 GB default, 2 GB, 3 GB, 4 GB).
pub const RAM_THRESHOLD_OPTIONS_MB: [u32; 5] = [1024, 1536, 2048, 3072, 4096];

/// Allowed terminal font scale percentages (`100` = default 13.5px / 21.0px line height).
pub const FONT_SCALE_OPTIONS_PCT: [u16; 6] = [85, 90, 100, 110, 125, 140];

/// Allowed wheel/touchpad scroll speed multipliers in percent (`100` = default 1×).
pub const SCROLL_SPEED_OPTIONS_PCT: [u16; 5] = [50, 75, 100, 150, 200];

const MAX_SESSIONS: usize = 64;
const MAX_RECENT_FOLDERS: usize = 5;
const MAX_PATH_CHARS: usize = 1024;
const MAX_TITLE_CHARS: usize = 128;
const MAX_MONITOR_CHARS: usize = 128;

static STATE_TMP_SEQ: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PersistedAgent {
    Claude,
    Codex,
    Agy,
    #[default]
    Shell,
}

impl PersistedAgent {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Claude => "claude",
            Self::Codex => "codex",
            Self::Agy => "agy",
            Self::Shell => "shell",
        }
    }

    pub fn from_str_checked(s: &str) -> Option<Self> {
        match s {
            "claude" => Some(Self::Claude),
            "codex" => Some(Self::Codex),
            "agy" => Some(Self::Agy),
            "shell" => Some(Self::Shell),
            _ => None,
        }
    }
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PersistedViewMode {
    #[default]
    Code,
    Ministur,
}

impl PersistedViewMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Code => "code",
            Self::Ministur => "ministur",
        }
    }

    pub fn from_str_checked(s: &str) -> Option<Self> {
        match s {
            "code" => Some(Self::Code),
            "ministur" => Some(Self::Ministur),
            _ => None,
        }
    }
}

/// Persisted application color theme (`state.json` `settings.theme`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PersistedColorTheme {
    #[default]
    Nane,
    Mavi,
    Pembe,
    Kirmizi,
    Siyah,
    Beyaz,
}

impl PersistedColorTheme {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Nane => "nane",
            Self::Mavi => "mavi",
            Self::Pembe => "pembe",
            Self::Kirmizi => "kirmizi",
            Self::Siyah => "siyah",
            Self::Beyaz => "beyaz",
        }
    }

    pub fn from_str_checked(s: &str) -> Option<Self> {
        match s {
            "nane" => Some(Self::Nane),
            "mavi" => Some(Self::Mavi),
            "pembe" => Some(Self::Pembe),
            "kirmizi" => Some(Self::Kirmizi),
            "siyah" => Some(Self::Siyah),
            "beyaz" => Some(Self::Beyaz),
            _ => None,
        }
    }
}

/// Persisted quota display mode (`state.json` `settings.quota_display_mode`).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, Hash)]
pub enum PersistedQuotaDisplayMode {
    #[default]
    Used,
    Remaining,
}

impl PersistedQuotaDisplayMode {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Used => "used",
            Self::Remaining => "remaining",
        }
    }

    pub fn from_str_checked(s: &str) -> Option<Self> {
        match s {
            "used" => Some(Self::Used),
            "remaining" => Some(Self::Remaining),
            _ => None,
        }
    }
}

/// Persisted session entry (metadata ONLY: agent, folder, title, open/closed tab flag).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PersistedSession {
    pub agent: PersistedAgent,
    pub cwd: String,
    pub title: String,
    pub tab_open: bool,
    /// Agent conversation id (an opaque token, never content) so the exact conversation reopens.
    pub resume_id: Option<String>,
}

/// Privacy-safe metadata for a session that can be resumed from the agent's own history.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RecentSession {
    pub agent: PersistedAgent,
    pub cwd: String,
    pub title: String,
    pub closed_at: u64,
    /// Agent conversation id used to resume exactly this conversation.
    pub resume_id: Option<String>,
}

/// Conversation ids are UUID-like tokens; anything else is dropped on load and never reaches a
/// command line.
pub fn is_valid_resume_id(id: &str) -> bool {
    (8..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_alphanumeric() || c == '-')
}

/// Persisted window position, logical/physical size, maximized state, and screen name.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WindowPlacement {
    pub x: i32,
    pub y: i32,
    pub width: u32,
    pub height: u32,
    pub maximized: bool,
    pub monitor: Option<String>,
}

/// Compact 8 user-facing settings persisted in `state.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct AppSettings {
    /// (1) View mode theme: Code or Ministür.
    pub view_mode: PersistedViewMode,
    /// (2) Application color theme (default: Nane).
    pub theme: PersistedColorTheme,
    /// (3) Per-session RAM warning threshold in MiB (1024..=4096; default 1536 = 1.5 GiB).
    pub ram_warning_threshold_mb: u32,
    /// (4) Restore saved sessions on startup (`--continue`).
    pub restore_sessions_on_startup: bool,
    /// (5) Terminal font scale percentage (`85..=140`; default `100`).
    pub terminal_font_scale_pct: u16,
    /// (6) Enable Claude statusLine injection and local Claude quota/status reading.
    pub claude_status_enabled: bool,
    /// (7) Auto-refresh agy quota once at startup.
    pub agy_auto_refresh_on_startup: bool,
    /// (8) Optional animated agent mascots inside Ministür view (default: off).
    pub ministur_mascots: bool,
    /// (9) Scroll speed multiplier percentage (`50..=200`; default `100` = 1×).
    pub scroll_speed_pct: u16,
    /// (10) Read Claude quota via short-lived hidden `/usage` session without sending a message (default: on).
    pub claude_probe_without_message: bool,
    /// (11) Quota strip & popover display mode: Used (`%42 kullanıldı`, default) or Remaining (`%58 kalan`).
    pub quota_display_mode: PersistedQuotaDisplayMode,
    /// (12) Play a short system sound when an agent session finishes its work (default: on).
    pub finish_sound: bool,
    /// (13) Remote management from a paired phone (default: off; nothing runs while off).
    pub remote_enabled: bool,
}

impl Default for AppSettings {
    fn default() -> Self {
        Self {
            view_mode: PersistedViewMode::Code,
            theme: PersistedColorTheme::Nane,
            ram_warning_threshold_mb: 1536,
            restore_sessions_on_startup: true,
            terminal_font_scale_pct: 100,
            claude_status_enabled: true,
            agy_auto_refresh_on_startup: true,
            ministur_mascots: false,
            scroll_speed_pct: 100,
            claude_probe_without_message: true,
            quota_display_mode: PersistedQuotaDisplayMode::Used,
            finish_sound: true,
            remote_enabled: false,
        }
    }
}

impl AppSettings {
    pub fn ram_threshold_bytes(&self) -> u64 {
        u64::from(self.ram_warning_threshold_mb.clamp(1024, 4096)) * 1024 * 1024
    }

    pub fn terminal_font_scale(&self) -> f32 {
        f32::from(self.terminal_font_scale_pct.clamp(85, 140)) / 100.0
    }

    pub fn scroll_speed_multiplier(&self) -> f32 {
        f32::from(self.scroll_speed_pct.clamp(50, 200)) / 100.0
    }

    /// Step the scroll speed multiplier through `SCROLL_SPEED_OPTIONS_PCT`.
    pub fn step_scroll_speed(&mut self, delta: i8) -> bool {
        let cur = SCROLL_SPEED_OPTIONS_PCT
            .iter()
            .position(|&v| v == self.scroll_speed_pct)
            .unwrap_or(2);
        let next = if delta > 0 {
            (cur + 1).min(SCROLL_SPEED_OPTIONS_PCT.len() - 1)
        } else if delta < 0 {
            cur.saturating_sub(1)
        } else {
            cur
        };
        if next != cur {
            self.scroll_speed_pct = SCROLL_SPEED_OPTIONS_PCT[next];
            true
        } else {
            false
        }
    }

    /// Format the current scroll speed multiplier in Turkish (`0,5×`, `0,75×`, `1×`, `1,5×`, `2×`).
    pub fn scroll_speed_label(&self) -> String {
        match snap_scroll_speed_pct(self.scroll_speed_pct) {
            50 => "0,5×".into(),
            75 => "0,75×".into(),
            100 => "1×".into(),
            150 => "1,5×".into(),
            200 => "2×".into(),
            other => format!("{:.2}×", f64::from(other) / 100.0).replace('.', ","),
        }
    }

    /// Step the RAM threshold through `RAM_THRESHOLD_OPTIONS_MB`.
    pub fn step_ram_threshold(&mut self, delta: i8) -> bool {
        let cur = RAM_THRESHOLD_OPTIONS_MB
            .iter()
            .position(|&v| v == self.ram_warning_threshold_mb)
            .unwrap_or(1);
        let next = if delta > 0 {
            (cur + 1).min(RAM_THRESHOLD_OPTIONS_MB.len() - 1)
        } else if delta < 0 {
            cur.saturating_sub(1)
        } else {
            cur
        };
        if next != cur {
            self.ram_warning_threshold_mb = RAM_THRESHOLD_OPTIONS_MB[next];
            true
        } else {
            false
        }
    }

    /// Step the terminal font scale through `FONT_SCALE_OPTIONS_PCT`.
    pub fn step_font_scale(&mut self, delta: i8) -> bool {
        let cur = FONT_SCALE_OPTIONS_PCT
            .iter()
            .position(|&v| v == self.terminal_font_scale_pct)
            .unwrap_or(2);
        let next = if delta > 0 {
            (cur + 1).min(FONT_SCALE_OPTIONS_PCT.len() - 1)
        } else if delta < 0 {
            cur.saturating_sub(1)
        } else {
            cur
        };
        if next != cur {
            self.terminal_font_scale_pct = FONT_SCALE_OPTIONS_PCT[next];
            true
        } else {
            false
        }
    }

    /// Format the current RAM threshold in Turkish (`1 GB`, `1,5 GB`, `2 GB`, `3 GB`, `4 GB`).
    pub fn ram_threshold_label(&self) -> String {
        match self.ram_warning_threshold_mb {
            1024 => "1 GB".into(),
            1536 => "1,5 GB".into(),
            2048 => "2 GB".into(),
            3072 => "3 GB".into(),
            4096 => "4 GB".into(),
            other => format!("{:.1} GB", f64::from(other) / 1024.0).replace('.', ","),
        }
    }

    fn normalize(&mut self) {
        self.ram_warning_threshold_mb = snap_ram_threshold_mb(self.ram_warning_threshold_mb);
        self.terminal_font_scale_pct = snap_font_scale_pct(self.terminal_font_scale_pct);
        self.scroll_speed_pct = snap_scroll_speed_pct(self.scroll_speed_pct);
    }
}

fn snap_ram_threshold_mb(val: u32) -> u32 {
    *RAM_THRESHOLD_OPTIONS_MB
        .iter()
        .min_by_key(|&&opt| opt.abs_diff(val))
        .unwrap_or(&1536)
}

fn snap_font_scale_pct(val: u16) -> u16 {
    *FONT_SCALE_OPTIONS_PCT
        .iter()
        .min_by_key(|&&opt| opt.abs_diff(val))
        .unwrap_or(&100)
}

fn snap_scroll_speed_pct(val: u16) -> u16 {
    *SCROLL_SPEED_OPTIONS_PCT
        .iter()
        .min_by_key(|&&opt| opt.abs_diff(val))
        .unwrap_or(&100)
}

/// Persisted numeric-only rate-limit window (no identity/tokens/paths).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersistedQuotaWindow {
    pub remaining_pct: u8,
    pub resets_at_epoch: Option<i64>,
    pub window_minutes: Option<u32>,
}

/// Persisted numeric-only Claude quota snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PersistedClaudeQuota {
    pub five_hour: Option<PersistedQuotaWindow>,
    pub seven_day: Option<PersistedQuotaWindow>,
    pub updated_at_epoch: Option<i64>,
}

/// Strictly allowlisted enum tag for agy model groups (never stores raw account strings).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PersistedAgyGroupKind {
    Gemini,
    ClaudeAndGpt,
    Other,
}

impl PersistedAgyGroupKind {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::Gemini => "gemini",
            Self::ClaudeAndGpt => "claude_and_gpt",
            Self::Other => "other",
        }
    }

    pub fn from_str_checked(s: &str) -> Option<Self> {
        match s {
            "gemini" => Some(Self::Gemini),
            "claude_and_gpt" => Some(Self::ClaudeAndGpt),
            "other" => Some(Self::Other),
            _ => None,
        }
    }
}

/// Strictly allowlisted enum tag for agy plan classification.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum PersistedAgyPlan {
    ProOrUltra,
    FreeOrPlus,
    WorkspaceTeams,
    WorkspacePayg,
    WorkspaceOther,
    #[default]
    Unknown,
}

impl PersistedAgyPlan {
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::ProOrUltra => "pro_or_ultra",
            Self::FreeOrPlus => "free_or_plus",
            Self::WorkspaceTeams => "workspace_teams",
            Self::WorkspacePayg => "workspace_payg",
            Self::WorkspaceOther => "workspace_other",
            Self::Unknown => "unknown",
        }
    }

    pub fn from_str_checked(s: &str) -> Option<Self> {
        match s {
            "pro_or_ultra" => Some(Self::ProOrUltra),
            "free_or_plus" => Some(Self::FreeOrPlus),
            "workspace_teams" => Some(Self::WorkspaceTeams),
            "workspace_payg" => Some(Self::WorkspacePayg),
            "workspace_other" => Some(Self::WorkspaceOther),
            "unknown" => Some(Self::Unknown),
            _ => None,
        }
    }
}

/// Persisted numeric-only agy group quota.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct PersistedAgyGroup {
    pub kind: PersistedAgyGroupKind,
    pub five_hour: Option<PersistedQuotaWindow>,
    pub weekly: Option<PersistedQuotaWindow>,
}

/// Persisted numeric-only agy quota snapshot.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PersistedAgyQuota {
    pub plan: PersistedAgyPlan,
    pub groups: Vec<PersistedAgyGroup>,
    pub updated_at_epoch: Option<i64>,
}

/// Last known numeric-only quota snapshots persisted in `state.json` so startup is never blank.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct PersistedQuotaCache {
    pub claude: Option<PersistedClaudeQuota>,
    pub agy: Option<PersistedAgyQuota>,
}

impl PersistedQuotaCache {
    pub fn is_empty(&self) -> bool {
        self.claude.is_none() && self.agy.is_none()
    }
}

/// Complete persisted Miny application state (`state.json`).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AppState {
    pub version: u32,
    pub sessions: Vec<PersistedSession>,
    /// Ordered indices into `sessions` indicating open tab order.
    pub open_tab_indices: Vec<usize>,
    /// Index into `sessions` of the active/focused tab, if any.
    pub active_session_index: Option<usize>,
    pub window: Option<WindowPlacement>,
    pub recent_folders: Vec<String>,
    pub settings: AppSettings,
    pub recent_sessions: Vec<RecentSession>,
    pub clean_exit: bool,
    pub quota_cache: Option<PersistedQuotaCache>,
}

impl Default for AppState {
    fn default() -> Self {
        Self {
            version: STATE_SCHEMA_VERSION,
            sessions: Vec::new(),
            open_tab_indices: Vec::new(),
            active_session_index: None,
            window: None,
            recent_folders: Vec::new(),
            settings: AppSettings::default(),
            recent_sessions: Vec::new(),
            clean_exit: true,
            quota_cache: None,
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
#[allow(clippy::large_enum_variant)]
pub enum StateLoadOutcome {
    Loaded(AppState),
    Missing,
    CorruptBackedUp {
        backup_path: PathBuf,
    },
    UnsupportedVersionBackedUp {
        found_version: Option<u32>,
        backup_path: PathBuf,
    },
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum StateError {
    IoFailed,
    InvalidJson,
    UnsupportedVersion(Option<u32>),
}

impl fmt::Display for StateError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match self {
            Self::IoFailed => write!(f, "Durum dosyası okunamadı veya yazılamadı"),
            Self::InvalidJson => write!(f, "Durum dosyası bozuk JSON içeriyor"),
            Self::UnsupportedVersion(_) => write!(f, "Durum dosyası sürümü desteklenmiyor"),
        }
    }
}

impl std::error::Error for StateError {}

/// Default path to Miny's persisted state file (`%LOCALAPPDATA%\Miny\state.json`).
pub fn default_state_path() -> PathBuf {
    if let Some(p) = env::var_os("MINY_STATE_PATH")
        && !p.is_empty()
    {
        return PathBuf::from(p);
    }
    #[cfg(windows)]
    if let Some(local) = env::var_os("LOCALAPPDATA")
        && !local.is_empty()
    {
        return PathBuf::from(local).join("Miny").join("state.json");
    }
    if let Some(xdg) = env::var_os("XDG_STATE_HOME")
        && !xdg.is_empty()
    {
        return PathBuf::from(xdg).join("Miny").join("state.json");
    }
    if let Some(home) = env::var_os("HOME")
        && !home.is_empty()
    {
        return PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("Miny")
            .join("state.json");
    }
    env::temp_dir().join("Miny").join("state.json")
}

/// Serialize `AppState` to clean, deterministic, UTF-8 JSON (strict allowlist of fields only).
pub fn serialize_state(state: &AppState) -> String {
    let mut out = String::with_capacity(1024);
    out.push_str("{\n");
    out.push_str(&format!("  \"version\": {},\n", STATE_SCHEMA_VERSION));

    // Sessions
    out.push_str("  \"sessions\": [");
    let count = state.sessions.len().min(MAX_SESSIONS);
    for (idx, s) in state.sessions.iter().take(count).enumerate() {
        if idx > 0 {
            out.push(',');
        }
        out.push_str("\n    {");
        out.push_str(&format!("\"agent\":{},", quote_string(s.agent.as_str())));
        out.push_str(&format!("\"cwd\":{},", quote_string(&s.cwd)));
        out.push_str(&format!("\"title\":{},", quote_string(&s.title)));
        if let Some(rid) = s.resume_id.as_deref().filter(|r| is_valid_resume_id(r)) {
            out.push_str(&format!("\"resume_id\":{},", quote_string(rid)));
        }
        out.push_str(&format!("\"tab_open\":{}", s.tab_open));
        out.push('}');
    }
    if count > 0 {
        out.push_str("\n  ");
    }
    out.push_str("],\n");

    out.push_str("  \"clean_exit\": ");
    out.push_str(if state.clean_exit {
        "true,\n"
    } else {
        "false,\n"
    });
    out.push_str("  \"recent_sessions\": [");
    for (idx, s) in state.recent_sessions.iter().take(8).enumerate() {
        if idx > 0 {
            out.push_str(", ");
        }
        let resume = s
            .resume_id
            .as_deref()
            .filter(|r| is_valid_resume_id(r))
            .map(|r| format!("\"resume_id\":{},", quote_string(r)))
            .unwrap_or_default();
        out.push_str(&format!(
            "{{\"agent\":{},\"cwd\":{},\"title\":{},{resume}\"closed_at\":{}}}",
            quote_string(s.agent.as_str()),
            quote_string(&s.cwd),
            quote_string(&s.title),
            s.closed_at
        ));
    }
    out.push_str("],\n");

    // Open tab order (only valid indices)
    out.push_str("  \"open_tab_indices\": [");
    let mut first_tab = true;
    for &i in &state.open_tab_indices {
        if i < count {
            if !first_tab {
                out.push(',');
            }
            out.push_str(&i.to_string());
            first_tab = false;
        }
    }
    out.push_str("],\n");

    // Active session index
    match state.active_session_index.filter(|&i| i < count) {
        Some(idx) => out.push_str(&format!("  \"active_session_index\": {idx},\n")),
        None => out.push_str("  \"active_session_index\": null,\n"),
    }

    // Window placement
    if let Some(w) = &state.window {
        out.push_str("  \"window\": {");
        out.push_str(&format!("\"x\":{},", w.x));
        out.push_str(&format!("\"y\":{},", w.y));
        out.push_str(&format!("\"width\":{},", w.width));
        out.push_str(&format!("\"height\":{},", w.height));
        out.push_str(&format!("\"maximized\":{},", w.maximized));
        match &w.monitor {
            Some(mon) => out.push_str(&format!("\"monitor\":{}", quote_string(mon))),
            None => out.push_str("\"monitor\":null"),
        }
        out.push_str("},\n");
    } else {
        out.push_str("  \"window\": null,\n");
    }

    // Recent folders (max 5)
    out.push_str("  \"recent_folders\": [");
    for (idx, f) in state
        .recent_folders
        .iter()
        .take(MAX_RECENT_FOLDERS)
        .enumerate()
    {
        if idx > 0 {
            out.push_str(", ");
        }
        out.push_str(&quote_string(f));
    }
    out.push_str("],\n");

    // Settings (8)
    let st = &state.settings;
    out.push_str("  \"settings\": {\n");
    out.push_str(&format!(
        "    \"view_mode\": {},\n",
        quote_string(st.view_mode.as_str())
    ));
    out.push_str(&format!(
        "    \"theme\": {},\n",
        quote_string(st.theme.as_str())
    ));
    out.push_str(&format!(
        "    \"ram_warning_threshold_mb\": {},\n",
        snap_ram_threshold_mb(st.ram_warning_threshold_mb)
    ));
    out.push_str(&format!(
        "    \"restore_sessions_on_startup\": {},\n",
        st.restore_sessions_on_startup
    ));
    out.push_str(&format!(
        "    \"terminal_font_scale_pct\": {},\n",
        snap_font_scale_pct(st.terminal_font_scale_pct)
    ));
    out.push_str(&format!(
        "    \"claude_status_enabled\": {},\n",
        st.claude_status_enabled
    ));
    out.push_str(&format!(
        "    \"agy_auto_refresh_on_startup\": {},\n",
        st.agy_auto_refresh_on_startup
    ));
    out.push_str(&format!(
        "    \"ministur_mascots\": {},\n",
        st.ministur_mascots
    ));
    out.push_str(&format!(
        "    \"finish_sound\": {},\n",
        st.finish_sound
    ));
    out.push_str(&format!(
        "    \"remote_enabled\": {},\n",
        st.remote_enabled
    ));
    out.push_str(&format!(
        "    \"scroll_speed_pct\": {},\n",
        snap_scroll_speed_pct(st.scroll_speed_pct)
    ));
    out.push_str(&format!(
        "    \"claude_probe_without_message\": {},\n",
        st.claude_probe_without_message
    ));
    out.push_str(&format!(
        "    \"quota_display_mode\": {}\n",
        quote_string(st.quota_display_mode.as_str())
    ));
    if let Some(cache) = state.quota_cache.as_ref().filter(|c| !c.is_empty()) {
        out.push_str("  },\n");
        out.push_str("  \"quota_cache\": {\n");
        write_opt_claude_quota(&mut out, cache.claude.as_ref());
        out.push_str(",\n");
        write_opt_agy_quota(&mut out, cache.agy.as_ref());
        out.push_str("\n  }\n");
    } else {
        out.push_str("  }\n");
    }
    out.push_str("}\n");
    out
}

fn write_opt_quota_window(out: &mut String, w: Option<&PersistedQuotaWindow>) {
    match w {
        None => out.push_str("null"),
        Some(win) => {
            out.push_str(&format!("{{\"remaining_pct\":{}", win.remaining_pct.min(100)));
            match win.resets_at_epoch {
                Some(ts) => out.push_str(&format!(",\"resets_at_epoch\":{ts}")),
                None => out.push_str(",\"resets_at_epoch\":null"),
            }
            match win.window_minutes {
                Some(m) => out.push_str(&format!(",\"window_minutes\":{m}}}")),
                None => out.push_str(",\"window_minutes\":null}"),
            }
        }
    }
}

fn write_opt_claude_quota(out: &mut String, claude: Option<&PersistedClaudeQuota>) {
    out.push_str("    \"claude\": ");
    match claude {
        None => out.push_str("null"),
        Some(c) => {
            out.push_str("{\"five_hour\":");
            write_opt_quota_window(out, c.five_hour.as_ref());
            out.push_str(",\"seven_day\":");
            write_opt_quota_window(out, c.seven_day.as_ref());
            match c.updated_at_epoch {
                Some(ts) => out.push_str(&format!(",\"updated_at_epoch\":{ts}}}")),
                None => out.push_str(",\"updated_at_epoch\":null}"),
            }
        }
    }
}

fn write_opt_agy_quota(out: &mut String, agy: Option<&PersistedAgyQuota>) {
    out.push_str("    \"agy\": ");
    match agy {
        None => out.push_str("null"),
        Some(a) => {
            out.push_str(&format!("{{\"plan\":{},\"groups\":[", quote_string(a.plan.as_str())));
            for (idx, g) in a.groups.iter().take(4).enumerate() {
                if idx > 0 {
                    out.push(',');
                }
                out.push_str(&format!("{{\"kind\":{},\"five_hour\":", quote_string(g.kind.as_str())));
                write_opt_quota_window(out, g.five_hour.as_ref());
                out.push_str(",\"weekly\":");
                write_opt_quota_window(out, g.weekly.as_ref());
                out.push('}');
            }
            out.push(']');
            match a.updated_at_epoch {
                Some(ts) => out.push_str(&format!(",\"updated_at_epoch\":{ts}}}")),
                None => out.push_str(",\"updated_at_epoch\":null}"),
            }
        }
    }
}

/// Deserialize `AppState` using the streaming `JsonScanner` (unknown fields are skipped without
/// allocating strings). Rejects missing or unsupported schema versions.
pub fn deserialize_state(input: &str) -> Result<AppState, StateError> {
    let mut scanner = JsonScanner::new(input);
    scanner.skip_ws();
    if scanner.peek() != Some(b'{') {
        return Err(StateError::InvalidJson);
    }

    let mut version: Option<u32> = None;
    let mut sessions: Vec<PersistedSession> = Vec::new();
    let mut open_tab_indices: Vec<usize> = Vec::new();
    let mut active_session_index: Option<usize> = None;
    let mut window: Option<WindowPlacement> = None;
    let mut recent_folders: Vec<String> = Vec::new();
    let mut settings = AppSettings::default();
    let mut recent_sessions = Vec::new();
    let mut clean_exit = true;
    let mut quota_cache: Option<PersistedQuotaCache> = None;

    scanner
        .scan_object(0, |key, sc| match key {
            Some("version") => {
                version = sc.read_u64_or_skip(1)?.and_then(|v| u32::try_from(v).ok());
                Ok(true)
            }
            Some("sessions") => {
                sc.skip_ws();
                if sc.peek() != Some(b'[') {
                    return Ok(false);
                }
                sc.scan_array(1, |asc| {
                    if sessions.len() >= MAX_SESSIONS {
                        return Ok(false);
                    }
                    asc.skip_ws();
                    if asc.peek() != Some(b'{') {
                        return Ok(false);
                    }
                    let mut agent: Option<PersistedAgent> = None;
                    let mut cwd: Option<String> = None;
                    let mut title: Option<String> = None;
                    let mut tab_open: bool = true;
                    let mut resume_id: Option<String> = None;
                    asc.scan_object(2, |sk, ssc| match sk {
                        Some("agent") => {
                            if let Some(kb) = ssc.read_small_str_or_skip::<16>(3)?
                                && let Some(s) = kb.as_str()
                            {
                                agent = PersistedAgent::from_str_checked(s);
                            }
                            Ok(true)
                        }
                        Some("cwd") => {
                            cwd = ssc.read_bounded_string_or_skip(3, MAX_PATH_CHARS)?;
                            Ok(true)
                        }
                        Some("title") => {
                            title = ssc.read_bounded_string_or_skip(3, MAX_TITLE_CHARS)?;
                            Ok(true)
                        }
                        Some("tab_open") => {
                            if let Some(b) = ssc.read_bool_or_skip(3)? {
                                tab_open = b;
                            }
                            Ok(true)
                        }
                        Some("resume_id") => {
                            resume_id = ssc
                                .read_bounded_string_or_skip(3, 64)?
                                .filter(|r| is_valid_resume_id(r));
                            Ok(true)
                        }
                        _ => Ok(false),
                    })?;
                    if let (Some(agent), Some(cwd)) = (agent, cwd)
                        && !cwd.trim().is_empty()
                    {
                        let title = title.filter(|t| !t.trim().is_empty()).unwrap_or_else(|| {
                            Path::new(&cwd)
                                .file_name()
                                .map(|n| n.to_string_lossy().into_owned())
                                .unwrap_or_else(|| cwd.clone())
                        });
                        sessions.push(PersistedSession {
                            agent,
                            cwd,
                            title,
                            tab_open,
                            resume_id,
                        });
                    }
                    Ok(true)
                })?;
                Ok(true)
            }
            Some("open_tab_indices") => {
                sc.skip_ws();
                if sc.peek() != Some(b'[') {
                    return Ok(false);
                }
                sc.scan_array(1, |asc| {
                    if open_tab_indices.len() < MAX_SESSIONS
                        && let Some(v) = asc.read_u64_or_skip(2)?
                        && let Ok(idx) = usize::try_from(v)
                    {
                        open_tab_indices.push(idx);
                    }
                    Ok(true)
                })?;
                Ok(true)
            }
            Some("active_session_index") => {
                active_session_index = sc
                    .read_u64_or_skip(1)?
                    .and_then(|v| usize::try_from(v).ok());
                Ok(true)
            }
            Some("window") => {
                sc.skip_ws();
                if sc.peek() != Some(b'{') {
                    return Ok(false);
                }
                let mut x: Option<i32> = None;
                let mut y: Option<i32> = None;
                let mut width: Option<u32> = None;
                let mut height: Option<u32> = None;
                let mut maximized = false;
                let mut monitor: Option<String> = None;
                sc.scan_object(1, |wk, wsc| match wk {
                    Some("x") => {
                        x = wsc.read_i64_or_skip(2)?.and_then(|v| i32::try_from(v).ok());
                        Ok(true)
                    }
                    Some("y") => {
                        y = wsc.read_i64_or_skip(2)?.and_then(|v| i32::try_from(v).ok());
                        Ok(true)
                    }
                    Some("width") => {
                        width = wsc.read_u64_or_skip(2)?.and_then(|v| u32::try_from(v).ok());
                        Ok(true)
                    }
                    Some("height") => {
                        height = wsc.read_u64_or_skip(2)?.and_then(|v| u32::try_from(v).ok());
                        Ok(true)
                    }
                    Some("maximized") => {
                        if let Some(b) = wsc.read_bool_or_skip(2)? {
                            maximized = b;
                        }
                        Ok(true)
                    }
                    Some("monitor") => {
                        monitor = wsc
                            .read_bounded_string_or_skip(2, MAX_MONITOR_CHARS)?
                            .filter(|s| !s.trim().is_empty());
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
                if let (Some(x), Some(y), Some(width), Some(height)) = (x, y, width, height)
                    && width >= 320
                    && height >= 240
                    && width <= 16_384
                    && height <= 16_384
                {
                    window = Some(WindowPlacement {
                        x,
                        y,
                        width,
                        height,
                        maximized,
                        monitor,
                    });
                }
                Ok(true)
            }
            Some("recent_folders") => {
                sc.skip_ws();
                if sc.peek() != Some(b'[') {
                    return Ok(false);
                }
                sc.scan_array(1, |asc| {
                    if recent_folders.len() >= MAX_RECENT_FOLDERS {
                        return Ok(false);
                    }
                    if let Some(path) = asc.read_bounded_string_or_skip(2, MAX_PATH_CHARS)?
                        && !path.trim().is_empty()
                        && !recent_folders.contains(&path)
                    {
                        recent_folders.push(path);
                    }
                    Ok(true)
                })?;
                Ok(true)
            }
            Some("clean_exit") => {
                if let Some(value) = sc.read_bool_or_skip(1)? {
                    clean_exit = value;
                }
                Ok(true)
            }
            Some("recent_sessions") => {
                sc.skip_ws();
                if sc.peek() != Some(b'[') {
                    return Ok(false);
                }
                sc.scan_array(1, |asc| {
                    if recent_sessions.len() >= 8 {
                        return Ok(false);
                    }
                    asc.skip_ws();
                    if asc.peek() != Some(b'{') {
                        return Ok(false);
                    }
                    let mut agent = None;
                    let mut cwd = None;
                    let mut title = None;
                    let mut closed_at = 0;
                    let mut resume_id: Option<String> = None;
                    asc.scan_object(2, |key, field| match key {
                        Some("agent") => {
                            if let Some(value) = field.read_small_str_or_skip::<16>(3)?
                                && let Some(value) = value.as_str()
                            {
                                agent = PersistedAgent::from_str_checked(value);
                            }
                            Ok(true)
                        }
                        Some("cwd") => {
                            cwd = field.read_bounded_string_or_skip(3, MAX_PATH_CHARS)?;
                            Ok(true)
                        }
                        Some("title") => {
                            title = field.read_bounded_string_or_skip(3, MAX_TITLE_CHARS)?;
                            Ok(true)
                        }
                        Some("closed_at") => {
                            closed_at = field.read_u64_or_skip(3)?.unwrap_or(0);
                            Ok(true)
                        }
                        Some("resume_id") => {
                            resume_id = field
                                .read_bounded_string_or_skip(3, 64)?
                                .filter(|r| is_valid_resume_id(r));
                            Ok(true)
                        }
                        _ => Ok(false),
                    })?;
                    if let (Some(agent), Some(cwd), Some(title)) = (agent, cwd, title) {
                        recent_sessions.push(RecentSession {
                            agent,
                            cwd,
                            title,
                            closed_at,
                            resume_id,
                        });
                    }
                    Ok(true)
                })?;
                Ok(true)
            }
            Some("settings") => {
                sc.skip_ws();
                if sc.peek() != Some(b'{') {
                    return Ok(false);
                }
                sc.scan_object(1, |sk, ssc| match sk {
                    Some("view_mode") => {
                        if let Some(kb) = ssc.read_small_str_or_skip::<16>(2)?
                            && let Some(s) = kb.as_str()
                            && let Some(mode) = PersistedViewMode::from_str_checked(s)
                        {
                            settings.view_mode = mode;
                        }
                        Ok(true)
                    }
                    Some("theme") => {
                        if let Some(kb) = ssc.read_small_str_or_skip::<16>(2)?
                            && let Some(s) = kb.as_str()
                            && let Some(theme) = PersistedColorTheme::from_str_checked(s)
                        {
                            settings.theme = theme;
                        }
                        Ok(true)
                    }
                    Some("ram_warning_threshold_mb") => {
                        if let Some(v) = ssc.read_u64_or_skip(2)?
                            && let Ok(mb) = u32::try_from(v)
                        {
                            settings.ram_warning_threshold_mb = mb;
                        }
                        Ok(true)
                    }
                    Some("restore_sessions_on_startup") => {
                        if let Some(b) = ssc.read_bool_or_skip(2)? {
                            settings.restore_sessions_on_startup = b;
                        }
                        Ok(true)
                    }
                    Some("terminal_font_scale_pct") => {
                        if let Some(v) = ssc.read_u64_or_skip(2)?
                            && let Ok(pct) = u16::try_from(v)
                        {
                            settings.terminal_font_scale_pct = pct;
                        }
                        Ok(true)
                    }
                    Some("claude_status_enabled") => {
                        if let Some(b) = ssc.read_bool_or_skip(2)? {
                            settings.claude_status_enabled = b;
                        }
                        Ok(true)
                    }
                    Some("agy_auto_refresh_on_startup") => {
                        if let Some(b) = ssc.read_bool_or_skip(2)? {
                            settings.agy_auto_refresh_on_startup = b;
                        }
                        Ok(true)
                    }
                    Some("finish_sound") => {
                        if let Some(b) = ssc.read_bool_or_skip(2)? {
                            settings.finish_sound = b;
                        }
                        Ok(true)
                    }
                    Some("remote_enabled") => {
                        if let Some(b) = ssc.read_bool_or_skip(2)? {
                            settings.remote_enabled = b;
                        }
                        Ok(true)
                    }
                    Some("ministur_mascots") => {
                        if let Some(b) = ssc.read_bool_or_skip(2)? {
                            settings.ministur_mascots = b;
                        }
                        Ok(true)
                    }
                    Some("scroll_speed_pct") => {
                        if let Some(v) = ssc.read_u64_or_skip(2)?
                            && let Ok(pct) = u16::try_from(v)
                        {
                            settings.scroll_speed_pct = pct;
                        }
                        Ok(true)
                    }
                    Some("claude_probe_without_message") => {
                        if let Some(b) = ssc.read_bool_or_skip(2)? {
                            settings.claude_probe_without_message = b;
                        }
                        Ok(true)
                    }
                    Some("quota_display_mode") => {
                        if let Some(kb) = ssc.read_small_str_or_skip::<16>(2)?
                            && let Some(s) = kb.as_str()
                            && let Some(mode) = PersistedQuotaDisplayMode::from_str_checked(s)
                        {
                            settings.quota_display_mode = mode;
                        }
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
                Ok(true)
            }
            Some("quota_cache") => {
                sc.skip_ws();
                if sc.peek() != Some(b'{') {
                    return Ok(false);
                }
                let mut cache = PersistedQuotaCache::default();
                sc.scan_object(1, |qk, qsc| match qk {
                    Some("claude") => {
                        cache.claude = scan_persisted_claude_quota(qsc, 2)?;
                        Ok(true)
                    }
                    Some("agy") => {
                        cache.agy = scan_persisted_agy_quota(qsc, 2)?;
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
                if !cache.is_empty() {
                    quota_cache = Some(cache);
                }
                Ok(true)
            }
            _ => Ok(false),
        })
        .map_err(|_| StateError::InvalidJson)?;

    scanner.finish().map_err(|_| StateError::InvalidJson)?;

    if version != Some(STATE_SCHEMA_VERSION) {
        return Err(StateError::UnsupportedVersion(version));
    }

    settings.normalize();

    let count = sessions.len();
    open_tab_indices.retain(|&idx| idx < count && sessions[idx].tab_open);
    // Deduplicate open_tab_indices while preserving order, and add any open session missing from list.
    let mut dedup_tabs = Vec::with_capacity(open_tab_indices.len());
    for idx in open_tab_indices {
        if !dedup_tabs.contains(&idx) {
            dedup_tabs.push(idx);
        }
    }
    for (idx, s) in sessions.iter().enumerate() {
        if s.tab_open && !dedup_tabs.contains(&idx) {
            dedup_tabs.push(idx);
        }
    }
    let active_session_index = active_session_index.filter(|&idx| idx < count);

    Ok(AppState {
        version: STATE_SCHEMA_VERSION,
        sessions,
        open_tab_indices: dedup_tabs,
        active_session_index,
        window,
        recent_folders,
        settings,
        recent_sessions,
        clean_exit,
        quota_cache,
    })
}

fn scan_persisted_quota_window(
    sc: &mut JsonScanner<'_>,
    depth: usize,
) -> Result<Option<PersistedQuotaWindow>, crate::json::JsonError> {
    sc.skip_ws();
    if sc.peek() != Some(b'{') {
        sc.skip_value(depth)?;
        return Ok(None);
    }
    let mut remaining_pct: Option<u8> = None;
    let mut resets_at_epoch: Option<i64> = None;
    let mut window_minutes: Option<u32> = None;
    sc.scan_object(depth, |k, s| match k {
        Some("remaining_pct") => {
            remaining_pct = s
                .read_u64_or_skip(depth + 1)?
                .map(|v| v.min(100) as u8);
            Ok(true)
        }
        Some("resets_at_epoch") => {
            resets_at_epoch = s.read_i64_or_skip(depth + 1)?;
            Ok(true)
        }
        Some("window_minutes") => {
            window_minutes = s
                .read_u64_or_skip(depth + 1)?
                .and_then(|v| u32::try_from(v).ok());
            Ok(true)
        }
        _ => Ok(false),
    })?;
    Ok(remaining_pct.map(|pct| PersistedQuotaWindow {
        remaining_pct: pct,
        resets_at_epoch,
        window_minutes,
    }))
}

fn scan_persisted_claude_quota(
    sc: &mut JsonScanner<'_>,
    depth: usize,
) -> Result<Option<PersistedClaudeQuota>, crate::json::JsonError> {
    sc.skip_ws();
    if sc.peek() != Some(b'{') {
        sc.skip_value(depth)?;
        return Ok(None);
    }
    let mut five_hour = None;
    let mut seven_day = None;
    let mut updated_at_epoch = None;
    sc.scan_object(depth, |k, s| match k {
        Some("five_hour") => {
            five_hour = scan_persisted_quota_window(s, depth + 1)?;
            Ok(true)
        }
        Some("seven_day") => {
            seven_day = scan_persisted_quota_window(s, depth + 1)?;
            Ok(true)
        }
        Some("updated_at_epoch") => {
            updated_at_epoch = s.read_i64_or_skip(depth + 1)?;
            Ok(true)
        }
        _ => Ok(false),
    })?;
    if five_hour.is_none() && seven_day.is_none() {
        return Ok(None);
    }
    Ok(Some(PersistedClaudeQuota {
        five_hour,
        seven_day,
        updated_at_epoch,
    }))
}

fn scan_persisted_agy_quota(
    sc: &mut JsonScanner<'_>,
    depth: usize,
) -> Result<Option<PersistedAgyQuota>, crate::json::JsonError> {
    sc.skip_ws();
    if sc.peek() != Some(b'{') {
        sc.skip_value(depth)?;
        return Ok(None);
    }
    let mut plan = PersistedAgyPlan::Unknown;
    let mut groups: Vec<PersistedAgyGroup> = Vec::new();
    let mut updated_at_epoch = None;
    sc.scan_object(depth, |k, s| match k {
        Some("plan") => {
            if let Some(kb) = s.read_small_str_or_skip::<24>(depth + 1)?
                && let Some(raw) = kb.as_str()
                && let Some(p) = PersistedAgyPlan::from_str_checked(raw)
            {
                plan = p;
            }
            Ok(true)
        }
        Some("updated_at_epoch") => {
            updated_at_epoch = s.read_i64_or_skip(depth + 1)?;
            Ok(true)
        }
        Some("groups") => {
            s.skip_ws();
            if s.peek() != Some(b'[') {
                return Ok(false);
            }
            s.scan_array(depth + 1, |asc| {
                if groups.len() >= 4 {
                    return Ok(false);
                }
                asc.skip_ws();
                if asc.peek() != Some(b'{') {
                    return Ok(false);
                }
                let mut kind: Option<PersistedAgyGroupKind> = None;
                let mut five_hour = None;
                let mut weekly = None;
                asc.scan_object(depth + 2, |gk, gsc| match gk {
                    Some("kind") => {
                        if let Some(kb) = gsc.read_small_str_or_skip::<24>(depth + 3)?
                            && let Some(raw) = kb.as_str()
                        {
                            kind = PersistedAgyGroupKind::from_str_checked(raw);
                        }
                        Ok(true)
                    }
                    Some("five_hour") => {
                        five_hour = scan_persisted_quota_window(gsc, depth + 3)?;
                        Ok(true)
                    }
                    Some("weekly") => {
                        weekly = scan_persisted_quota_window(gsc, depth + 3)?;
                        Ok(true)
                    }
                    _ => Ok(false),
                })?;
                if let Some(kind) = kind
                    && (five_hour.is_some() || weekly.is_some())
                {
                    groups.push(PersistedAgyGroup {
                        kind,
                        five_hour,
                        weekly,
                    });
                }
                Ok(true)
            })?;
            Ok(true)
        }
        _ => Ok(false),
    })?;
    if plan == PersistedAgyPlan::Unknown && groups.is_empty() {
        return Ok(None);
    }
    Ok(Some(PersistedAgyQuota {
        plan,
        groups,
        updated_at_epoch,
    }))
}

fn bad_backup_path(path: &Path) -> PathBuf {
    let mut os = path.as_os_str().to_os_string();
    os.push(".bad");
    PathBuf::from(os)
}

fn backup_bad_state_file(path: &Path) -> PathBuf {
    let backup = bad_backup_path(path);
    let _ = fs::remove_file(&backup);
    if fs::rename(path, &backup).is_err() {
        let _ = fs::copy(path, &backup);
        let _ = fs::remove_file(path);
    }
    backup
}

/// Load `state.json` safely. Corrupt or unsupported-version files are moved aside to
/// `state.json.bad` and defaults should be used by the caller.
pub fn load_state(path: &Path) -> StateLoadOutcome {
    let meta = match fs::metadata(path) {
        Ok(m) => m,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return StateLoadOutcome::Missing,
        Err(_) => {
            let backup_path = backup_bad_state_file(path);
            return StateLoadOutcome::CorruptBackedUp { backup_path };
        }
    };
    if meta.len() as usize > MAX_STATE_FILE_BYTES {
        let backup_path = backup_bad_state_file(path);
        return StateLoadOutcome::CorruptBackedUp { backup_path };
    }
    let Ok(content) = fs::read_to_string(path) else {
        let backup_path = backup_bad_state_file(path);
        return StateLoadOutcome::CorruptBackedUp { backup_path };
    };
    match deserialize_state(&content) {
        Ok(state) => StateLoadOutcome::Loaded(state),
        Err(StateError::UnsupportedVersion(found_version)) => {
            let backup_path = backup_bad_state_file(path);
            StateLoadOutcome::UnsupportedVersionBackedUp {
                found_version,
                backup_path,
            }
        }
        Err(_) => {
            let backup_path = backup_bad_state_file(path);
            StateLoadOutcome::CorruptBackedUp { backup_path }
        }
    }
}

/// Atomically write `state` to `path`.
pub fn save_state_atomic(path: &Path, state: &AppState) -> Result<(), StateError> {
    write_atomic(path, serialize_state(state).as_bytes()).map_err(|_| StateError::IoFailed)
}

/// Write `bytes` to `path` via a sibling temporary file + rename, creating the folder if needed.
/// Retries briefly on Windows sharing violations and always removes the temp file on failure.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> std::io::Result<()> {
    use std::io::Write as _;
    let (Some(parent), Some(name)) = (path.parent(), path.file_name().and_then(|n| n.to_str())) else {
        return Err(std::io::ErrorKind::InvalidInput.into());
    };
    fs::create_dir_all(parent)?;
    let seq = STATE_TMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let tmp_path = parent.join(format!(".{name}.tmp.{}.{seq}", std::process::id()));

    let mut file = fs::File::create(&tmp_path)?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(error) = written {
        let _ = fs::remove_file(&tmp_path);
        return Err(error);
    }

    let mut attempt = 0;
    loop {
        let Err(error) = fs::rename(&tmp_path, path) else {
            return Ok(());
        };
        #[cfg(windows)]
        {
            if replace_file_windows(&tmp_path, path) {
                return Ok(());
            }
        }
        attempt += 1;
        if attempt == 5 {
            let _ = fs::remove_file(&tmp_path);
            return Err(error);
        }
        std::thread::sleep(Duration::from_millis(10 * attempt));
    }
}

#[cfg(windows)]
fn replace_file_windows(tmp: &Path, target: &Path) -> bool {
    use std::os::windows::ffi::OsStrExt;
    const MOVEFILE_REPLACE_EXISTING: u32 = 0x1;
    const MOVEFILE_WRITE_THROUGH: u32 = 0x8;

    #[link(name = "kernel32")]
    unsafe extern "system" {
        fn MoveFileExW(src: *const u16, dst: *const u16, flags: u32) -> i32;
    }

    let src_w: Vec<u16> = tmp.as_os_str().encode_wide().chain(Some(0)).collect();
    let dst_w: Vec<u16> = target.as_os_str().encode_wide().chain(Some(0)).collect();
    unsafe {
        MoveFileExW(
            src_w.as_ptr(),
            dst_w.as_ptr(),
            MOVEFILE_REPLACE_EXISTING | MOVEFILE_WRITE_THROUGH,
        ) != 0
    }
}

/// Debounced state saver that writes ONLY when state revisions advance and at most once per
/// `debounce` window (zero idle disk writes or CPU overhead).
#[derive(Debug)]
pub struct StateSaver {
    path: PathBuf,
    debounce: Duration,
    last_saved_revision: u64,
    last_written_json: Option<String>,
    dirty_since: Option<Instant>,
    write_count: u64,
}

impl StateSaver {
    pub fn new(path: PathBuf, debounce: Duration, initial_revision: u64) -> Self {
        Self {
            path,
            debounce,
            last_saved_revision: initial_revision,
            last_written_json: None,
            dirty_since: None,
            write_count: 0,
        }
    }

    pub fn path(&self) -> &Path {
        &self.path
    }

    pub fn write_count(&self) -> u64 {
        self.write_count
    }

    /// Record whether `current_revision` has unpersisted changes and return the next due instant
    /// if a debounced flush is pending (`None` when clean -> zero idle timer overhead).
    pub fn next_flush_due(&mut self, current_revision: u64, now: Instant) -> Option<Instant> {
        if current_revision == self.last_saved_revision {
            self.dirty_since = None;
            return None;
        }
        let since = *self.dirty_since.get_or_insert(now);
        Some(since + self.debounce)
    }

    /// Flush to disk if dirty AND the debounce window has elapsed. Returns `true` if a disk write
    /// occurred.
    pub fn flush_if_due<F>(
        &mut self,
        current_revision: u64,
        now: Instant,
        build_state: F,
    ) -> Result<bool, StateError>
    where
        F: FnOnce() -> AppState,
    {
        let Some(due) = self.next_flush_due(current_revision, now) else {
            return Ok(false);
        };
        if now < due {
            return Ok(false);
        }
        self.flush_now(current_revision, build_state)
    }

    /// Force an immediate flush (e.g., on clean application exit) if dirty.
    pub fn flush_now<F>(
        &mut self,
        current_revision: u64,
        build_state: F,
    ) -> Result<bool, StateError>
    where
        F: FnOnce() -> AppState,
    {
        if current_revision == self.last_saved_revision {
            self.dirty_since = None;
            return Ok(false);
        }
        let state = build_state();
        let json = serialize_state(&state);
        self.last_saved_revision = current_revision;
        self.dirty_since = None;
        if self.last_written_json.as_deref() == Some(json.as_str()) {
            return Ok(false);
        }
        save_state_atomic(&self.path, &state)?;
        self.last_written_json = Some(json);
        self.write_count += 1;
        Ok(true)
    }
}
