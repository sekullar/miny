use crate::theme::Theme;

/// Supported AI providers for the first release.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum Provider {
    Claude,
    Codex,
    Agy,
}

impl Provider {
    pub const fn icon_name(self) -> &'static str {
        match self {
            Provider::Claude => "claude",
            Provider::Codex => "codex",
            Provider::Agy => "agy",
        }
    }

    pub const fn display_name(self) -> &'static str {
        match self {
            Provider::Claude => "Claude",
            Provider::Codex => "Codex",
            Provider::Agy => "agy",
        }
    }

    pub const fn row_icon_size(self) -> f32 {
        match self {
            Provider::Claude | Provider::Codex => 14.0,
            Provider::Agy => 15.0,
        }
    }

    pub const fn child_icon_size(self) -> f32 {
        match self {
            Provider::Claude | Provider::Codex => 12.0,
            Provider::Agy => 13.0,
        }
    }

    pub const fn quota_icon_size(self) -> f32 {
        match self {
            Provider::Claude | Provider::Codex => 13.0,
            Provider::Agy => 14.0,
        }
    }
}

/// View mode switch in the session header (same palette, different center layout).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub enum ViewMode {
    Code,
    Ministur,
}

/// Context remaining ring data.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ContextRing {
    Known { remaining_pct: u8, stale: bool },
    Unknown,
}

/// Top-right status badge priority: Error > Approval > Unread.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum CornerBadge {
    None,
    Unread,
    Approval,
    Error,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SubtextTone {
    Normal,
    Closed,
    Returned,
    Error,
}

#[derive(Debug, Clone)]
pub struct SessionItem {
    pub title: String,
    pub sub: String,
    pub provider: Provider,
    pub context: ContextRing,
    pub focused: bool,
    pub closed: bool,
    pub running: bool,
    pub corner_badge: CornerBadge,
    pub ram_high: bool,
    pub branch_count: Option<u8>,
    pub branch_expanded: Option<bool>,
    pub sub_tone: SubtextTone,
    pub children: Vec<ChildSessionItem>,
}

#[derive(Debug, Clone)]
pub struct ChildSessionItem {
    pub title: String,
    pub sub: String,
    pub provider: Provider,
    pub context: ContextRing,
    pub running: bool,
    pub error: bool,
    pub sub_tone: SubtextTone,
}

#[derive(Debug, Clone)]
pub struct ProjectGroup {
    pub name: String,
    pub sessions: Vec<SessionItem>,
}

#[derive(Debug, Clone)]
pub struct SidebarData {
    pub attention_approval: String,
    pub attention_unread: String,
    pub sessions_summary: String,
    pub groups: Vec<ProjectGroup>,
    pub total_ram: String,
}

#[derive(Debug, Clone)]
pub struct TabItem {
    pub title: String,
    pub provider: Provider,
    pub focused: bool,
    pub branch_count: Option<u8>,
}

#[derive(Debug, Clone)]
pub struct SessionHeaderData {
    pub title: String,
    pub meta: String,
    pub context_pct: Option<u8>,
    pub ram: String,
    pub view_mode: ViewMode,
}

/// One quota progress bar line (remaining percentage, or `None` when data is unavailable).
#[derive(Debug, Clone)]
pub struct QuotaBarData {
    pub label: String,
    pub remaining_pct: Option<u8>,
    pub reset_text: String,
    pub stale: bool,
}

#[derive(Debug, Clone)]
pub struct QuotaChipData {
    pub label: String,
    pub pct_text: String,
    pub open: bool,
}

#[derive(Debug, Clone)]
pub struct QuotaProviderData {
    pub tag: Option<String>,
    pub provider: Provider,
    pub sub_group: Option<String>,
    pub bars: Vec<QuotaBarData>,
    pub note: Option<String>,
    pub note_stale: bool,
    pub info_text: Option<String>,
    pub chip: Option<QuotaChipData>,
}

#[derive(Debug, Clone)]
pub struct AgyPopoverGroup {
    pub name: String,
    pub hint: String,
    pub active: bool,
    pub bars: Vec<QuotaBarData>,
}

#[derive(Debug, Clone)]
pub struct QuotaScenario {
    pub label: String,
    pub desc: String,
    pub providers: Vec<QuotaProviderData>,
    pub popover_groups: Option<Vec<AgyPopoverGroup>>,
}

#[derive(Debug, Clone)]
pub struct RamWarningData {
    pub message: String,
    pub primary_btn: String,
    pub secondary_btn: String,
    pub session_tag: String,
}

#[derive(Debug, Clone)]
pub struct GpuPromptData {
    pub title: String,
    pub note: String,
    pub accept_btn: String,
    pub decline_btn: String,
    pub never_btn: String,
}

/// Per-server runtime status displayed inside the MCP selection panel.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum McpServerStatus {
    /// Not enabled for this session.
    #[default]
    NotSelected,
    /// Enabled in the panel (or changed), pending confirmation & session restart.
    PendingApply,
    /// Session recently restarted (~first 20s); waiting for matching child process.
    Starting,
    /// Verified active via ToolHelp32 descendant process image match.
    Active,
    /// Selected & grace window elapsed, but no matching child process was found.
    NotRunning,
    /// Remote HTTP/SSE MCP server (no local stdio child process to probe).
    Remote,
}

impl McpServerStatus {
    pub const fn label_tr(self) -> Option<&'static str> {
        match self {
            McpServerStatus::NotSelected => None,
            McpServerStatus::PendingApply => Some("uygulanmadı"),
            McpServerStatus::Starting => Some("başlatılıyor…"),
            McpServerStatus::Active => Some("aktif"),
            McpServerStatus::NotRunning => Some("çalışmıyor"),
            McpServerStatus::Remote => Some("uzak"),
        }
    }
}

#[derive(Debug, Clone)]
pub struct McpServerOption {
    pub name: String,
    pub detail: String,
    pub ram_mb: u32,
    pub enabled: bool,
    pub status: McpServerStatus,
}

#[derive(Debug, Clone)]
pub struct McpPanelData {
    pub title: String,
    pub session_name: String,
    pub subtitle: String,
    pub servers: Vec<McpServerOption>,
    pub save_btn: String,
    pub cancel_btn: String,
}

/// Styled span inside a Code terminal row or Ministür paragraph.
#[derive(Debug, Clone)]
pub struct StyledSpan {
    pub text: String,
    pub kind: SpanKind,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SpanKind {
    Normal,
    Heading,
    /// Markdown `**bold**` emphasis.
    Bold,
    Muted,
    Dim,
    Mint,
    Amber,
    Rose,
    DiffAdd,
    DiffDel,
    InlineCode,
    InlineCodeAmber,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TermLineBg {
    None,
    DiffAdd,
    DiffDel,
}

#[derive(Debug, Clone)]
pub struct TerminalRowSpec {
    pub spans: Vec<StyledSpan>,
    pub bg: TermLineBg,
    pub indent_cols: usize,
    pub gap_after_rows: usize,
}

#[derive(Debug, Clone)]
pub struct CodeTerminalData {
    pub user_prompt: String,
    pub rows: Vec<TerminalRowSpec>,
    pub cursor_row_from_bottom: Option<usize>,
    pub cursor_col: usize,
    pub input_placeholder: String,
    pub model_label: String,
    pub permission_label: String,
    pub mode_hint: String,
    pub right_hint: String,
}

#[derive(Debug, Clone)]
pub enum MinisturBlock {
    UserBubble(String),
    /// Markdown table: header cells and body rows (plain text cells).
    Table {
        header: Vec<String>,
        rows: Vec<Vec<String>>,
    },
    Thinking(String),
    ToolGroup(Vec<MinisturToolRow>),
    Paragraph(Vec<StyledSpan>),
    CodeBlock {
        language: Option<String>,
        lines: Vec<String>,
    },
    EditWithDiff {
        file: String,
        added: u32,
        removed: u32,
        lines: Vec<(TermLineBg, String)>,
        more_label: String,
    },
    DelegationSent {
        target: Provider,
        verb: String,
        task: String,
        scope: Option<String>,
        status: DelegationBlockStatus,
    },
    DelegationReturned {
        title: String,
        summary: String,
        action: String,
    },
    DelegationError {
        title: String,
        summary: String,
        action: String,
    },
    /// A numbered menu the agent waits on (question, plan or permission prompt): one button per
    /// option; the app presses the matching digit.
    ChoiceCard {
        header: String,
        question: String,
        options: Vec<ChoiceCardOption>,
    },
    ApprovalCard {
        command: String,
        description: String,
        allow_btn: String,
        always_btn: String,
        deny_btn: String,
    },
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ChoiceCardOption {
    pub label: String,
    pub description: String,
    /// Free-text option ("Type something else").
    pub other: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ToolIconKind {
    FileRead,
    Search,
    Edit,
}

#[derive(Debug, Clone)]
pub struct MinisturToolRow {
    pub id: usize,
    pub icon: ToolIconKind,
    pub verb: String,
    pub target: String,
    pub summary: String,
    pub detail: Option<String>,
    pub expanded: bool,
}

#[derive(Debug, Clone)]
pub enum DelegationBlockStatus {
    Running(String),
    Finished(String),
}

/// Calm structured welcome metadata shown in Ministür before any conversation message arrives.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinisturEmptyState {
    pub agent: crate::state::AgentKind,
    pub agent_label: String,
    pub model: Option<String>,
    pub folder: Option<String>,
}

/// Attached local image/file chip displayed inside the Ministür composer.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct MinisturAttachment {
    pub label: String,
    pub path: String,
    pub dims_label: String,
    pub is_image: bool,
}

#[derive(Debug, Clone)]
pub struct MinisturData {
    /// Text zoom of the conversation (`1.0` = normal). The stream is laid out as if the column
    /// were `1/zoom` as wide and then drawn scaled, so every block stays proportional.
    pub zoom: f32,
    /// Model and reasoning effort shown next to the send button (e.g. `Opus 4.6 · high`).
    pub model_label: Option<String>,
    /// Quiet single-line session header strip (e.g. `Claude Code v2.1 · Opus · Max · C:\projeler`).
    pub session_meta: Option<String>,
    /// Quiet compact notices extracted from TUI chrome (e.g. quota limit, update, mode/agent count).
    pub notices: Vec<String>,
    /// Structured calm welcome screen metadata when no conversation messages exist yet.
    pub empty_state: Option<MinisturEmptyState>,
    pub blocks: Vec<MinisturBlock>,
    pub placeholder: String,
    pub composer_text: Option<String>,
    /// UTF-8 byte offset of the caret inside `composer_text` (`None` = end of text).
    pub composer_cursor: Option<usize>,
    /// UTF-8 byte range `[start, end)` of the selected text inside `composer_text`.
    pub composer_selection: Option<(usize, usize)>,
    /// Attached local images/files staged inside the Ministür composer (with remove button).
    pub attachments: Vec<MinisturAttachment>,
    pub chips: Vec<(String, bool)>,
    /// One-click replies ("Devam et", "Evet"...) shown in the composer bar when the agent waits for the user.
    pub quick_replies: Vec<String>,
    /// The only quick reply takes back a message that still waits for the agent.
    pub cancel_queued: bool,
    pub send_label: String,
    /// Vertical scroll offset upward from the default position (0.0 = default).
    pub scroll_offset: f32,
    /// Optional mascot companion rendered in the bottom-right of Ministür when enabled in Settings.
    pub mascot_agent: Option<crate::state::AgentKind>,
    pub mascot_mood: crate::mascots::MascotMood,
}

pub(super) fn sp(text: &str, kind: SpanKind) -> StyledSpan {
    StyledSpan {
        text: text.into(),
        kind,
    }
}

/// Resolve a `SpanKind` into a concrete foreground color from `Theme`.
pub fn span_color(theme: &Theme, kind: SpanKind) -> ade_core::Rgba {
    let c = &theme.colors;
    match kind {
        SpanKind::Normal => c.text_govde,
        SpanKind::Heading | SpanKind::Bold | SpanKind::InlineCode => c.text_baslik,
        SpanKind::Muted => c.text_soluk,
        SpanKind::Dim => c.text_en_soluk,
        SpanKind::Mint => c.accent_nane,
        SpanKind::Amber | SpanKind::InlineCodeAmber => c.warn_kehribar,
        SpanKind::Rose | SpanKind::DiffDel => c.err_gul,
        SpanKind::DiffAdd => c.diff_ekle,
    }
}
