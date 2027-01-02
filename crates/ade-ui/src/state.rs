//! Live Phase 4 UI state types (`UiState` and domain models).
//!
//! Designed so `ade-app` + `ade-sessions` can bind real session lists, open tabs, search input,
//! process RAM metrics, quota states, banners, toasts, floating session picker, row context menus,
//! and confirmation dialogs directly without hand-formatting strings.

use crate::motion::UiMotionState;
use crate::render::MainContent;
use crate::sample::{
    AgyPopoverGroup, ChildSessionItem, ContextRing, CornerBadge, GpuPromptData, McpPanelData,
    Provider, QuotaProviderData, RamWarningData, SessionHeaderData, SidebarData, SubtextTone,
    TabItem, ViewMode,
};
use crate::theme::ColorTheme;

/// Unique session identifier owned by `ade-sessions` / `ade-app`.
pub type SessionId = String;

/// Per-session RAM threshold above which the pale-yellow `RAM` badge appears (`1.5 GiB`).
pub const RAM_HIGH_THRESHOLD_BYTES: u64 = 1_536 * 1024 * 1024;

/// Selectable agent / shell type for sessions and the "Yeni oturum" picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum AgentKind {
    #[default]
    Claude,
    Codex,
    Agy,
    Shell,
}

impl AgentKind {
    /// Fixed display order used in the "Yeni oturum" picker (`0..4`).
    pub const ALL: [AgentKind; 4] = [
        AgentKind::Claude,
        AgentKind::Codex,
        AgentKind::Agy,
        AgentKind::Shell,
    ];

    pub const fn display_name(self) -> &'static str {
        match self {
            AgentKind::Claude => "Claude",
            AgentKind::Codex => "Codex",
            AgentKind::Agy => "agy",
            AgentKind::Shell => "Kabuk",
        }
    }

    pub const fn from_provider(provider: Provider) -> Self {
        match provider {
            Provider::Claude => AgentKind::Claude,
            Provider::Codex => AgentKind::Codex,
            Provider::Agy => AgentKind::Agy,
        }
    }

    pub const fn to_provider(self) -> Option<Provider> {
        match self {
            AgentKind::Claude => Some(Provider::Claude),
            AgentKind::Codex => Some(Provider::Codex),
            AgentKind::Agy => Some(Provider::Agy),
            AgentKind::Shell => None,
        }
    }

    pub const fn from_index(index: usize) -> Option<Self> {
        match index {
            0 => Some(AgentKind::Claude),
            1 => Some(AgentKind::Codex),
            2 => Some(AgentKind::Agy),
            3 => Some(AgentKind::Shell),
            _ => None,
        }
    }

    pub const fn index(self) -> usize {
        match self {
            AgentKind::Claude => 0,
            AgentKind::Codex => 1,
            AgentKind::Agy => 2,
            AgentKind::Shell => 3,
        }
    }

    pub const fn row_icon_size(self) -> f32 {
        match self {
            AgentKind::Claude | AgentKind::Codex | AgentKind::Shell => 14.0,
            AgentKind::Agy => 15.0,
        }
    }
}

/// Lifecycle status of a session shown in sidebar rows, tab indicators, and the terminal footer.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum SessionStatus {
    /// Process is actively running (breathing mint dot at bottom-right).
    #[default]
    Running,
    /// Process is alive and waiting for user input.
    Idle,
    /// Agent is waiting for explicit user approval (amber `!` corner badge).
    WaitingApproval,
    /// Process exited cleanly (exit code 0).
    Finished,
    /// Process exited, but the operating system did not report a numeric exit code.
    ExitedUnknown,
    /// Process exited with a non-zero exit code (soft rose badge/dot + exit strip).
    Error(i32),
    /// Session's tab is closed (dimmed 0.55 ring, `"sekme kapalı"` subtitle).
    ClosedTab,
    /// Working directory or CLI executable could not be found (`"bulunamadı"`).
    NotFound,
}

impl SessionStatus {
    /// Returns `true` when the active terminal should show the exited/restart bar below it.
    pub const fn shows_exit_bar(self) -> bool {
        matches!(
            self,
            SessionStatus::Finished
                | SessionStatus::ExitedUnknown
                | SessionStatus::Error(_)
                | SessionStatus::NotFound
        )
    }

    pub const fn exit_code(self) -> Option<i32> {
        match self {
            SessionStatus::Finished => Some(0),
            SessionStatus::Error(code) => Some(code),
            _ => None,
        }
    }
}

/// Real-data session record rendered in the sidebar, top tabs, and session header.
#[derive(Debug, Clone)]
pub struct SessionEntry {
    pub id: SessionId,
    pub agent: AgentKind,
    pub title: String,
    /// Project or folder display name used to group rows in the sidebar.
    pub project: String,
    /// Optional path shown in the session header (`"{project} · {folder_path}"`).
    pub folder_path: Option<String>,
    pub status: SessionStatus,
    /// Process tree RAM in bytes (`None` if unmeasured or exited).
    pub ram_bytes: Option<u64>,
    /// Remaining context as a `0.0..=1.0` ratio (e.g. `0.64` = `%64`; values `> 1.0` are also
    /// safely treated as `0..=100` percentages). `None` renders the dashed gray "unknown" ring.
    pub context_remaining: Option<f32>,
    /// Marks context reading as stale (renders ring at 0.6 opacity).
    pub context_stale: bool,
    /// Number of delegated child branches (`0` hides the branch badge).
    pub branch_count: u8,
    /// Optional chevron state on the branch badge (`Some(true)` expanded, `Some(false)` collapsed).
    pub branch_expanded: Option<bool>,
    /// Unread finished indicator (solid mint dot when no higher-priority Error/Approval badge).
    pub unread: bool,
    /// Optional elapsed time string (e.g. `"3 dk"`, `"2 sa"`).
    pub elapsed: Option<String>,
    /// Optional explicit subtitle override; when `None`, formatted from `agent`, `status`, `ram_bytes`, `elapsed`.
    pub subtitle_override: Option<String>,
    /// Optional delegated child rows shown beneath this session.
    pub children: Vec<ChildSessionItem>,
}

impl SessionEntry {
    /// Create a minimal running session entry with sensible defaults.
    pub fn new(
        id: impl Into<SessionId>,
        agent: AgentKind,
        title: impl Into<String>,
        project: impl Into<String>,
    ) -> Self {
        Self {
            id: id.into(),
            agent,
            title: title.into(),
            project: project.into(),
            folder_path: None,
            status: SessionStatus::Running,
            ram_bytes: None,
            context_remaining: None,
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: false,
            elapsed: None,
            subtitle_override: None,
            children: Vec::new(),
        }
    }

    /// Convert `context_remaining` (`0.0..=1.0` ratio or `0.0..=100.0` percent) to `0..=100` percent.
    pub fn context_pct(&self) -> Option<u8> {
        let v = self.context_remaining?;
        if !v.is_finite() {
            return None;
        }
        let pct = if v <= 1.0 {
            (v.clamp(0.0, 1.0) * 100.0).round()
        } else {
            v.clamp(0.0, 100.0).round()
        };
        Some(pct as u8)
    }

    /// Resolve the sidebar context ring representation (`None` => dashed gray `ContextRing::Unknown`).
    pub fn context_ring(&self) -> ContextRing {
        match self.context_pct() {
            Some(remaining_pct) => ContextRing::Known {
                remaining_pct,
                stale: self.context_stale,
            },
            None => ContextRing::Unknown,
        }
    }

    pub fn ram_high(&self) -> bool {
        self.ram_high_with_threshold(RAM_HIGH_THRESHOLD_BYTES)
    }

    pub fn ram_high_with_threshold(&self, threshold_bytes: u64) -> bool {
        self.ram_bytes.is_some_and(|b| b >= threshold_bytes)
    }

    /// Corner badge priority per checkpoint4: Error > Approval > Unread.
    pub fn corner_badge(&self) -> CornerBadge {
        match self.status {
            SessionStatus::Error(_) | SessionStatus::NotFound => CornerBadge::Error,
            SessionStatus::WaitingApproval => CornerBadge::Approval,
            _ if self.unread => CornerBadge::Unread,
            _ => CornerBadge::None,
        }
    }

    pub fn subtext_tone(&self) -> SubtextTone {
        match self.status {
            SessionStatus::Error(_) | SessionStatus::NotFound => SubtextTone::Error,
            SessionStatus::ClosedTab => SubtextTone::Closed,
            _ => SubtextTone::Normal,
        }
    }

    /// Build the human-readable Turkish subtitle for the sidebar row.
    pub fn formatted_subtitle(&self) -> String {
        if let Some(custom) = &self.subtitle_override {
            return custom.clone();
        }
        let mut parts: Vec<String> = Vec::with_capacity(4);
        parts.push(self.agent.display_name().to_string());

        match self.status {
            SessionStatus::Running => parts.push("çalışıyor".into()),
            SessionStatus::Idle => parts.push("boşta".into()),
            SessionStatus::WaitingApproval => parts.push("onay bekliyor".into()),
            SessionStatus::Finished => parts.push("bitti".into()),
            SessionStatus::ExitedUnknown => parts.push("bitti".into()),
            SessionStatus::Error(code) => {
                parts.push("hata".into());
                parts.push(format!("çıkış kodu {code}"));
            }
            SessionStatus::ClosedTab => parts.push("sekme kapalı".into()),
            SessionStatus::NotFound => parts.push("bulunamadı".into()),
        }

        if !matches!(
            self.status,
            SessionStatus::Error(_) | SessionStatus::NotFound
        ) && let Some(bytes) = self.ram_bytes
        {
            parts.push(format_ram_bytes(bytes));
        }

        if !matches!(
            self.status,
            SessionStatus::ClosedTab | SessionStatus::NotFound
        ) && let Some(elapsed) = &self.elapsed
            && !elapsed.is_empty()
        {
            parts.push(elapsed.clone());
        }

        parts.join(" · ")
    }
}

/// Format byte counts with Turkish decimal comma (`412 MB`, `1,9 GB`, `85 MB`).
pub fn format_ram_bytes(bytes: u64) -> String {
    const KIB: f64 = 1024.0;
    const MIB: f64 = 1024.0 * 1024.0;
    const GIB: f64 = 1024.0 * 1024.0 * 1024.0;
    let b = bytes as f64;
    if b >= GIB {
        let gb = b / GIB;
        format!("{gb:.1} GB").replace('.', ",")
    } else if b >= MIB {
        let mb = (b / MIB).round() as u64;
        format!("{mb} MB")
    } else if b >= KIB {
        let kb = (b / KIB).round() as u64;
        format!("{kb} KB")
    } else {
        format!("{bytes} B")
    }
}

/// Quota bar & percentage display perspective across the quota strip and popovers.
/// Note: session context rings (`bağlam %64 kalan`) remain remaining-based by design.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Hash)]
pub enum QuotaDisplayMode {
    /// Default: show used percentage (`%42 kullanıldı`) and fill bar proportionally to usage.
    #[default]
    Used,
    /// Optional: show remaining percentage (`%58 kalan`) and fill bar proportionally to remaining quota.
    Remaining,
}

impl QuotaDisplayMode {
    #[inline]
    pub const fn used_pct(remaining_pct: u8) -> u8 {
        100u8.saturating_sub(if remaining_pct > 100 { 100 } else { remaining_pct })
    }

    #[inline]
    pub const fn display_pct(self, remaining_pct: u8) -> u8 {
        let clamped = if remaining_pct > 100 { 100 } else { remaining_pct };
        match self {
            Self::Used => 100u8.saturating_sub(clamped),
            Self::Remaining => clamped,
        }
    }

    /// Format percentage label in natural Turkish (`"doldu"`, `"%42 kullanıldı"`, `"%58 kalan"`, or compact `"%42"`).
    pub fn format_pct_label(self, remaining_pct: u8, verbose: bool) -> String {
        let used = Self::used_pct(remaining_pct);
        if used >= 100 {
            return "doldu".to_owned();
        }
        let val = self.display_pct(remaining_pct);
        if verbose {
            match self {
                Self::Used => format!("%{val} kullanıldı"),
                Self::Remaining => format!("%{val} kalan"),
            }
        } else {
            format!("%{val}")
        }
    }
}

/// Quota state for one provider slot in the bottom quota strip.
#[derive(Debug, Clone)]
pub enum QuotaProviderState {
    /// Quota not fetched or unavailable — renders a calm provider-specific empty hint.
    Unknown { provider: Provider },
    /// Provider refresh failed — renders a quiet, privacy-safe static Turkish reason (no raw stderr).
    Error { provider: Provider, reason: String },
    /// Available quota bars/info for this provider.
    Data(QuotaProviderData),
}

impl QuotaProviderState {
    pub const fn unknown(provider: Provider) -> Self {
        Self::Unknown { provider }
    }

    pub fn error(provider: Provider, reason: impl Into<String>) -> Self {
        Self::Error {
            provider,
            reason: reason.into(),
        }
    }

    /// Standard 3-provider unknown state (`Claude`, `Codex`, `agy`).
    pub fn all_unknown() -> Vec<Self> {
        vec![
            Self::unknown(Provider::Claude),
            Self::unknown(Provider::Codex),
            Self::unknown(Provider::Agy),
        ]
    }

    pub const fn provider(&self) -> Provider {
        match self {
            QuotaProviderState::Unknown { provider } => *provider,
            QuotaProviderState::Error { provider, .. } => *provider,
            QuotaProviderState::Data(data) => data.provider,
        }
    }
}

/// Semantic tone for the main-area warning/status banner above the terminal.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BannerTone {
    /// Pale yellow (`#252219` / `#BFAE84`) — RAM warnings and recommendations.
    #[default]
    Warning,
    /// Soft rose (`#231C1E` / `#D49393`) — process or configuration errors.
    Error,
    /// Calm mint (`#1A2A29` / `#79BDB1`) — neutral status/tips.
    Info,
}

/// Generic banner rendered between the session header and terminal content (used for RAM warnings in 4c).
#[derive(Debug, Clone)]
pub struct Banner {
    pub tone: BannerTone,
    /// Icon stem from `assets/icons` (e.g. `"ram"`, `"alert"`, `"info"`).
    pub icon: String,
    pub message: String,
    pub primary_btn: Option<String>,
    pub secondary_btn: Option<String>,
    pub right_tag: Option<String>,
}

impl From<RamWarningData> for Banner {
    fn from(r: RamWarningData) -> Self {
        Self {
            tone: BannerTone::Warning,
            icon: "ram".into(),
            message: r.message,
            primary_btn: Some(r.primary_btn),
            secondary_btn: Some(r.secondary_btn),
            right_tag: Some(r.session_tag),
        }
    }
}

/// Tone for a transient bottom-right toast notification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ToastTone {
    #[default]
    Info,
    Success,
    Warning,
    Error,
}

/// Bottom-right transient notification card.
#[derive(Debug, Clone)]
pub struct Toast {
    pub title: String,
    pub body: Option<String>,
    pub tone: ToastTone,
}

/// Live filesystem validation status of the working folder field inside the "Yeni oturum" picker.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum FolderValidation {
    /// Not evaluated yet (neutral styling).
    #[default]
    Neutral,
    /// Directory exists and is ready to launch.
    Valid,
    /// Path is empty, malformed, points to a file, or directory does not exist.
    Invalid,
}

/// Keyboard focus target inside the floating "Yeni oturum" picker panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum PickerFocus {
    #[default]
    Agent,
    Folder,
    Browse,
    Recent(usize),
    Start,
    Cancel,
}

/// Floating "Yeni oturum" picker panel state (`Ctrl+T` or sidebar `+ Yeni oturum`).
#[derive(Debug, Clone, Default)]
pub struct Picker {
    pub open: bool,
    pub agent: AgentKind,
    pub folder_text: String,
    /// Up to 5 recently used folder paths.
    pub recent: Vec<String>,
    pub focus: PickerFocus,
    /// Live validation status for `folder_text` (`Valid`, `Invalid`, or `Neutral`).
    pub folder_validation: FolderValidation,
    /// Optional concise Turkish status label shown when `folder_validation == Invalid`.
    pub folder_hint: Option<String>,
    /// True while the native OS folder dialog is open (prevents double-open & shows calm busy state).
    pub browse_open: bool,
}

/// Floating context menu opened on a sidebar session row (right-click or `⋯` button).
#[derive(Debug, Clone)]
pub struct ContextMenu {
    pub session_id: SessionId,
    /// Logical `(x, y)` anchor coordinates (clamped inside window bounds at draw/hit-test time).
    pub anchor: (f32, f32),
    /// Optional highlighted/keyboard-focused item (`0` = Sekmede aç, `1` = Yeniden başlat, `2` = Oturumu bitir…).
    pub focused_item: Option<usize>,
}

/// Semantic tone for the session header MCP status pill.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpBadgeTone {
    #[default]
    Neutral,
    Active,
    Starting,
    Warning,
}

/// Verified status badge shown in the Claude session header (`MCP`, `MCP · 2/2 aktif`, `1/2 başlatılıyor…`, `1/2 çalışmıyor`).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct McpBadgeState {
    pub label: String,
    pub tone: McpBadgeTone,
}

/// Modal confirmation dialog (e.g., confirming "Oturumu bitir" or MCP session restart).
#[derive(Debug, Clone)]
pub struct Confirm {
    pub title: String,
    pub body: String,
    pub ok: String,
    pub cancel: String,
    /// `true` for destructive actions (terminate session / quit app); `false` for calm restart/apply confirms.
    pub destructive: bool,
}

/// Compact 8-item settings panel opened via the bottom-left Settings button.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SettingsPanelData {
    pub view_mode: ViewMode,
    pub color_theme: ColorTheme,
    pub ram_threshold_label: String,
    pub can_decrease_ram: bool,
    pub can_increase_ram: bool,
    pub restore_sessions: bool,
    pub font_scale_pct: u16,
    pub can_decrease_font: bool,
    pub can_increase_font: bool,
    pub claude_status_enabled: bool,
    pub claude_probe_without_message: bool,
    pub agy_auto_refresh: bool,
    pub quota_display_mode: QuotaDisplayMode,
    pub ministur_mascots: bool,
    pub scroll_speed_label: String,
    pub can_decrease_scroll_speed: bool,
    pub can_increase_scroll_speed: bool,
    /// Whether the Claude / Codex / agy CLIs were found (drives the `Kur` / `Giriş` buttons).
    pub tools_installed: [bool; 3],
    /// Play a short sound when an agent session finishes its work.
    pub finish_sound: bool,
    /// Remote management from a paired phone is switched on.
    pub remote_enabled: bool,
    /// One-line status of the phone link, shown in the `Telefon` row.
    pub remote_status: String,
    /// Label of the row's action button (`Eşleştir`, `Kaldır`, ...); empty hides the button.
    pub remote_action: String,
}

/// What the remote-management pop-up shows.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum RemoteStage {
    /// Feature switched off.
    Off,
    /// On, no phone paired, no code yet.
    Ready,
    /// A one-time pairing code is on screen.
    Code(String),
    /// A phone entered the code and waits for approval on this computer.
    Approval(String),
    Paired { name: String, online: bool },
    /// Something is wrong (for example the stored pairing could not be read).
    Problem(String),
}

/// Data of the remote-management pop-up (`Features` entry).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RemotePanelData {
    pub stage: RemoteStage,
    /// One-line state of the paired phone.
    pub status: String,
    /// How the link to the phone works right now (Phoneix state).
    pub link_note: String,
    /// Label of the main button; empty hides it.
    pub action: String,
    /// Shows the QR code of the phone app download instead of the pairing steps.
    pub app_qr: bool,
}

/// One entry of the sidebar `Features` list (a feature the user can switch on, with its state).
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct FeatureEntry {
    /// Icon stem (`phone`); empty draws none.
    pub icon: String,
    pub label: String,
    /// Short state shown on the right (`Kapalı`, `Bağlı`, ...).
    pub status: String,
    /// Highlights the status (feature is on and working).
    pub active: bool,
}

/// Complete live UI state needed to render the Miny main window and compute hit regions.
#[derive(Debug, Clone)]
pub struct UiState {
    /// Entries of the sidebar `Features` list; empty shows `Henüz bir şey yok`.
    pub features: Vec<FeatureEntry>,
    /// Open remote-management pop-up.
    pub remote_panel: Option<RemotePanelData>,
    /// Tab of the open shared room.
    pub room_tab: Option<crate::room::RoomTab>,
    /// Open pop-up of the shared room.
    pub room_dialog: Option<crate::room::RoomDialog>,
    /// Open menu of a seat in the shared room.
    pub room_menu: Option<crate::room::RoomMenu>,
    /// Animated hover amount for minimize, maximize, and close controls.
    pub window_button_hover: [f32; 3],
    pub window_button_pressed: [bool; 3],
    /// Sessions shown in the sidebar (already filtered by caller when `search_text` is non-empty).
    pub sessions: Vec<SessionEntry>,
    /// Ordered open tabs referencing session IDs in `sessions`.
    pub open_tabs: Vec<SessionId>,
    /// Currently active/focused session ID.
    pub active_session: Option<SessionId>,
    /// Current search box text (rendering shows text and caret; list filtering is done by caller).
    pub search_text: String,
    /// Whether the search box has keyboard focus (renders focus outline and caret).
    pub search_focused: bool,
    /// Total process-tree RAM in bytes (sidebar bottom-left `"ADE toplam"`).
    pub total_ram_bytes: Option<u64>,
    /// App-only RAM in bytes (sidebar bottom-left `"yalnız app"`).
    pub app_ram_bytes: Option<u64>,
    /// Active view mode (`Code` / `Ministur`) shown in the session header switch.
    pub view_mode: ViewMode,
    /// Active application color theme (`Nane`, `Mavi`, `Pembe`, `Kirmizi`, `Siyah`, `Beyaz`).
    pub color_theme: ColorTheme,
    /// Center area content (`ExternalTerminal`, static `CodeTerminal`, or `Ministur`).
    pub content: MainContent,
    /// Quota strip state for the 3 providers (`Unknown` = quiet gray `"veri yok"`).
    pub quota: Vec<QuotaProviderState>,
    /// Optional floating agy multi-group quota popover opened from the quota strip chip.
    pub agy_popover: Option<Vec<AgyPopoverGroup>>,
    /// Optional floating Claude dual-window (5h + weekly) detail popover opened from Claude's chip.
    pub claude_popover: Option<Vec<AgyPopoverGroup>>,
    /// Floating Codex quota popover (5-hour + weekly windows), anchored to the Codex chip.
    pub codex_popover: Option<Vec<AgyPopoverGroup>>,
    /// Optional warning/status banner above the terminal (RAM warning in Phase 4c).
    pub banner: Option<Banner>,
    /// Optional bottom-right toast notification.
    pub toast: Option<Toast>,
    /// Floating "Yeni oturum" picker panel state.
    pub picker: Picker,
    /// Optional floating session-row context menu.
    pub context_menu: Option<ContextMenu>,
    /// Optional modal confirmation dialog.
    pub confirm: Option<Confirm>,
    /// Optional per-session MCP panel overlay.
    pub mcp_panel: Option<McpPanelData>,
    /// Optional compact 6-item settings panel overlay.
    pub settings_panel: Option<SettingsPanelData>,
    /// Optional bottom-right GPU prompt overlay.
    pub gpu_prompt: Option<GpuPromptData>,
    /// Optional explicit header metadata override (when `None`, derived from `active_session`).
    pub header_override: Option<SessionHeaderData>,
    /// Per-session RAM threshold in bytes controlling the sidebar yellow `RAM` badge.
    pub ram_warning_threshold_bytes: u64,
    /// When `Some(n)`, shows a subtle `"MCP"` / `"MCP · n"` trigger pill in the session header
    /// (used for Claude sessions only).
    pub active_mcp_count: Option<usize>,
    /// Rich verified MCP badge state (`MCP · 2/2 aktif`, `1/2 başlatılıyor…`, `1/2 çalışmıyor`).
    /// Takes precedence over `active_mcp_count` when `Some`.
    pub active_mcp_badge: Option<McpBadgeState>,
    /// True while a quota refresh (e.g. `agy usage --json`) is in flight.
    pub quota_refreshing: bool,
    /// True while the short-lived hidden Claude `/usage` probe is running without sending a message.
    pub claude_quota_probing: bool,
    /// Display mode for quota strip & popovers (default: `QuotaDisplayMode::Used`).
    pub quota_display_mode: QuotaDisplayMode,
    /// True while the user is dragging a file/folder over the Miny window.
    pub drop_hover: bool,
    /// Non-zero when the active Code-view terminal is scrolled up into scrollback history;
    /// renders the floating `"En alta dön ↓"` return pill.
    pub terminal_scroll_offset: usize,
    /// Scrollback history line count above the visible viewport (for Code scrollbar geometry).
    pub terminal_scroll_history: usize,
    /// Visible screen line count in Code view (for Code scrollbar thumb proportion).
    pub terminal_scroll_visible: usize,
    /// True while the user is actively dragging the Code or Ministür scrollbar thumb.
    pub scrollbar_dragging: bool,
    /// Animated physical motion snapshot (settled identity values by default).
    pub motion: UiMotionState,
}

impl Default for UiState {
    fn default() -> Self {
        Self {
            window_button_hover: [0.0; 3],
            window_button_pressed: [false; 3],
            sessions: Vec::new(),
            open_tabs: Vec::new(),
            active_session: None,
            search_text: String::new(),
            search_focused: false,
            total_ram_bytes: None,
            app_ram_bytes: None,
            view_mode: ViewMode::Code,
            color_theme: ColorTheme::Nane,
            content: MainContent::ExternalTerminal { input_bar: None },
            quota: QuotaProviderState::all_unknown(),
            agy_popover: None,
            claude_popover: None,
            codex_popover: None,
            banner: None,
            toast: None,
            picker: Picker::default(),
            context_menu: None,
            confirm: None,
            mcp_panel: None,
            settings_panel: None,
            features: Vec::new(),
            remote_panel: None,
            room_tab: None,
            room_dialog: None,
            room_menu: None,
            gpu_prompt: None,
            header_override: None,
            ram_warning_threshold_bytes: RAM_HIGH_THRESHOLD_BYTES,
            active_mcp_count: None,
            active_mcp_badge: None,
            quota_refreshing: false,
            claude_quota_probing: false,
            quota_display_mode: QuotaDisplayMode::Used,
            drop_hover: false,
            terminal_scroll_offset: 0,
            terminal_scroll_history: 0,
            terminal_scroll_visible: 0,
            scrollbar_dragging: false,
            motion: UiMotionState::default(),
        }
    }
}

impl UiState {
    /// Look up a session by ID.
    pub fn session_by_id(&self, id: &str) -> Option<&SessionEntry> {
        self.sessions.iter().find(|s| s.id == id)
    }

    /// Return the active session entry if `active_session` matches a session in `sessions`.
    pub fn active_entry(&self) -> Option<&SessionEntry> {
        let id = self.active_session.as_deref()?;
        self.session_by_id(id)
    }

    /// Whether the active session is finished/errored/not-found and needs the bottom restart bar.
    pub fn active_shows_exit_bar(&self) -> bool {
        self.active_entry()
            .is_some_and(|entry| entry.status.shows_exit_bar())
    }

    /// Derive the `SessionHeaderData` for the active session (or fall back to `header_override`).
    pub fn resolved_header(&self) -> SessionHeaderData {
        if let Some(ov) = &self.header_override {
            return ov.clone();
        }
        if let Some(s) = self.active_entry() {
            // The full path already contains the folder name, so show it alone (no "name · path").
            let meta = match &s.folder_path {
                Some(path) if !path.is_empty() => path.clone(),
                _ => s.project.clone(),
            };
            // The title is already visible on the open tab and in the sidebar row: show it in the
            // header only for sessions without an open tab.
            let title = if self.open_tabs.iter().any(|id| id == &s.id) {
                String::new()
            } else {
                s.title.clone()
            };
            let ram = s
                .ram_bytes
                .map(format_ram_bytes)
                .unwrap_or_else(|| "—".into());
            SessionHeaderData {
                title,
                meta,
                context_pct: s.context_pct(),
                ram,
                view_mode: self.view_mode,
            }
        } else {
            SessionHeaderData {
                title: "Açık oturum yok".into(),
                meta: "Soldan bir oturum seç ya da yenisini başlat".into(),
                context_pct: None,
                ram: String::new(),
                view_mode: self.view_mode,
            }
        }
    }

    /// Convert a Phase 3 [`LegacyUiState`] into the Phase 4 live [`UiState`].
    pub fn from_legacy(legacy: LegacyUiState) -> Self {
        let mut sessions = Vec::new();
        let mut active_session = None;
        for group in legacy.sidebar.groups {
            for (idx, item) in group.sessions.into_iter().enumerate() {
                let id = format!("{}#{}", group.name, idx);
                let status = if item.closed {
                    SessionStatus::ClosedTab
                } else if item.corner_badge == CornerBadge::Error {
                    SessionStatus::Error(1)
                } else if item.corner_badge == CornerBadge::Approval {
                    SessionStatus::WaitingApproval
                } else if item.running {
                    SessionStatus::Running
                } else if item.corner_badge == CornerBadge::Unread {
                    SessionStatus::Finished
                } else {
                    SessionStatus::Idle
                };
                if item.focused {
                    active_session = Some(id.clone());
                }
                let (context_remaining, context_stale) = match item.context {
                    ContextRing::Known {
                        remaining_pct,
                        stale,
                    } => (Some(f32::from(remaining_pct) / 100.0), stale),
                    ContextRing::Unknown => (None, false),
                };
                sessions.push(SessionEntry {
                    id,
                    agent: AgentKind::from_provider(item.provider),
                    title: item.title,
                    project: group.name.clone(),
                    folder_path: None,
                    status,
                    ram_bytes: if item.ram_high {
                        Some(2_040_109_465)
                    } else {
                        None
                    },
                    context_remaining,
                    context_stale,
                    branch_count: item.branch_count.unwrap_or(0),
                    branch_expanded: item.branch_expanded,
                    unread: item.corner_badge == CornerBadge::Unread,
                    elapsed: None,
                    subtitle_override: Some(item.sub),
                    children: item.children,
                });
            }
        }
        let open_tabs: Vec<SessionId> = legacy
            .tabs
            .iter()
            .filter_map(|tab| {
                sessions
                    .iter()
                    .find(|s| s.title == tab.title)
                    .map(|s| s.id.clone())
            })
            .collect();
        let view_mode = legacy.header.view_mode;
        Self {
            window_button_hover: [0.0; 3],
            window_button_pressed: [false; 3],
            sessions,
            open_tabs,
            active_session,
            search_text: String::new(),
            search_focused: false,
            total_ram_bytes: None,
            app_ram_bytes: None,
            view_mode,
            color_theme: ColorTheme::Nane,
            content: legacy.content,
            quota: legacy
                .quota
                .into_iter()
                .map(QuotaProviderState::Data)
                .collect(),
            agy_popover: None,
            claude_popover: None,
            codex_popover: None,
            banner: legacy.ram_banner.map(Banner::from),
            toast: None,
            picker: Picker::default(),
            context_menu: None,
            confirm: None,
            mcp_panel: legacy.mcp_panel,
            settings_panel: None,
            features: Vec::new(),
            remote_panel: None,
            room_tab: None,
            room_dialog: None,
            room_menu: None,
            gpu_prompt: legacy.gpu_prompt,
            header_override: Some(legacy.header),
            ram_warning_threshold_bytes: RAM_HIGH_THRESHOLD_BYTES,
            active_mcp_count: None,
            active_mcp_badge: None,
            quota_refreshing: false,
            claude_quota_probing: false,
            quota_display_mode: QuotaDisplayMode::Used,
            drop_hover: false,
            terminal_scroll_offset: 0,
            terminal_scroll_history: 0,
            terminal_scroll_visible: 0,
            scrollbar_dragging: false,
            motion: UiMotionState::default(),
        }
    }
}

/// Phase 3 compatibility wrapper preserving the previous `UiState` field layout.
#[derive(Debug, Clone)]
pub struct LegacyUiState {
    pub sidebar: SidebarData,
    pub tabs: Vec<TabItem>,
    pub header: SessionHeaderData,
    pub ram_banner: Option<RamWarningData>,
    pub content: MainContent,
    pub quota: Vec<QuotaProviderData>,
    pub mcp_panel: Option<McpPanelData>,
    pub gpu_prompt: Option<GpuPromptData>,
}
