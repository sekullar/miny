//! Hit-testing regions (`hit_regions` + `HitMap` + `HitTarget`) for live `ade-app` interaction.
//!
//! All coordinates are logical pixels (`f32`), matching `WindowLayout` and `ade_core::DisplayList`.

use ade_core::{CpuPainter, Rect};

use crate::banner::banner_button_rects;
use crate::dialogs::{
    compute_confirm_layout, compute_context_menu_layout, compute_exit_bar_layout,
    compute_picker_layout, compute_settings_panel_layout, compute_toast_layout,
};
use crate::layout::{ApproxMeasure, TextMeasure, WindowLayout};
use crate::ministur::{compute_ministur_hit_rects, quick_target};
use crate::overlays::compute_mcp_panel_layout;
use crate::quota::{
    compute_agy_popover_rect, compute_quota_chip_rects, compute_quota_provider_rects,
};
use crate::render::MainContent;
use crate::sample::ViewMode;
use crate::scrollbar::{
    ScrollMetrics, compute_scroll_bottom_pill_rect, compute_scrollbar_geometry,
};
use crate::sidebar::compute_sidebar_layout;
use crate::state::{QuotaDisplayMode, SessionId, UiState};
use crate::tabs::{
    compute_session_header_mcp_button, compute_session_header_toggle, compute_tab_bar_layout,
};
use crate::theme::ColorTheme;

/// Interactive hit target resolved by [`HitMap::at`].
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum HitTarget {
    WelcomeStart,
    WelcomeResume(usize),
    WelcomeAgent(usize),
    /// Tab body at index `i` in `UiState::open_tabs`.
    Tab(usize),
    /// Tab close (`×`) button at index `i` in `UiState::open_tabs`.
    TabClose(usize),
    /// Tab-bar `+` button to open a new session/tab.
    NewTab,
    /// Left sidebar `+ Yeni oturum` button.
    NewSession,
    /// Left sidebar `Features` list entry (by index).
    FeatureEntry(usize),
    /// Left sidebar search input box.
    SearchBox,
    /// Left sidebar session row for `SessionId`.
    SessionRow(SessionId),
    /// Left sidebar session row `⋯` menu trigger for `SessionId`.
    SessionRowMenu(SessionId),
    /// Left sidebar `"Dikkat isteyenler"` summary strip.
    AttentionStrip,
    /// Left sidebar bottom-right Settings button.
    Settings,
    /// Frameless window minimize (`–`) button.
    WindowMinimize,
    /// Frameless window maximize/restore (`▢`) button.
    WindowMaximize,
    /// Frameless window close (`✕`) button.
    WindowClose,
    /// Empty draggable area in the top tab/title bar.
    TitleDrag,
    /// Session header view mode switch (`ViewMode::Code` or `ViewMode::Ministur`).
    ThemeToggle(ViewMode),
    /// Session header per-session `"MCP"` pill button (Claude sessions only).
    McpButton,
    /// Per-session MCP panel container (prevents outside-click dismissal).
    McpPanel,
    /// Toggle checkbox for server row `i` in the per-session MCP panel.
    McpServerToggle(usize),
    /// `"Kaydet ve devam et"` button in the per-session MCP panel.
    McpSave,
    /// `"Vazgeç"` button in the per-session MCP panel.
    McpCancel,
    /// Compact 6-item settings panel container (prevents outside-click dismissal).
    SettingsPanel,
    /// `"Kapat"` button in the settings panel.
    SettingsClose,
    /// Settings panel view mode button (`Code` / `Ministür`).
    SettingsViewMode(ViewMode),
    /// Settings panel color theme swatch/pill (`Nane`, `Mavi`, `Pembe`, `Kırmızı`, `Siyah`, `Beyaz`).
    SettingsColorTheme(ColorTheme),
    /// Settings panel RAM threshold step (`-1` decrease, `+1` increase).
    SettingsRamStep(i8),
    /// Settings panel `"Açılışta oturumları geri yükle"` toggle.
    SettingsToggleRestore,
    /// Settings panel `"Bitiş sesi"` toggle.
    SettingsToggleFinishSound,
    SettingsRemoteToggle,
    SettingsRemoteAction,
    /// Remote-management pop-up body (swallows clicks).
    RemotePanel,
    /// Remote-management pop-up close chip.
    RemoteClose,
    /// Remote pop-up chip: show / hide the phone app download QR code.
    RemoteGetApp,
    /// Settings panel terminal font scale step (`-1` decrease, `+1` increase).
    SettingsFontStep(i8),
    /// Settings panel `"Claude durum ve kota okuma"` toggle.
    SettingsToggleClaudeStatus,
    /// Settings panel `"Claude kotasını mesajsız oku"` toggle.
    SettingsToggleClaudeProbe,
    /// Settings panel `"Açılışta agy kota yenileme"` toggle.
    SettingsToggleAgyAutoRefresh,
    /// Settings panel `"Kota gösterimi"` segmented choice (`Kullanılan` / `Kalan`).
    SettingsQuotaDisplayMode(QuotaDisplayMode),
    /// Settings panel `"Maskotlar (Ministür)"` toggle.
    SettingsToggleMascots,
    /// Settings panel scroll speed multiplier step (`-1` slower, `+1` faster).
    SettingsScrollSpeedStep(i8),
    /// Settings panel agent tool button (`0` Claude, `1` Codex, `2` agy): install when missing, otherwise sign in.
    SettingsTool(u8),
    /// Ministür composer `"Gönder"` button.
    MinisturSend,
    /// Ministür expandable tool row toggle (indexed by `MinisturToolRow::id`).
    MinisturToolToggle(usize),
    /// Ministür approval card `"İzin ver"` button.
    MinisturApproveAllow,
    /// Ministür approval card `"Her zaman"` button.
    MinisturApproveAlways,
    /// Ministür approval card `"Reddet"` button.
    MinisturApproveDeny,
    /// Ministür composer model/effort label: opens the agent's model picker.
    MinisturModel,
    /// Ministür composer quick reply pill `idx` (sends its text at once).
    MinisturQuick(usize),
    /// Takes back the message that waits for the agent.
    MinisturCancelQueued,
    /// Ministür choice card option `idx` (0-based; the agent's menu number is `idx + 1`).
    MinisturChoice(usize),
    /// Roaming Ministür mascot sprite (click to pet / jump / wake from sleep).
    MinisturMascot,
    /// Remove button (`×`) on attached image/file chip `idx` in the Ministür composer.
    MinisturAttachmentRemove(usize),
    /// Quota strip provider slot at index `i` (`0 = Claude`, `1 = Codex`, `2 = agy`).
    QuotaProvider(usize),
    /// Secondary model-group chip inside quota provider slot `i` (e.g. agy `"Claude ve GPT"`).
    QuotaChip(usize),
    /// Floating agy multi-group quota popover panel above the quota strip.
    QuotaPopover,
    /// Optional warning/status banner primary action button.
    BannerPrimary,
    /// Optional warning/status banner secondary action button.
    BannerSecondary,
    /// `"Yeniden başlat"` button in the exited/error session bar below the terminal.
    RestartSession,
    /// Floating "Yeni oturum" picker agent tile (`0 = Claude`, `1 = Codex`, `2 = agy`, `3 = Kabuk`).
    PickerAgent(usize),
    /// Floating "Yeni oturum" picker working folder text input.
    PickerFolder,
    /// Floating "Yeni oturum" picker `"Gözat…"` native folder browser button.
    PickerBrowse,
    /// Floating "Yeni oturum" picker recent folder row (`0..5`).
    PickerRecent(usize),
    /// Floating "Yeni oturum" picker `"Başlat"` button.
    PickerStart,
    /// Floating "Yeni oturum" picker `"Vazgeç"` button.
    PickerCancel,
    /// Context menu item `"Sekmede aç"` for `SessionId`.
    ContextMenuOpenTab(SessionId),
    /// Context menu item `"Yeniden başlat"` for `SessionId`.
    ContextMenuRestart(SessionId),
    /// Context menu item `"Oturumu bitir…"` for `SessionId`.
    ContextMenuClose(SessionId),
    /// Modal confirmation dialog primary/confirm button.
    ConfirmOk,
    /// Modal confirmation dialog cancel button.
    ConfirmCancel,
    /// Bottom-right transient toast notification card (hover/click to dismiss).
    Toast,
    /// Floating `"En alta dön ↓"` return pill rendered over the scrolled-up terminal/Ministür view.
    TerminalScrollBottom,
    /// Scrollbar track lane along the right edge of Code terminal or Ministür stream.
    ScrollTrack,
    /// Draggable scrollbar thumb pill inside `ScrollTrack`.
    ScrollThumb,
    /// Main terminal content area (`layout.content`).
    Terminal,
    /// The shared room's tab.
    RoomTab,
    RoomSend,
    /// Switches the agent in this seat between tagged and free.
    RoomSeatMode(u32),
    RoomSeatMenu(u32),
    /// Entry of the open seat menu.
    RoomMenuItem(usize),
    RoomAddAgent,
    /// Loads the messages before the first one shown.
    RoomOlder,
    /// Lets the agents go on among themselves.
    RoomResume,
    RoomApprovePlan,
    /// Shows or hides the plan in a narrow window.
    RoomPlanToggle,
    /// Nickname offered while a tag is typed.
    RoomSuggestion(usize),
    RoomComposer,
    RoomClose,
    /// Body of a room pop-up (swallows clicks).
    RoomDialog,
    RoomDialogClose,
    RoomDialogField(usize),
    /// Earlier room in the list.
    RoomDialogRoom(usize),
    RoomDialogKind(crate::AgentKind),
    RoomDialogBrowse,
    RoomDialogRecent(usize),
    RoomDialogPermission(u32, crate::room::Permission),
    /// Create the room, add the agent or enter.
    RoomDialogOk,
    /// Non-interactive / modal backdrop area that swallows clicks behind overlays.
    None,
}

impl HitTarget {
    /// Returns `true` for every interactive UI element that must exhibit hover/press feedback.
    ///
    /// Non-interactive containers, modal backdrops, drag strips, and the terminal canvas return `false`.
    pub fn is_hoverable(&self) -> bool {
        !matches!(
            self,
            HitTarget::None
                | HitTarget::Terminal
                | HitTarget::TitleDrag
                | HitTarget::McpPanel
                | HitTarget::SettingsPanel
                | HitTarget::RemotePanel
                | HitTarget::RoomDialog
                | HitTarget::RoomComposer
                | HitTarget::QuotaPopover
                | HitTarget::WelcomeStart
        )
    }

    /// Returns `true` when this target is currently enabled and eligible for hover/press feedback.
    /// Disabled controls (e.g. stepper buttons at min/max bounds) return `false`.
    pub fn is_enabled_in(&self, state: &UiState) -> bool {
        if !self.is_hoverable() {
            return false;
        }
        match self {
            HitTarget::SettingsRamStep(delta) => state.settings_panel.as_ref().is_some_and(|s| {
                if *delta < 0 {
                    s.can_decrease_ram
                } else {
                    s.can_increase_ram
                }
            }),
            HitTarget::SettingsFontStep(delta) => state.settings_panel.as_ref().is_some_and(|s| {
                if *delta < 0 {
                    s.can_decrease_font
                } else {
                    s.can_increase_font
                }
            }),
            HitTarget::SettingsScrollSpeedStep(delta) => {
                state.settings_panel.as_ref().is_some_and(|s| {
                    if *delta < 0 {
                        s.can_decrease_scroll_speed
                    } else {
                        s.can_increase_scroll_speed
                    }
                })
            }
            HitTarget::SettingsToggleClaudeProbe => state
                .settings_panel
                .as_ref()
                .is_some_and(|s| s.claude_status_enabled),
            HitTarget::SettingsRemoteAction => {
                state.settings_panel.as_ref().is_some_and(|s| !s.remote_action.is_empty())
                    || state.remote_panel.as_ref().is_some_and(|s| {
                        !s.action.is_empty() && !matches!(s.stage, crate::state::RemoteStage::Off)
                    })
            }
            HitTarget::PickerBrowse => !state.picker.browse_open,
            _ => true,
        }
    }

    /// Exhaustive list of representative instances for every [`HitTarget`] variant, used by the
    /// hover-coverage unit test so newly added interactive targets cannot slip through uncovered.
    pub fn all_variant_samples() -> Vec<HitTarget> {
        let sid = "s-sample".to_string();
        vec![
            HitTarget::WelcomeStart,
            HitTarget::WelcomeResume(0),
            HitTarget::WelcomeAgent(0),
            HitTarget::Tab(0),
            HitTarget::TabClose(0),
            HitTarget::NewTab,
            HitTarget::NewSession,
            HitTarget::FeatureEntry(0),
            HitTarget::RemotePanel,
            HitTarget::RemoteClose,
            HitTarget::RemoteGetApp,
            HitTarget::SearchBox,
            HitTarget::SessionRow(sid.clone()),
            HitTarget::SessionRowMenu(sid.clone()),
            HitTarget::AttentionStrip,
            HitTarget::Settings,
            HitTarget::WindowMinimize,
            HitTarget::WindowMaximize,
            HitTarget::WindowClose,
            HitTarget::TitleDrag,
            HitTarget::ThemeToggle(ViewMode::Code),
            HitTarget::McpButton,
            HitTarget::McpPanel,
            HitTarget::McpServerToggle(0),
            HitTarget::McpSave,
            HitTarget::McpCancel,
            HitTarget::SettingsPanel,
            HitTarget::SettingsClose,
            HitTarget::SettingsViewMode(ViewMode::Code),
            HitTarget::SettingsColorTheme(ColorTheme::Nane),
            HitTarget::SettingsRamStep(1),
            HitTarget::SettingsToggleRestore,
            HitTarget::SettingsToggleFinishSound,
            HitTarget::SettingsRemoteToggle,
            HitTarget::SettingsRemoteAction,
            HitTarget::SettingsFontStep(1),
            HitTarget::SettingsToggleClaudeStatus,
            HitTarget::SettingsToggleClaudeProbe,
            HitTarget::SettingsToggleAgyAutoRefresh,
            HitTarget::SettingsQuotaDisplayMode(QuotaDisplayMode::Used),
            HitTarget::SettingsToggleMascots,
            HitTarget::SettingsScrollSpeedStep(1),
            HitTarget::SettingsTool(0),
            HitTarget::MinisturSend,
            HitTarget::MinisturToolToggle(0),
            HitTarget::MinisturApproveAllow,
            HitTarget::MinisturApproveAlways,
            HitTarget::MinisturApproveDeny,
            HitTarget::MinisturChoice(0),
            HitTarget::MinisturModel,
            HitTarget::MinisturQuick(0),
            HitTarget::MinisturCancelQueued,
            HitTarget::MinisturMascot,
            HitTarget::MinisturAttachmentRemove(0),
            HitTarget::TerminalScrollBottom,
            HitTarget::ScrollTrack,
            HitTarget::ScrollThumb,
            HitTarget::QuotaProvider(0),
            HitTarget::QuotaChip(2),
            HitTarget::QuotaPopover,
            HitTarget::BannerPrimary,
            HitTarget::BannerSecondary,
            HitTarget::RestartSession,
            HitTarget::PickerAgent(0),
            HitTarget::PickerFolder,
            HitTarget::PickerBrowse,
            HitTarget::PickerRecent(0),
            HitTarget::PickerStart,
            HitTarget::PickerCancel,
            HitTarget::ContextMenuOpenTab(sid.clone()),
            HitTarget::ContextMenuRestart(sid.clone()),
            HitTarget::ContextMenuClose(sid),
            HitTarget::ConfirmOk,
            HitTarget::ConfirmCancel,
            HitTarget::Toast,
            HitTarget::Terminal,
            HitTarget::None,
        ]
    }
}

/// One logical hit-test rectangle paired with its [`HitTarget`].
#[derive(Debug, Clone, PartialEq)]
pub struct HitRegion {
    pub rect: Rect,
    pub target: HitTarget,
}

/// Ordered collection of hit-test rectangles in painter order (bottom-to-top).
#[derive(Debug, Clone, Default)]
pub struct HitMap {
    pub regions: Vec<HitRegion>,
}

impl HitMap {
    pub fn push(&mut self, rect: Rect, target: HitTarget) {
        if rect.w > 0.0 && rect.h > 0.0 {
            self.regions.push(HitRegion { rect, target });
        }
    }

    /// Resolve the topmost [`HitTarget`] at logical point `(x, y)`.
    pub fn at(&self, x: f32, y: f32) -> Option<HitTarget> {
        self.regions
            .iter()
            .rev()
            .find(|r| rect_contains(r.rect, x, y))
            .map(|r| r.target.clone())
    }

    /// Look up the topmost bounding [`Rect`] registered for `target` (useful for testing/tooltips).
    pub fn rect_of(&self, target: &HitTarget) -> Option<Rect> {
        self.regions
            .iter()
            .rev()
            .find(|r| &r.target == target)
            .map(|r| r.rect)
    }
}

#[inline]
fn rect_contains(r: Rect, x: f32, y: f32) -> bool {
    x >= r.x && x < r.x + r.w && y >= r.y && y < r.y + r.h
}

/// Compute interactive hit regions for `layout` and `state` without requiring a `CpuPainter` borrow.
///
/// Fixed-geometry controls (sidebar rows, menu buttons, window controls, picker, context menu,
/// confirm dialog, restart button, terminal) are pixel-exact (`0 px` delta). Dynamic text-width
/// items (tabs, quota providers, banner buttons) use calibrated Figtree width estimation; for
/// guaranteed sub-pixel exactness on arbitrary Unicode labels, use [`hit_regions_with_painter`].
pub fn hit_regions(layout: &WindowLayout, state: &UiState) -> HitMap {
    let mut approx = ApproxMeasure;
    build_hit_map(&mut approx, layout, state)
}

/// Compute pixel-exact interactive hit regions using `CpuPainter::measure_text`.
pub fn hit_regions_with_painter(
    painter: &mut CpuPainter,
    layout: &WindowLayout,
    state: &UiState,
) -> HitMap {
    build_hit_map(painter, layout, state)
}

fn build_hit_map<M: TextMeasure>(
    measurer: &mut M,
    layout: &WindowLayout,
    state: &UiState,
) -> HitMap {
    let mut map = HitMap::default();
    let full_window = Rect::new(0.0, 0.0, layout.width, layout.height);

    // 1. Sidebar interactive regions
    let sl = compute_sidebar_layout(layout.sidebar, state);
    map.push(sl.new_session, HitTarget::NewSession);
    for (i, rect) in sl.feature_rows.iter().enumerate() {
        map.push(*rect, HitTarget::FeatureEntry(i));
    }
    map.push(sl.search_box, HitTarget::SearchBox);
    map.push(sl.attention_strip, HitTarget::AttentionStrip);
    map.push(sl.settings_btn, HitTarget::Settings);
    for row in sl.rows {
        map.push(row.row_rect, HitTarget::SessionRow(row.id.clone()));
        map.push(row.menu_rect, HitTarget::SessionRowMenu(row.id));
    }

    // 2. Top tab bar: TitleDrag underneath tabs, "+", and frameless window controls
    let tl = compute_tab_bar_layout(measurer, layout.tab_bar, state);
    map.push(tl.window_buttons.drag_default, HitTarget::TitleDrag);
    for tab in &tl.tabs {
        map.push(tab.rect, HitTarget::Tab(tab.index));
        map.push(tab.close_rect, HitTarget::TabClose(tab.index));
    }
    map.push(tl.new_tab, HitTarget::NewTab);
    // Window controls get a generous, contiguous hit area: full title-bar height (including the
    // top margin, so a flick to the screen edge works) and the close button reaches the window edge.
    // The drawn buttons keep their compact size.
    {
        let wb = tl.window_buttons;
        let top = 0.0;
        let bottom = layout.tab_bar.y + layout.tab_bar.h + layout.margins.gap * 0.5;
        let band = |x0: f32, x1: f32| Rect::new(x0, top, (x1 - x0).max(0.0), bottom - top);
        map.push(band(wb.minimize.x, wb.maximize.x - 1.0), HitTarget::WindowMinimize);
        map.push(band(wb.maximize.x - 1.0, wb.close.x - 1.0), HitTarget::WindowMaximize);
        map.push(band(wb.close.x - 1.0, layout.width), HitTarget::WindowClose);
    }

    // 3. Session header: Code / Ministür toggle + optional Claude MCP pill
    let toggle = compute_session_header_toggle(measurer, layout.session_header);
    map.push(toggle.code_rect, HitTarget::ThemeToggle(ViewMode::Code));
    map.push(
        toggle.ministur_rect,
        HitTarget::ThemeToggle(ViewMode::Ministur),
    );
    if let Some(mcp_btn) = compute_session_header_mcp_button(
        measurer,
        layout.session_header,
        state.active_mcp_count,
        state.active_mcp_badge.as_ref(),
    ) {
        map.push(mcp_btn, HitTarget::McpButton);
    }

    // 4. Optional banner action buttons
    if let (Some(banner_rect), Some(banner)) = (layout.banner, &state.banner) {
        let (primary, secondary) = banner_button_rects(measurer, banner_rect, banner);
        if let Some(r) = primary {
            map.push(r, HitTarget::BannerPrimary);
        }
        if let Some(r) = secondary {
            map.push(r, HitTarget::BannerSecondary);
        }
    }

    // 5. Center content area (Welcome screen cards/rows OR Terminal canvas)
    if let crate::MainContent::Welcome { sessions, .. } = &state.content {
        map.push(layout.content, HitTarget::WelcomeStart);
        let top = layout.content.y
            + (if sessions.is_empty() {
                layout.content.h * 0.30
            } else {
                layout.content.h * 0.13
            });
        let cards_w = 3.0 * 132.0 + 76.0 + 3.0 * 12.0;
        let cards_x = layout.content.x + (layout.content.w - cards_w) * 0.5;
        for i in 0..4 {
            let width = if i == 3 { 76.0 } else { 132.0 };
            map.push(
                Rect::new(cards_x + i as f32 * 144.0, top + 104.0, width, 78.0),
                HitTarget::WelcomeAgent(i),
            );
        }
        for i in 0..sessions.len().min(8) {
            map.push(
                Rect::new(
                    layout.content.x + 40.0,
                    top + 278.0 + i as f32 * 48.0,
                    layout.content.w - 80.0,
                    42.0,
                ),
                HitTarget::WelcomeResume(i),
            );
        }
    } else if let crate::MainContent::Ministur(data) = &state.content {
        map.push(layout.content, HitTarget::Terminal);
        let hits = compute_ministur_hit_rects(
            measurer,
            layout.content,
            layout.input_box,
            data,
            None,
            Some(state.motion.mascot_pose),
        );
        for (id, r) in hits.tool_rows {
            map.push(r, HitTarget::MinisturToolToggle(id));
        }
        if let Some((allow, always, deny)) = hits.approval {
            map.push(allow, HitTarget::MinisturApproveAllow);
            map.push(always, HitTarget::MinisturApproveAlways);
            map.push(deny, HitTarget::MinisturApproveDeny);
        }
        for (idx, r) in hits.quick {
            map.push(r, quick_target(data, idx));
        }
        if let Some(r) = hits.model_label {
            map.push(r, HitTarget::MinisturModel);
        }
        for (idx, r) in hits.choices {
            map.push(r, HitTarget::MinisturChoice(idx));
        }
        if let Some(mascot_r) = hits.mascot {
            map.push(mascot_r, HitTarget::MinisturMascot);
        }
        for (idx, r) in hits.attachment_removes {
            map.push(r, HitTarget::MinisturAttachmentRemove(idx));
        }
        if let Some(sb) = hits.scrollbar {
            map.push(sb.track, HitTarget::ScrollTrack);
            map.push(sb.thumb, HitTarget::ScrollThumb);
        }
        if let Some(pill) = hits.scroll_bottom {
            map.push(pill, HitTarget::TerminalScrollBottom);
        }
        map.push(hits.send_btn, HitTarget::MinisturSend);
    } else {
        map.push(layout.content, HitTarget::Terminal);
        if matches!(state.content, MainContent::ExternalTerminal { .. }) {
            let metrics = ScrollMetrics {
                total: (state.terminal_scroll_history + state.terminal_scroll_visible) as f32,
                visible: state.terminal_scroll_visible as f32,
                offset_from_bottom: state.terminal_scroll_offset as f32,
            };
            if let Some(sb) = compute_scrollbar_geometry(layout.content, metrics) {
                map.push(sb.track, HitTarget::ScrollTrack);
                map.push(sb.thumb, HitTarget::ScrollThumb);
            }
            if state.terminal_scroll_offset > 0 {
                map.push(
                    compute_terminal_scroll_bottom_rect(layout.content),
                    HitTarget::TerminalScrollBottom,
                );
            }
        }
    }

    // 6. Exited / error session restart bar below terminal
    if let Some(exit_rect) = layout.exit_bar
        && state.active_shows_exit_bar()
    {
        let el = compute_exit_bar_layout(exit_rect);
        map.push(el.bar, HitTarget::None);
        map.push(el.restart_btn, HitTarget::RestartSession);
    }

    // 7. Bottom quota strip providers & secondary-group chips (chip wins over provider slot)
    let quota_rects = compute_quota_provider_rects(measurer, layout.quota_strip, &state.quota);
    for (idx, r) in quota_rects.iter().copied().enumerate() {
        map.push(r, HitTarget::QuotaProvider(idx));
    }
    let chip_rects = compute_quota_chip_rects(measurer, layout.quota_strip, &state.quota);
    for &(idx, r) in &chip_rects {
        map.push(r, HitTarget::QuotaChip(idx));
    }

    if let Some(groups) = &state.claude_popover
        && !groups.is_empty()
    {
        let anchor_right_x = chip_rects
            .iter()
            .find(|(idx, _)| *idx == 0)
            .map(|(_, r)| r.x + r.w)
            .or_else(|| quota_rects.first().map(|r| r.x + r.w));
        let pop_rect = compute_agy_popover_rect(layout, groups, anchor_right_x);
        map.push(pop_rect, HitTarget::QuotaPopover);
    }

    if let Some(groups) = &state.codex_popover
        && !groups.is_empty()
    {
        let anchor_right_x = chip_rects
            .iter()
            .find(|(idx, _)| *idx == 1)
            .map(|(_, r)| r.x + r.w)
            .or_else(|| quota_rects.get(1).map(|r| r.x + r.w));
        let pop_rect = compute_agy_popover_rect(layout, groups, anchor_right_x);
        map.push(pop_rect, HitTarget::QuotaPopover);
    }

    // 7b. Floating agy multi-group quota popover (above terminal, below modal overlays)
    if let Some(groups) = &state.agy_popover
        && !groups.is_empty()
    {
        let anchor_right_x = chip_rects
            .iter()
            .find(|(idx, _)| *idx == 2)
            .or_else(|| chip_rects.last())
            .map(|(_, r)| r.x + r.w)
            .or_else(|| quota_rects.get(2).map(|r| r.x + r.w));
        let pop_rect = compute_agy_popover_rect(layout, groups, anchor_right_x);
        map.push(pop_rect, HitTarget::QuotaPopover);
    }

    // 7c. Floating per-session MCP panel (above terminal/quota, below context menu & modals)
    if let Some(mcp) = &state.mcp_panel {
        map.push(full_window, HitTarget::None);
        let ml = compute_mcp_panel_layout(measurer, layout, mcp);
        map.push(ml.card, HitTarget::McpPanel);
        for &(idx, r) in &ml.rows {
            map.push(r, HitTarget::McpServerToggle(idx));
        }
        map.push(ml.save_btn, HitTarget::McpSave);
        map.push(ml.cancel_btn, HitTarget::McpCancel);
    }

    // 7d. Bottom-right toast notification (hoverable / click to dismiss)
    if let Some(toast) = &state.toast {
        let tl = compute_toast_layout(measurer, layout, toast);
        map.push(tl.card, HitTarget::Toast);
    }

    // 8. Floating session-row context menu (swallows outside clicks as `HitTarget::None`)
    if let Some(menu) = &state.context_menu {
        map.push(full_window, HitTarget::None);
        let ml = compute_context_menu_layout(layout, menu);
        map.push(
            ml.items[0],
            HitTarget::ContextMenuOpenTab(menu.session_id.clone()),
        );
        map.push(
            ml.items[1],
            HitTarget::ContextMenuRestart(menu.session_id.clone()),
        );
        map.push(
            ml.items[2],
            HitTarget::ContextMenuClose(menu.session_id.clone()),
        );
    }

    // 9. Floating "Yeni oturum" picker (blocks underlying hits)
    if state.picker.open {
        map.push(full_window, HitTarget::None);
        let pl = compute_picker_layout(layout, &state.picker);
        for (idx, r) in pl.agents.iter().enumerate() {
            map.push(*r, HitTarget::PickerAgent(idx));
        }
        map.push(pl.folder, HitTarget::PickerFolder);
        map.push(pl.browse, HitTarget::PickerBrowse);
        for (idx, r) in pl.recent.iter().enumerate() {
            map.push(*r, HitTarget::PickerRecent(idx));
        }
        map.push(pl.cancel, HitTarget::PickerCancel);
        map.push(pl.start, HitTarget::PickerStart);
    }

    // 9b. Compact 7-item Settings modal panel (blocks underlying hits)
    if state.settings_panel.is_some() {
        map.push(full_window, HitTarget::None);
        let sl = compute_settings_panel_layout(layout);
        map.push(sl.card, HitTarget::SettingsPanel);
        map.push(sl.view_code, HitTarget::SettingsViewMode(ViewMode::Code));
        map.push(
            sl.view_ministur,
            HitTarget::SettingsViewMode(ViewMode::Ministur),
        );
        for (idx, theme_variant) in ColorTheme::ALL.iter().copied().enumerate() {
            map.push(
                sl.theme_swatches[idx],
                HitTarget::SettingsColorTheme(theme_variant),
            );
        }
        map.push(sl.ram_dec, HitTarget::SettingsRamStep(-1));
        map.push(sl.ram_inc, HitTarget::SettingsRamStep(1));
        map.push(sl.restore_toggle, HitTarget::SettingsToggleRestore);
        map.push(sl.finish_sound_toggle, HitTarget::SettingsToggleFinishSound);
        map.push(sl.remote_toggle, HitTarget::SettingsRemoteToggle);
        if state.settings_panel.as_ref().is_some_and(|s| !s.remote_action.is_empty()) {
            map.push(sl.remote_action, HitTarget::SettingsRemoteAction);
        }
        map.push(sl.font_dec, HitTarget::SettingsFontStep(-1));
        map.push(sl.font_inc, HitTarget::SettingsFontStep(1));
        map.push(
            sl.quota_mode_used,
            HitTarget::SettingsQuotaDisplayMode(QuotaDisplayMode::Used),
        );
        map.push(
            sl.quota_mode_remaining,
            HitTarget::SettingsQuotaDisplayMode(QuotaDisplayMode::Remaining),
        );
        map.push(
            sl.claude_status_toggle,
            HitTarget::SettingsToggleClaudeStatus,
        );
        map.push(
            sl.claude_probe_toggle,
            HitTarget::SettingsToggleClaudeProbe,
        );
        map.push(
            sl.agy_refresh_toggle,
            HitTarget::SettingsToggleAgyAutoRefresh,
        );
        map.push(sl.mascots_toggle, HitTarget::SettingsToggleMascots);
        map.push(sl.scroll_dec, HitTarget::SettingsScrollSpeedStep(-1));
        map.push(sl.scroll_inc, HitTarget::SettingsScrollSpeedStep(1));
        for (i, r) in sl.tool_btns.iter().enumerate() {
            map.push(*r, HitTarget::SettingsTool(i as u8));
        }
        map.push(sl.close_btn, HitTarget::SettingsClose);
    }

    // 9c. Remote-management pop-up (above Settings, below the confirm dialog)
    if let Some(panel) = &state.remote_panel {
        map.push(full_window, HitTarget::None);
        let rl = crate::remote_panel::compute_remote_panel_layout(layout);
        map.push(rl.card, HitTarget::RemotePanel);
        map.push(rl.close_btn, HitTarget::RemoteClose);
        map.push(rl.toggle, HitTarget::SettingsRemoteToggle);
        map.push(rl.get_app, HitTarget::RemoteGetApp);
        if !panel.app_qr && !panel.action.is_empty() && !matches!(panel.stage, crate::state::RemoteStage::Off) {
            map.push(rl.action, HitTarget::SettingsRemoteAction);
        }
    }

    // 10. Topmost modal confirmation dialog (blocks everything underneath)
    if let Some(confirm) = &state.confirm {
        map.push(full_window, HitTarget::None);
        let cl = compute_confirm_layout(layout, confirm);
        map.push(cl.cancel, HitTarget::ConfirmCancel);
        map.push(cl.ok, HitTarget::ConfirmOk);
    }

    map
}

/// Floating `"En alta dön ↓"` return pill geometry anchored inside the bottom-right corner
/// of the Code-view terminal content region.
pub fn compute_terminal_scroll_bottom_rect(content: Rect) -> Rect {
    compute_scroll_bottom_pill_rect(content)
}
