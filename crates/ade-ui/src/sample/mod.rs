//! UI state types and checkpoint4 / Phase 4a sample datasets, split by domain.

pub mod live;
pub mod ministur;
pub mod overlays;
pub mod quota;
pub mod sidebar;
pub mod terminal;
pub mod types;

pub use live::{
    open_tabs_default, sessions_default_code, ui_state_agy_popover, ui_state_code,
    ui_state_confirm_dialog, ui_state_context_menu, ui_state_delegation_gpu_mcp, ui_state_ministur,
    ui_state_picker_open, ui_state_quota_unknown, ui_state_ram_warning,
    ui_state_status_error_exited,
};
pub use ministur::{ministur_delegation_showcase, ministur_main};
pub use overlays::{gpu_prompt_notification, mcp_session_panel, ram_warning_banner};
pub use quota::{quota_all_scenarios, quota_bar, quota_default_code, quota_default_ministur};
pub use sidebar::{
    header_code, header_ministur, header_ram_warning, sidebar_code, sidebar_delegation_showcase,
    sidebar_ministur, sidebar_ram_warning, tabs_default,
};
pub use terminal::{code_terminal_main, code_terminal_ram_session};
pub use types::{
    AgyPopoverGroup, ChildSessionItem, CodeTerminalData, ContextRing, CornerBadge,
    DelegationBlockStatus, GpuPromptData, McpPanelData, McpServerOption, McpServerStatus,
    ChoiceCardOption, MinisturAttachment, MinisturBlock, MinisturData, MinisturEmptyState, MinisturToolRow,
    ProjectGroup, Provider, QuotaBarData,
    QuotaChipData, QuotaProviderData, QuotaScenario, RamWarningData, SessionHeaderData,
    SessionItem, SidebarData, SpanKind, StyledSpan, SubtextTone, TabItem, TermLineBg,
    TerminalRowSpec, ToolIconKind, ViewMode, span_color,
};
