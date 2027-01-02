use ade_core::{Command, CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::banner::{banner_height, draw_banner_animated};
use crate::dialogs::{
    compute_confirm_layout, compute_context_menu_layout, compute_picker_layout,
    compute_settings_panel_layout, compute_toast_layout, draw_confirm_dialog_animated,
    draw_context_menu_animated, draw_drop_overlay, draw_exit_bar_animated, draw_picker_animated,
    draw_settings_panel_animated, draw_toast_animated,
};
use crate::hit::{HitTarget, compute_terminal_scroll_bottom_rect};
use crate::layout::{EXIT_BAR_HEIGHT, WindowLayout, snap_rect_to_dpi_inner};
use crate::ministur::{draw_ministur_view_animated_with_scroll, ministur_input_height};
use crate::motion::{InteractiveMotion, PopupTransform, UiMotionState, lerp_rgba};
use crate::overlays::{compute_mcp_panel_layout, draw_gpu_notification, draw_mcp_panel_animated};
use crate::primitives::{
    draw_agent_icon_centered, draw_interactive_surface, draw_text_centered, fill_rect,
    fill_rect_shadow, fill_rect_stroked, interactive_fill_color, interactive_rect,
};
use crate::quota::{
    compute_agy_popover_rect, compute_quota_chip_rects, compute_quota_provider_rects,
    draw_agy_group_popover_with_mode, draw_quota_strip_live_with_mode,
};
use crate::sample::{CodeTerminalData, GpuPromptData, McpPanelData, MinisturData};
use crate::scrollbar::{
    ScrollMetrics, compute_scrollbar_geometry, draw_scroll_to_bottom_pill, draw_scrollbar,
};
use crate::sidebar::draw_sidebar_live;
use crate::tabs::{draw_session_header_live, draw_tab_bar_live};
use crate::terminal::{
    CODE_INPUT_HEIGHT, CodeInputBarData, draw_code_input_bar, draw_code_terminal,
};
use crate::theme::{TRANSPARENT, Theme, with_alpha};

pub use crate::state::UiState;

/// Right-hand overlay panel width (MCP panel and GPU prompt notification).
const OVERLAY_PANEL_W: f32 = 460.0;
const OVERLAY_GUTTER: f32 = 24.0;
const GPU_PROMPT_H: f32 = 152.0;

/// What fills the central content + bottom input region of the main window.
#[derive(Debug, Clone)]
pub enum MainContent {
    /// Live terminal region filled externally by `ade-app` (e.g. ConPTY `Command::TermGrid`).
    ///
    /// `ade-ui` renders all window chrome and leaves `layout.content` clear for the caller.
    /// Pass `input_bar: None` when the PTY renders its own input prompt (terminal extends to
    /// `quota_strip`), or `Some(...)` to have `ade-ui` draw the standard 67px Code input bar.
    ExternalTerminal { input_bar: Option<CodeInputBarData> },
    /// Built-in static Code terminal snapshot (prompt box + `TermGrid` + input bar).
    CodeTerminal(CodeTerminalData),
    /// Ministür structured stream + multi-line composer.
    Ministur(MinisturData),
    Welcome {
        sessions: Vec<WelcomeSession>,
        unexpected_close: bool,
    },
    /// The shared room's conversation, plan and composer.
    Room(crate::room::RoomData),
}

#[derive(Debug, Clone)]
pub struct WelcomeSession {
    pub agent: crate::state::AgentKind,
    pub title: String,
    pub folder: String,
    pub age: String,
}

impl MainContent {
    pub fn input_height(&self) -> f32 {
        match self {
            MainContent::ExternalTerminal { input_bar } => {
                if input_bar.is_some() {
                    CODE_INPUT_HEIGHT
                } else {
                    0.0
                }
            }
            MainContent::CodeTerminal(_) => CODE_INPUT_HEIGHT,
            MainContent::Ministur(data) => ministur_input_height(data),
            MainContent::Welcome { .. } | MainContent::Room(_) => 0.0,
        }
    }
}

/// Preload common terminal/status fallback glyphs on the shared `CpuPainter` at app startup.
pub fn warm_up_painter(painter: &mut CpuPainter) {
    painter.warm_up();
}

/// Compute the exact `WindowLayout` for `state` at logical window size `(width, height)`
/// without emitting any draw commands (useful for hit-testing and damage calculations).
pub fn compute_main_layout(
    painter: &mut CpuPainter,
    state: &UiState,
    width: f32,
    height: f32,
) -> WindowLayout {
    compute_main_layout_with_dpi(painter, state, width, height, 1.0)
}

/// Compute the exact `WindowLayout` with explicit DPI scale factor so modal centering snaps
/// cleanly to physical pixel boundaries.
pub fn compute_main_layout_with_dpi(
    painter: &mut CpuPainter,
    state: &UiState,
    width: f32,
    height: f32,
    dpi: f32,
) -> WindowLayout {
    let input_h = state.content.input_height();
    let probe = WindowLayout::compute(width, height, input_h, None);
    let banner_h = state
        .banner
        .as_ref()
        .map(|b| banner_height(painter, probe.session_header.w, b));
    let exit_bar_h = state.active_shows_exit_bar().then_some(EXIT_BAR_HEIGHT);
    WindowLayout::compute_with_exit_bar(width, height, input_h, banner_h, exit_bar_h).with_dpi(dpi)
}

pub(crate) fn render_main_inner(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    state: &UiState,
    width: f32,
    height: f32,
    dpi: f32,
) -> WindowLayout {
    render_main_with_terminal(dl, painter, theme, state, width, height, dpi, |_, _, _| {})
}

/// Render the live main window into `dl` and return the computed `WindowLayout`.
///
/// Deprecated for external callers: use [`render_main_with_terminal`] so external terminal
/// rendering occurs in proper painter's order below floating overlays, menus, and modals.
#[deprecated(
    since = "0.2.0",
    note = "use render_main_with_terminal so terminal content renders in proper z-order"
)]
pub fn render_main(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    state: &UiState,
    width: f32,
    height: f32,
    dpi: f32,
) -> WindowLayout {
    render_main_inner(dl, painter, theme, state, width, height, dpi)
}

/// Return tight padded bounding rectangles for all currently visible floating overlays, modals,
/// popovers, and toasts so spring animations redraw ONLY the active card instead of the full window.
pub fn active_overlay_damage_rects(
    painter: &mut CpuPainter,
    layout: &WindowLayout,
    state: &UiState,
) -> Vec<Rect> {
    let mut rects = Vec::new();
    let pad = 32.0_f32;
    let push_padded = |out: &mut Vec<Rect>, r: Rect| {
        let x = (r.x - pad).max(0.0);
        let y = (r.y - pad).max(0.0);
        let right = (r.x + r.w + pad).min(layout.width);
        let bottom = (r.y + r.h + pad).min(layout.height);
        if right > x && bottom > y {
            out.push(Rect::new(x, y, right - x, bottom - y));
        }
    };
    if let Some(groups) = &state.claude_popover
        && !groups.is_empty()
    {
        let chip_rects = compute_quota_chip_rects(painter, layout.quota_strip, &state.quota);
        let anchor_right_x = chip_rects
            .iter()
            .find(|(idx, _)| *idx == 0)
            .map(|(_, r)| r.x + r.w)
            .or_else(|| {
                let provider_rects =
                    compute_quota_provider_rects(painter, layout.quota_strip, &state.quota);
                provider_rects.first().map(|r| r.x + r.w)
            });
        push_padded(&mut rects, compute_agy_popover_rect(layout, groups, anchor_right_x));
    }
    if let Some(groups) = &state.codex_popover
        && !groups.is_empty()
    {
        let chip_rects = compute_quota_chip_rects(painter, layout.quota_strip, &state.quota);
        let anchor_right_x = chip_rects
            .iter()
            .find(|(idx, _)| *idx == 1)
            .map(|(_, r)| r.x + r.w)
            .or_else(|| {
                let provider_rects =
                    compute_quota_provider_rects(painter, layout.quota_strip, &state.quota);
                provider_rects.get(1).map(|r| r.x + r.w)
            });
        push_padded(&mut rects, compute_agy_popover_rect(layout, groups, anchor_right_x));
    }
    if let Some(groups) = &state.agy_popover
        && !groups.is_empty()
    {
        let chip_rects = compute_quota_chip_rects(painter, layout.quota_strip, &state.quota);
        let anchor_right_x = chip_rects
            .iter()
            .find(|(idx, _)| *idx == 2)
            .or_else(|| chip_rects.last())
            .map(|(_, r)| r.x + r.w)
            .or_else(|| {
                let provider_rects =
                    compute_quota_provider_rects(painter, layout.quota_strip, &state.quota);
                provider_rects.get(2).map(|r| r.x + r.w)
            });
        push_padded(&mut rects, compute_agy_popover_rect(layout, groups, anchor_right_x));
    }
    if let Some(mcp) = &state.mcp_panel {
        let ml = compute_mcp_panel_layout(painter, layout, mcp);
        push_padded(&mut rects, ml.card);
    }
    if state.gpu_prompt.is_some() {
        let panel_w = OVERLAY_PANEL_W.min(layout.content.w).max(0.0);
        if panel_w > 0.0 {
            let right_x = layout.content.x + layout.content.w - panel_w;
            push_padded(
                &mut rects,
                Rect::new(right_x, layout.content.y, panel_w, GPU_PROMPT_H),
            );
        }
    }
    if let Some(toast) = &state.toast {
        let tl = compute_toast_layout(painter, layout, toast);
        push_padded(&mut rects, tl.card);
    }
    if let Some(menu) = &state.context_menu {
        let ml = compute_context_menu_layout(layout, menu);
        push_padded(&mut rects, ml.card);
    }
    if state.picker.open {
        let pl = compute_picker_layout(layout, &state.picker);
        push_padded(&mut rects, pl.card);
    }
    if state.settings_panel.is_some() {
        let sl = compute_settings_panel_layout(layout);
        push_padded(&mut rects, sl.card);
    }
    if let Some(confirm) = &state.confirm {
        let cl = compute_confirm_layout(layout, confirm);
        push_padded(&mut rects, cl.card);
    }
    if matches!(state.content, MainContent::ExternalTerminal { .. })
        && state.terminal_scroll_offset > 0
    {
        push_padded(&mut rects, compute_terminal_scroll_bottom_rect(layout.content));
    }
    rects
}

#[inline]
fn rect_intersects_any(r: Rect, dirty: &[Rect]) -> bool {
    if dirty.is_empty() {
        return true;
    }
    dirty.iter().any(|d| {
        r.x < d.x + d.w && r.x + r.w > d.x && r.y < d.y + d.h && r.y + r.h > d.y
    })
}

/// Render the live main window with a callback that fills the external terminal region in proper
/// painter's order (above the background/chrome and below floating overlays, menus, and dialogs).
#[allow(clippy::too_many_arguments)]
pub fn render_main_with_terminal<F>(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    state: &UiState,
    width: f32,
    height: f32,
    dpi: f32,
    draw_terminal: F,
) -> WindowLayout
where
    F: FnOnce(&mut DisplayList, &mut CpuPainter, Rect),
{
    render_main_regions(
        dl,
        painter,
        theme,
        state,
        width,
        height,
        dpi,
        &[],
        draw_terminal,
    )
}

/// Region-selective main-window renderer: when `dirty_rects` is non-empty, skips emitting
/// `DisplayList` commands and text measurements for untouched regions (e.g., skips `TermGrid`,
/// quota strip, and untouched chrome during 60 fps tab-pill / sidebar-row / mascot animations).
#[allow(clippy::too_many_arguments)]
pub fn render_main_regions<F>(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    state: &UiState,
    width: f32,
    height: f32,
    dpi: f32,
    dirty_rects: &[Rect],
    draw_terminal: F,
) -> WindowLayout
where
    F: FnOnce(&mut DisplayList, &mut CpuPainter, Rect),
{
    dl.background = theme.colors.bg_zemin;
    let layout = compute_main_layout_with_dpi(painter, state, width, height, dpi);

    if rect_intersects_any(layout.sidebar, dirty_rects) {
        draw_sidebar_live(dl, painter, theme, layout.sidebar, state);
    }
    if rect_intersects_any(layout.tab_bar, dirty_rects) {
        draw_tab_bar_live(dl, painter, theme, layout.tab_bar, state);
    }
    if rect_intersects_any(layout.session_header, dirty_rects) {
        let header = state.resolved_header();
        draw_session_header_live(
            dl,
            painter,
            theme,
            layout.session_header,
            &header,
            state.active_mcp_count,
            state.active_mcp_badge.as_ref(),
            Some(&state.motion),
        );
    }

    if let (Some(banner_rect), Some(banner_data)) = (layout.banner, &state.banner)
        && rect_intersects_any(banner_rect, dirty_rects)
    {
        let rev = state.motion.banner_reveal.clamp(0.0, 1.0);
        if rev < 0.999 {
            dl.push(Command::PushClip(banner_rect));
            let shifted = Rect::new(
                banner_rect.x,
                banner_rect.y - (1.0 - rev) * banner_rect.h * 0.55,
                banner_rect.w,
                banner_rect.h,
            );
            dl.push(Command::Opacity(rev));
            draw_banner_animated(dl, painter, theme, shifted, banner_data, Some(&state.motion));
            dl.push(Command::Opacity(1.0));
            dl.push(Command::PopClip);
        } else {
            draw_banner_animated(
                dl,
                painter,
                theme,
                banner_rect,
                banner_data,
                Some(&state.motion),
            );
        }
    }

    let has_overlays = state.mcp_panel.is_some() || state.gpu_prompt.is_some();
    let content_dirty = rect_intersects_any(layout.content, dirty_rects)
        || (layout.input_box.h > 0.0 && rect_intersects_any(layout.input_box, dirty_rects));
    if content_dirty {
    match &state.content {
        MainContent::Welcome {
            sessions,
            unexpected_close,
        } => {
            let r = layout.content;
            let top = r.y
                + (if sessions.is_empty() {
                    r.h * 0.30
                } else {
                    r.h * 0.13
                });
            // Brand mark + "Miny" wordmark centered cleanly (proportions matched to `miny-logo.svg`)
            let mark_size = 52.0;
            let mark_gap = 8.0;
            let title_w = crate::layout::measure_width(
                painter,
                "Miny",
                42.0,
                FontFamily::Ui,
                Weight::Bold,
            );
            let total_w = mark_size + mark_gap + title_w;
            let start_x = r.x + (r.w - total_w) * 0.5;
            crate::logo::draw_miny_mark(
                dl,
                start_x,
                top + (48.0 - mark_size) * 0.5 + 1.0,
                mark_size,
                theme.colors.text_baslik,
                theme.colors.accent_nane,
            );
            draw_text_centered(
                dl,
                painter,
                "Miny",
                start_x + mark_size + mark_gap,
                top,
                48.0,
                42.0,
                FontFamily::Ui,
                Weight::Bold,
                theme.colors.text_baslik,
                TextAlign::Left,
                None,
            );
            draw_text_centered(
                dl,
                painter,
                "Bir yapay zeka oturumu başlat",
                r.x + r.w * 0.5,
                top + 62.0,
                34.0,
                26.0,
                FontFamily::Ui,
                Weight::Bold,
                theme.colors.text_baslik,
                TextAlign::Center,
                None,
            );
            let cards_w = 3.0 * 132.0 + 76.0 + 3.0 * 12.0;
            let cards_x = r.x + (r.w - cards_w) * 0.5;
            for (i, agent) in crate::state::AgentKind::ALL.iter().copied().enumerate() {
                let width = if i == 3 { 76.0 } else { 132.0 };
                let x = cards_x + i as f32 * 144.0;
                let base_card = Rect::new(x, top + 104.0, width, 78.0);
                let enter_p = state.motion.welcome_card_enter[i];
                let im = state.motion.interaction(&HitTarget::WelcomeAgent(i));
                let lift_p = state.motion.welcome_card_lift[i].max(im.hover).clamp(0.0, 1.0);
                let card = interactive_rect(
                    base_card,
                    InteractiveMotion {
                        hover: lift_p,
                        press: im.press,
                    },
                    2.0,
                );
                let card_bg = interactive_fill_color(
                    theme.colors.bg_blok,
                    theme.colors.hover_yuzey,
                    theme.colors.press_yuzey,
                    InteractiveMotion {
                        hover: lift_p,
                        press: im.press,
                    },
                );

                let start_idx = dl.commands.len();
                if lift_p > 0.05 {
                    fill_rect_shadow(
                        dl,
                        card,
                        card_bg,
                        10.0,
                        (
                            0.0,
                            4.0 * lift_p,
                            8.0 * lift_p,
                            with_alpha(theme.colors.shadow_soft, lift_p),
                        ),
                    );
                    fill_rect_stroked(
                        dl,
                        card,
                        TRANSPARENT,
                        10.0,
                        with_alpha(theme.colors.hover_border, lift_p * 0.72),
                        1.0,
                    );
                } else {
                    fill_rect(dl, card, card_bg, 10.0);
                }
                let base_icon = if i == 3 { 18.0 } else { 24.0 };
                let icon_s = base_icon * (1.0 + 0.04 * lift_p * (1.0 - im.press.clamp(0.0, 1.0)));
                draw_agent_icon_centered(
                    dl,
                    theme,
                    agent,
                    card.x + card.w * 0.5,
                    card.y + 25.0,
                    icon_s,
                );
                draw_text_centered(
                    dl,
                    painter,
                    agent.display_name(),
                    card.x + card.w * 0.5,
                    card.y + 45.0,
                    24.0,
                    16.0,
                    FontFamily::Ui,
                    Weight::Bold,
                    lerp_rgba(theme.colors.text_govde, theme.colors.text_baslik, lift_p),
                    TextAlign::Center,
                    None,
                );
                if (enter_p - 1.0).abs() > 0.001 {
                    let tr = PopupTransform::from_progress(enter_p);
                    tr.apply_to_display_list(dl, start_idx, base_card);
                }
            }
            draw_text_centered(
                dl,
                painter,
                "Klasör seçmek ve başlatmak için tıklayın · Ctrl+T",
                r.x + r.w * 0.5,
                top + 188.0,
                26.0,
                15.0,
                FontFamily::Ui,
                Weight::Regular,
                theme.colors.text_soluk,
                TextAlign::Center,
                Some(r.w - 40.0),
            );
            if *unexpected_close {
                draw_text_centered(
                    dl,
                    painter,
                    "Miny beklenmedik şekilde kapanmış. Son oturumlarından devam edebilirsin.",
                    r.x + r.w * 0.5,
                    top + 220.0,
                    28.0,
                    15.0,
                    FontFamily::Ui,
                    Weight::Regular,
                    theme.colors.warn_kehribar,
                    TextAlign::Center,
                    Some(r.w - 40.0),
                );
            }
            if !sessions.is_empty() {
                draw_text_centered(
                    dl,
                    painter,
                    "Son oturumlar",
                    r.x + 48.0,
                    top + 254.0,
                    28.0,
                    17.0,
                    FontFamily::Ui,
                    Weight::Bold,
                    theme.colors.text_baslik,
                    TextAlign::Left,
                    None,
                );
                for (i, session) in sessions.iter().take(8).enumerate() {
                    let y = top + 278.0 + i as f32 * 48.0;
                    let row_rect = Rect::new(r.x + 40.0, y, r.w - 80.0, 42.0);
                    let row_start = dl.commands.len();
                    let row_im = state.motion.interaction(&HitTarget::WelcomeResume(i));
                    let vis = draw_interactive_surface(
                        dl,
                        theme,
                        row_rect,
                        8.0,
                        theme.colors.bg_blok,
                        theme.colors.hover_yuzey,
                        theme.colors.press_yuzey,
                        theme.colors.hover_border,
                        row_im,
                        1.0,
                        false,
                    );
                    draw_agent_icon_centered(
                        dl,
                        theme,
                        session.agent,
                        vis.x + 22.0,
                        vis.y + vis.h * 0.5,
                        16.0,
                    );
                    let agent = match session.agent {
                        crate::state::AgentKind::Claude => "Claude",
                        crate::state::AgentKind::Codex => "Codex",
                        crate::state::AgentKind::Agy => "agy",
                        crate::state::AgentKind::Shell => "Kabuk",
                    };
                    let resume_w = crate::layout::measure_width(
                        painter,
                        "Devam et",
                        14.0,
                        FontFamily::Ui,
                        Weight::Bold,
                    );
                    let line = format!(
                        "{}  ·  {}  ·  {}  ·  {}",
                        agent, session.title, session.folder, session.age
                    );
                    draw_text_centered(
                        dl,
                        painter,
                        &line,
                        vis.x + 38.0,
                        vis.y,
                        vis.h,
                        14.0,
                        FontFamily::Ui,
                        Weight::Regular,
                        lerp_rgba(theme.colors.text_govde, theme.colors.text_baslik, row_im.hover),
                        TextAlign::Left,
                        Some((vis.w - 58.0 - resume_w - 16.0).max(80.0)),
                    );
                    draw_text_centered(
                        dl,
                        painter,
                        "Devam et",
                        vis.x + vis.w - 14.0,
                        vis.y,
                        vis.h,
                        14.0,
                        FontFamily::Ui,
                        Weight::Bold,
                        lerp_rgba(
                            theme.colors.accent_nane,
                            theme.colors.accent_nane_acik,
                            row_im.hover,
                        ),
                        TextAlign::Right,
                        None,
                    );
                    let rp = state
                        .motion
                        .welcome_row_enter
                        .get(i)
                        .copied()
                        .unwrap_or(1.0);
                    if (rp - 1.0).abs() > 0.001 {
                        PopupTransform::from_progress(rp)
                            .apply_to_display_list(dl, row_start, row_rect);
                    }
                }
            }
        }
        MainContent::ExternalTerminal { input_bar } => {
            let term_rect = snap_rect_to_dpi_inner(layout.content, dpi);
            draw_terminal(dl, painter, term_rect);
            let scroll_metrics = ScrollMetrics {
                total: (state.terminal_scroll_history + state.terminal_scroll_visible) as f32,
                visible: state.terminal_scroll_visible as f32,
                offset_from_bottom: state.terminal_scroll_offset as f32,
            };
            if let Some(sb_geom) = compute_scrollbar_geometry(layout.content, scroll_metrics) {
                let thumb_im = state.motion.interaction(&HitTarget::ScrollThumb);
                let track_im = state.motion.interaction(&HitTarget::ScrollTrack);
                let hover = thumb_im.hover.max(track_im.hover);
                draw_scrollbar(dl, theme, sb_geom, hover, state.scrollbar_dragging);
            }
            if state.terminal_scroll_offset > 0 {
                let pill = compute_terminal_scroll_bottom_rect(layout.content);
                draw_scroll_to_bottom_pill(dl, painter, theme, pill, Some(&state.motion));
            }
            if let Some(bar) = input_bar
                && layout.input_box.h > 0.0
            {
                draw_code_input_bar(dl, painter, theme, layout.input_box, bar);
            }
        }
        MainContent::Room(_) => {}
        MainContent::CodeTerminal(data) => {
            draw_code_terminal(dl, painter, theme, layout.content, layout.input_box, data);
        }
        MainContent::Ministur(data) => {
            if has_overlays && layout.content.w > OVERLAY_PANEL_W + OVERLAY_GUTTER + 400.0 {
                let left_col_w = (layout.content.w - OVERLAY_PANEL_W - OVERLAY_GUTTER).max(400.0);
                let left_content = Rect::new(
                    layout.content.x,
                    layout.content.y,
                    left_col_w,
                    layout.content.h,
                );
                let left_input = Rect::new(
                    layout.input_box.x,
                    layout.input_box.y,
                    left_col_w,
                    layout.input_box.h,
                );
                draw_ministur_view_animated_with_scroll(
                    dl,
                    painter,
                    theme,
                    left_content,
                    left_input,
                    data,
                    Some(left_content.x),
                    Some(&state.motion),
                    state.scrollbar_dragging,
                );
            } else {
                draw_ministur_view_animated_with_scroll(
                    dl,
                    painter,
                    theme,
                    layout.content,
                    layout.input_box,
                    data,
                    None,
                    Some(&state.motion),
                    state.scrollbar_dragging,
                );
            }
        }
    }
    }

    if let (Some(exit_rect), Some(active)) = (layout.exit_bar, state.active_entry())
        && active.status.shows_exit_bar()
        && rect_intersects_any(exit_rect, dirty_rects)
    {
        draw_exit_bar_animated(dl, painter, theme, exit_rect, active, Some(&state.motion));
    }

    if rect_intersects_any(layout.quota_strip, dirty_rects) {
        draw_quota_strip_live_with_mode(
            dl,
            painter,
            theme,
            layout.quota_strip,
            &state.quota,
            state.quota_display_mode,
            state.quota_refreshing,
            state.claude_quota_probing,
            Some(&state.motion),
        );
    }

    if let Some(groups) = &state.claude_popover
        && !groups.is_empty()
    {
        let chip_rects = compute_quota_chip_rects(painter, layout.quota_strip, &state.quota);
        let anchor_right_x = chip_rects
            .iter()
            .find(|(idx, _)| *idx == 0)
            .map(|(_, r)| r.x + r.w)
            .or_else(|| {
                let provider_rects =
                    compute_quota_provider_rects(painter, layout.quota_strip, &state.quota);
                provider_rects.first().map(|r| r.x + r.w)
            });
        let pop_rect = compute_agy_popover_rect(&layout, groups, anchor_right_x);
        draw_agy_group_popover_with_mode(
            dl,
            painter,
            theme,
            pop_rect,
            groups,
            state.quota_display_mode,
        );
    }

    if let Some(groups) = &state.codex_popover
        && !groups.is_empty()
    {
        let chip_rects = compute_quota_chip_rects(painter, layout.quota_strip, &state.quota);
        let anchor_right_x = chip_rects
            .iter()
            .find(|(idx, _)| *idx == 1)
            .map(|(_, r)| r.x + r.w)
            .or_else(|| {
                let provider_rects =
                    compute_quota_provider_rects(painter, layout.quota_strip, &state.quota);
                provider_rects.get(1).map(|r| r.x + r.w)
            });
        let pop_rect = compute_agy_popover_rect(&layout, groups, anchor_right_x);
        draw_agy_group_popover_with_mode(
            dl,
            painter,
            theme,
            pop_rect,
            groups,
            state.quota_display_mode,
        );
    }

    if let Some(groups) = &state.agy_popover
        && !groups.is_empty()
    {
        let chip_rects = compute_quota_chip_rects(painter, layout.quota_strip, &state.quota);
        let anchor_right_x = chip_rects
            .iter()
            .find(|(idx, _)| *idx == 2)
            .or_else(|| chip_rects.last())
            .map(|(_, r)| r.x + r.w)
            .or_else(|| {
                let provider_rects =
                    compute_quota_provider_rects(painter, layout.quota_strip, &state.quota);
                provider_rects.get(2).map(|r| r.x + r.w)
            });
        let pop_rect = compute_agy_popover_rect(&layout, groups, anchor_right_x);
        let start_idx = dl.commands.len();
        draw_agy_group_popover_with_mode(
            dl,
            painter,
            theme,
            pop_rect,
            groups,
            state.quota_display_mode,
        );
        state
            .motion
            .agy_popover
            .apply_to_display_list(dl, start_idx, pop_rect);
    }

    // Floating overlays, toast, context menu, picker, confirm dialog (strict bottom-to-top z-order)
    draw_main_overlays_animated(
        dl,
        painter,
        theme,
        &layout,
        state.mcp_panel.as_ref(),
        state.gpu_prompt.as_ref(),
        state.motion.mcp_panel,
        state.motion.gpu_prompt,
        Some(&state.motion),
    );

    if let Some(toast) = &state.toast {
        let tl = compute_toast_layout(painter, &layout, toast);
        let start_idx = dl.commands.len();
        draw_toast_animated(dl, painter, theme, &layout, toast, Some(&state.motion));
        state
            .motion
            .toast
            .apply_to_display_list(dl, start_idx, tl.card);
    }

    if let Some(menu) = &state.context_menu {
        let ml = compute_context_menu_layout(&layout, menu);
        let start_idx = dl.commands.len();
        draw_context_menu_animated(dl, painter, theme, &layout, menu, Some(&state.motion));
        state
            .motion
            .context_menu
            .apply_to_display_list(dl, start_idx, ml.card);
    }

    if state.picker.open {
        let pl = compute_picker_layout(&layout, &state.picker);
        let start_idx = dl.commands.len();
        draw_picker_animated(dl, painter, theme, &layout, &state.picker, Some(&state.motion));
        // Keep full-window backdrop scrim at constant opacity (drawn once on open); only animate
        // the centered card (`start_idx + 1..`) so spring frames stay clipped to the card rect!
        if !state.motion.picker.is_identity() && start_idx + 1 < dl.commands.len() {
            state
                .motion
                .picker
                .apply_to_display_list(dl, start_idx + 1, pl.card);
        }
    }

    if let Some(panel) = &state.remote_panel {
        crate::remote_panel::draw_remote_panel(dl, painter, theme, &layout, panel, Some(&state.motion));
    }

    if let Some(settings) = &state.settings_panel {
        let sl = compute_settings_panel_layout(&layout);
        let start_idx = dl.commands.len();
        draw_settings_panel_animated(dl, painter, theme, &layout, settings, Some(&state.motion));
        if !state.motion.settings_panel.is_identity() && start_idx + 1 < dl.commands.len() {
            state
                .motion
                .settings_panel
                .apply_to_display_list(dl, start_idx + 1, sl.card);
        }
    }

    if let Some(confirm) = &state.confirm {
        let cl = compute_confirm_layout(&layout, confirm);
        let start_idx = dl.commands.len();
        draw_confirm_dialog_animated(dl, painter, theme, &layout, confirm, Some(&state.motion));
        if !state.motion.confirm.is_identity() && start_idx + 1 < dl.commands.len() {
            state
                .motion
                .confirm
                .apply_to_display_list(dl, start_idx + 1, cl.card);
        }
    }

    let drop_p = state
        .motion
        .drop_hint
        .unwrap_or(if state.drop_hover { 1.0 } else { 0.0 });
    if drop_p > 0.005 {
        draw_drop_overlay(dl, painter, theme, &layout, drop_p);
    }

    layout
}

#[allow(clippy::too_many_arguments)]
fn draw_main_overlays_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    mcp_panel: Option<&McpPanelData>,
    gpu_prompt: Option<&GpuPromptData>,
    mcp_t: PopupTransform,
    gpu_t: PopupTransform,
    motion: Option<&UiMotionState>,
) {
    let panel_w = OVERLAY_PANEL_W.min(layout.content.w).max(0.0);
    if panel_w <= 0.0 {
        return;
    }
    let right_x = layout.content.x + layout.content.w - panel_w;

    if let Some(gpu) = gpu_prompt {
        let gpu_rect = Rect::new(
            right_x,
            layout.quota_strip.y - 12.0 - GPU_PROMPT_H,
            panel_w,
            GPU_PROMPT_H,
        );
        let start_idx = dl.commands.len();
        draw_gpu_notification(dl, painter, theme, gpu_rect, gpu);
        gpu_t.apply_to_display_list(dl, start_idx, gpu_rect);
    }

    if let Some(mcp) = mcp_panel {
        let ml = compute_mcp_panel_layout(painter, layout, mcp);
        let start_idx = dl.commands.len();
        fill_rect(
            dl,
            Rect::new(0.0, 0.0, layout.width, layout.height),
            theme.colors.scrim_modal,
            0.0,
        );
        draw_mcp_panel_animated(dl, painter, theme, ml.card, mcp, motion);
        if !mcp_t.is_identity() && start_idx + 1 < dl.commands.len() {
            if let Command::Rect { color, .. } = &mut dl.commands[start_idx] {
                color.3 = (f32::from(color.3) * mcp_t.opacity).round() as u8;
            }
            mcp_t.apply_to_display_list(dl, start_idx + 1, ml.card);
        }
    }
}

pub(crate) fn draw_main_overlays_inner(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    mcp_panel: Option<&McpPanelData>,
    gpu_prompt: Option<&GpuPromptData>,
) {
    draw_main_overlays_animated(
        dl,
        painter,
        theme,
        layout,
        mcp_panel,
        gpu_prompt,
        PopupTransform::SETTLED,
        PopupTransform::SETTLED,
        None,
    );
}

/// Draw floating main-window overlays (per-session MCP panel at top-right, GPU prompt bottom-right).
#[deprecated(
    since = "0.2.0",
    note = "render_main_with_terminal automatically draws overlays in z-order"
)]
pub fn draw_main_overlays(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    mcp_panel: Option<&McpPanelData>,
    gpu_prompt: Option<&GpuPromptData>,
) {
    draw_main_overlays_inner(dl, painter, theme, layout, mcp_panel, gpu_prompt);
}
