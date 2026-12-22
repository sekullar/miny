use ade_core::{Command, CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::layout::{ApproxMeasure, TextMeasure, WindowButtonRects, measure_width, window_button_rects};
use crate::motion::{InteractiveMotion, UiMotionState, lerp_f32, lerp_rgba};
use crate::primitives::{
    draw_agent_icon_centered, draw_ai_icon_centered, draw_context_ring, draw_context_ring_smooth,
    draw_icon, draw_interactive_surface, draw_text_centered, fill_circle, fill_rect,
    fill_rect_shadow, interactive_fill_color, interactive_rect,
};
use crate::sample::{ContextRing, SessionHeaderData, TabItem, ViewMode};
use crate::state::{AgentKind, McpBadgeState, McpBadgeTone, SessionStatus, UiState};
use crate::theme::{
    FONT_BODY, FONT_SESSION_TITLE, FONT_SMALL, R_BADGE, R_MED_BTN, R_ROW, R_TOGGLE_BTN, TAB_H,
    Theme,
};

/// Computed geometry for a single rendered tab inside the top tab bar.
#[derive(Debug, Clone)]
pub(crate) struct RenderedTabLayout {
    pub index: usize,
    pub rect: Rect,
    pub close_rect: Rect,
    pub title: String,
    pub agent: AgentKind,
    pub focused: bool,
    pub status: SessionStatus,
    pub branch_count: Option<u8>,
    pub clipped: bool,
    pub title_w: f32,
    pub branch_extra: f32,
    pub status_dot_extra: f32,
}

/// Complete computed hit-test and drawing layout for the top tab bar.
#[derive(Debug, Clone)]
pub(crate) struct TabBarLayout {
    pub tabs: Vec<RenderedTabLayout>,
    pub new_tab: Rect,
    pub info_icon_x: f32,
    pub show_info: bool,
    pub window_buttons: WindowButtonRects,
}

fn tab_has_status_dot(status: SessionStatus, unread: bool) -> bool {
    matches!(
        status,
        SessionStatus::Error(_) | SessionStatus::NotFound | SessionStatus::WaitingApproval
    ) || (matches!(
        status,
        SessionStatus::Finished | SessionStatus::ExitedUnknown
    ) && unread)
}

const TAB_MAX_W: f32 = 220.0;
const TAB_MIN_W: f32 = 150.0;
const TAB_GAP: f32 = 10.0;
/// Room the focused tab keeps while the others shrink.
const TAB_FOCUSED_MIN_W: f32 = 190.0;

/// Share `budget` between tabs: when everything fits they keep their natural width; otherwise the
/// focused tab keeps up to `TAB_FOCUSED_MIN_W` and the rest water-fill what is left (>= `TAB_MIN_W`).
fn fit_tab_widths(natural: &[f32], focused: Option<usize>, budget: f32) -> Vec<f32> {
    let n = natural.len();
    if n == 0 || natural.iter().sum::<f32>() <= budget {
        return natural.to_vec();
    }
    let mut w = natural.to_vec();
    let mut fixed = vec![false; n];
    if let Some(f) = focused {
        let want = natural[f].min(TAB_FOCUSED_MIN_W);
        if budget - want >= TAB_MIN_W * (n - 1) as f32 {
            fixed[f] = true;
            w[f] = want;
        }
    }
    loop {
        let used: f32 = (0..n).filter(|&i| fixed[i]).map(|i| w[i]).sum();
        let free: Vec<usize> = (0..n).filter(|&i| !fixed[i]).collect();
        if free.is_empty() {
            break;
        }
        let share = ((budget - used) / free.len() as f32).max(TAB_MIN_W);
        if let Some(&i) = free.iter().find(|&&i| natural[i] <= share) {
            fixed[i] = true;
            w[i] = natural[i];
        } else {
            for &i in &free {
                w[i] = share;
            }
            break;
        }
    }
    w
}

/// Compute exact tab, close-button, `+`, info-hint, and window-button rectangles for `state`.
pub(crate) fn compute_tab_bar_layout<M: TextMeasure>(
    measurer: &mut M,
    rect: Rect,
    state: &UiState,
) -> TabBarLayout {
    let tab_y = rect.y + (rect.h - TAB_H) * 0.5;
    let window_buttons = window_button_rects(rect);

    let info_text = "Kapatmak oturumu durdurmaz";
    let info_tw = measurer.text_width(info_text, FONT_SMALL, FontFamily::Ui, Weight::Regular);
    let info_right = window_buttons.group.x - 12.0;
    let info_icon_x = info_right - info_tw - 6.0 - 14.0;
    let show_info = info_icon_x > rect.x + 220.0;

    let tabs_limit_x = if show_info {
        info_icon_x - 16.0 - 32.0 - 10.0
    } else {
        window_buttons.group.x - 12.0 - 32.0 - 10.0
    };

    // Tabs behave like a browser's: every tab is capped at `TAB_MAX_W`, and when they do not all fit
    // they shrink together (the focused tab keeps more room). If even the minimum width does not fit,
    // a window of tabs that always contains the focused one is shown (the rest stay in the sidebar).
    struct TabSpec {
        idx: usize,
        session_id: String,
        title: String,
        agent: AgentKind,
        status: SessionStatus,
        branch_count: Option<u8>,
        focused: bool,
        title_w: f32,
        branch_extra: f32,
        status_dot_extra: f32,
        natural_w: f32,
    }
    let mut specs: Vec<TabSpec> = Vec::with_capacity(state.open_tabs.len());
    for (idx, session_id) in state.open_tabs.iter().enumerate() {
        let entry = state.session_by_id(session_id);
        let title = entry
            .map(|e| e.title.clone())
            .unwrap_or_else(|| session_id.clone());
        let agent = entry.map_or(AgentKind::Shell, |e| e.agent);
        let status = entry.map_or(SessionStatus::Idle, |e| e.status);
        let unread = entry.is_some_and(|e| e.unread);
        let branch_count = entry.and_then(|e| (e.branch_count > 0).then_some(e.branch_count));
        let focused = state.active_session.as_deref() == Some(session_id.as_str());

        let weight = if focused {
            Weight::Bold
        } else {
            Weight::Regular
        };
        let title_w = measurer.text_width(&title, FONT_BODY, FontFamily::Ui, weight);
        let branch_extra = if let Some(n) = branch_count {
            let nw =
                measurer.text_width(&n.to_string(), FONT_SMALL, FontFamily::Ui, Weight::Regular);
            8.0 + 11.0 + 3.0 + nw
        } else {
            0.0
        };
        let status_dot_extra = if tab_has_status_dot(status, unread) {
            12.0
        } else {
            0.0
        };
        let natural_w = 4.0
            + 8.0
            + 14.0
            + 8.0
            + status_dot_extra
            + title_w
            + branch_extra
            + 6.0
            + 2.0
            + 24.0
            + 5.0
            + 2.0;
        specs.push(TabSpec {
            idx,
            session_id: session_id.clone(),
            title,
            agent,
            status,
            branch_count,
            focused,
            title_w,
            branch_extra,
            status_dot_extra,
            natural_w,
        });
    }

    let avail = (tabs_limit_x - rect.x).max(0.0);
    let max_fit = (((avail + TAB_GAP) / (TAB_MIN_W + TAB_GAP)).floor() as usize).max(1);
    let focused_pos = specs.iter().position(|t| t.focused);
    let start = if specs.len() <= max_fit {
        0
    } else {
        match focused_pos {
            Some(p) if p >= max_fit => p + 1 - max_fit,
            _ => 0,
        }
    };
    let end = (start + max_fit).min(specs.len());
    let visible = &specs[start..end];
    let gaps = TAB_GAP * visible.len().saturating_sub(1) as f32;
    let widths = fit_tab_widths(
        &visible
            .iter()
            .map(|t| t.natural_w.min(TAB_MAX_W))
            .collect::<Vec<_>>(),
        visible.iter().position(|t| t.focused),
        (avail - gaps).max(0.0),
    );

    let mut rendered = Vec::with_capacity(visible.len());
    let mut tx = rect.x;
    for (spec, base_w) in visible.iter().zip(widths) {
        let clipped = base_w + 0.5 < spec.natural_w;
        let tab_w = if let Some(anim) = state.motion.tab_anims.get(&spec.session_id) {
            (base_w * anim.width_factor.clamp(0.15, 1.0)).max(24.0)
        } else {
            base_w
        };
        let tab_rect = Rect::new(tx, tab_y, tab_w, TAB_H);
        let close_rect = Rect::new(
            tab_rect.x + tab_rect.w - 5.0 - 24.0,
            tab_rect.y + (tab_rect.h - 24.0) * 0.5,
            24.0,
            24.0,
        );

        rendered.push(RenderedTabLayout {
            index: spec.idx,
            rect: tab_rect,
            close_rect,
            title: spec.title.clone(),
            agent: spec.agent,
            focused: spec.focused,
            status: spec.status,
            branch_count: spec.branch_count,
            clipped,
            title_w: spec.title_w,
            branch_extra: spec.branch_extra,
            status_dot_extra: spec.status_dot_extra,
        });
        tx += tab_w + TAB_GAP;
    }

    // Reserve brief shrinking width for any closing tab ghosts so neighboring tabs glide cleanly.
    for ghost in &state.motion.closing_tabs {
        if ghost.width_factor > 0.02 {
            let gw = (ghost.full_width * ghost.width_factor).max(0.0);
            if gw > 1.0 {
                tx += gw + 10.0 * ghost.width_factor;
            }
        }
    }

    let plus_y = rect.y + (rect.h - 32.0) * 0.5;
    let new_tab = Rect::new(tx.min(tabs_limit_x), plus_y, 32.0, 32.0);

    TabBarLayout {
        tabs: rendered,
        new_tab,
        info_icon_x,
        show_info,
        window_buttons,
    }
}

/// Compute target `(x, width)` of the focused tab in `tab_bar` (used to drive the sliding spring).
pub fn active_tab_rect(rect: Rect, state: &UiState) -> Option<(f32, f32)> {
    let mut approx = ApproxMeasure;
    let tl = compute_tab_bar_layout(&mut approx, rect, state);
    tl.tabs
        .iter()
        .find(|t| t.focused)
        .map(|t| (t.rect.x, t.rect.w))
}

/// Draw the live Phase 4 tab bar directly from [`UiState`], including status indicator dots
/// (soft rose dot for errors/not-found, amber for approval, mint for finished+unread) and
/// public window control rectangles.
pub fn draw_tab_bar_live(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    state: &UiState,
) {
    let c = &theme.colors;
    let layout = compute_tab_bar_layout(painter, rect, state);

    // Window controls from shared `window_button_rects` (unified theme tokens + press spring)
    let btns = [
        ("win-minimize", layout.window_buttons.minimize, HitTarget::WindowMinimize),
        ("win-maximize", layout.window_buttons.maximize, HitTarget::WindowMaximize),
        ("win-close", layout.window_buttons.close, HitTarget::WindowClose),
    ];
    for (index, (icon, b, target)) in btns.into_iter().enumerate() {
        let im = state.motion.interaction(&target);
        let amount = state.window_button_hover[index].max(im.hover).clamp(0.0, 1.0);
        let pressed_amt = if state.window_button_pressed[index] {
            im.press.max(1.0)
        } else {
            im.press.clamp(0.0, 1.0)
        };
        let btn_rect = Rect::new(b.x + 2.0, b.y + 2.0, b.w - 4.0, b.h - 4.0);
        let vis = interactive_rect(
            btn_rect,
            InteractiveMotion {
                hover: amount,
                press: pressed_amt,
            },
            0.0,
        );
        if amount > 0.005 || pressed_amt > 0.005 {
            let hover_tone = if index == 2 { c.err_gul } else { c.hover_yuzey };
            let press_tone = if index == 2 {
                lerp_rgba(c.err_gul, c.press_yuzey, 0.25)
            } else {
                c.press_yuzey
            };
            let bg = interactive_fill_color(
                c.bg_zemin,
                hover_tone,
                press_tone,
                InteractiveMotion {
                    hover: amount,
                    press: pressed_amt,
                },
            );
            fill_rect(dl, vis, bg, R_MED_BTN);
        }
        let size = 12.0 * (1.0 + amount * 0.05 * (1.0 - pressed_amt));
        let icon_color = if index == 2 && amount > 0.65 {
            lerp_rgba(c.text_soluk, c.on_danger, ((amount - 0.65) / 0.35).clamp(0.0, 1.0))
        } else {
            lerp_rgba(c.text_soluk, c.text_baslik, amount)
        };
        draw_icon(
            dl,
            icon,
            vis.x + (vis.w - size) * 0.5,
            vis.y + (vis.h - size) * 0.5,
            size,
            Some(icon_color),
        );
    }

    if layout.show_info {
        draw_icon(
            dl,
            "info",
            layout.info_icon_x,
            rect.y + (rect.h - 14.0) * 0.5,
            14.0,
            Some(c.text_en_soluk),
        );
        draw_text_centered(
            dl,
            painter,
            "Kapatmak oturumu durdurmaz",
            layout.info_icon_x + 14.0 + 6.0,
            rect.y,
            rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            None,
        );
    }

    // First pass: passive tab backgrounds + spring-sliding active tab highlight pill!
    let sliding_pill = state.motion.active_tab_pill;
    let tab_y = rect.y + (rect.h - TAB_H) * 0.5;
    for tab in &layout.tabs {
        let sid = state.open_tabs.get(tab.index).map(String::as_str).unwrap_or("");
        let tab_opacity = state
            .motion
            .tab_anims
            .get(sid)
            .map_or(1.0, |a| a.opacity.clamp(0.0, 1.0));
        if tab_opacity < 0.999 {
            dl.push(Command::Opacity(tab_opacity));
        }
        let tab_im = state.motion.interaction(&HitTarget::Tab(tab.index));
        let tab_vis = interactive_rect(
            tab.rect,
            InteractiveMotion {
                hover: 0.0,
                press: tab_im.press,
            },
            0.0,
        );
        if tab.focused && sliding_pill.is_none() {
            let bg = interactive_fill_color(c.bg_yuzey_arti, c.hover_yuzey, c.press_yuzey, tab_im);
            fill_rect_shadow(
                dl,
                tab_vis,
                bg,
                R_ROW,
                (0.0, 3.0, 4.0, c.shadow_soft),
            );
        } else if !tab.focused {
            let _ = draw_interactive_surface(
                dl,
                theme,
                tab.rect,
                R_ROW,
                c.bg_blok,
                c.hover_yuzey,
                c.press_yuzey,
                c.hover_border,
                tab_im,
                0.0,
                false,
            );
        } else {
            fill_rect(dl, tab.rect, c.bg_blok, R_ROW);
        }
        if tab_opacity < 0.999 {
            dl.push(Command::Opacity(1.0));
        }
    }

    // Spring-sliding active tab highlight pill (glides smoothly across tab boundaries!)
    if let Some((px, pw)) = sliding_pill
        && layout.tabs.iter().any(|t| t.focused)
        && pw > 4.0
    {
        let pill_rect = Rect::new(px, tab_y, pw, TAB_H);
        fill_rect_shadow(
            dl,
            pill_rect,
            c.bg_yuzey_arti,
            R_ROW,
            (0.0, 3.0, 4.0, c.shadow_soft),
        );
    }

    // Second pass: tab contents (icons, status dots, titles, close buttons)
    for tab in &layout.tabs {
        let tab_rect = tab.rect;
        let sid = state.open_tabs.get(tab.index).map(String::as_str).unwrap_or("");
        let tab_opacity = state
            .motion
            .tab_anims
            .get(sid)
            .map_or(1.0, |a| a.opacity.clamp(0.0, 1.0));
        if tab_opacity < 0.999 {
            dl.push(Command::Opacity(tab_opacity));
            dl.push(Command::PushClip(tab_rect));
        }

        let icon_cx = tab_rect.x + 12.0 + 7.0;
        let icon_cy = tab_rect.y + tab_rect.h * 0.5;
        draw_agent_icon_centered(dl, theme, tab.agent, icon_cx, icon_cy, 14.0);

        let mut title_x = tab_rect.x + 12.0 + 14.0 + 8.0;
        if tab.status_dot_extra > 0.0 {
            let dot_col = match tab.status {
                SessionStatus::Error(_) | SessionStatus::NotFound => c.err_gul,
                SessionStatus::WaitingApproval => c.warn_kehribar,
                _ => c.accent_nane,
            };
            fill_circle(dl, title_x + 3.0, icon_cy, 6.0, dot_col);
            title_x += tab.status_dot_extra;
        }

        // Close button (with soft rounded hover/press pill)
        if tab_rect.w >= 56.0 {
            let close_im = state.motion.interaction(&HitTarget::TabClose(tab.index));
            let close_vis = if close_im.hover > 0.01 || close_im.press > 0.01 {
                draw_interactive_surface(
                    dl,
                    theme,
                    tab.close_rect,
                    R_BADGE,
                    if tab.focused { c.bg_yuzey_arti } else { c.bg_blok },
                    c.hover_yuzey,
                    c.press_yuzey,
                    c.hover_border,
                    close_im,
                    0.0,
                    false,
                )
            } else {
                tab.close_rect
            };
            let icon_s = 10.0 * (1.0 + 0.05 * close_im.hover * (1.0 - close_im.press.clamp(0.0, 1.0)));
            draw_icon(
                dl,
                "tab-close",
                close_vis.x + (close_vis.w - icon_s) * 0.5,
                close_vis.y + (close_vis.h - icon_s) * 0.5,
                icon_s,
                Some(lerp_rgba(c.text_en_soluk, c.text_baslik, close_im.hover)),
            );
        }

        let title_max_w = (tab.close_rect.x - 2.0 - 6.0 - tab.branch_extra - title_x).max(20.0);
        let weight = if tab.focused {
            Weight::Bold
        } else {
            Weight::Regular
        };
        let text_color = if tab.status == SessionStatus::ClosedTab {
            c.text_en_soluk
        } else if tab.focused {
            c.text_baslik
        } else {
            c.text_soluk
        };
        if tab_rect.w >= 48.0 {
            draw_text_centered(
                dl,
                painter,
                &tab.title,
                title_x,
                tab_rect.y,
                tab_rect.h,
                FONT_BODY,
                FontFamily::Ui,
                weight,
                text_color,
                TextAlign::Left,
                if tab.clipped || tab_opacity < 0.999 {
                    Some(title_max_w)
                } else {
                    None
                },
            );
        }

        if let Some(n) = tab.branch_count
            && tab_rect.w >= 90.0
        {
            let used_title_w = tab.title_w.min(title_max_w);
            let br_x = title_x + used_title_w + 8.0;
            draw_icon(
                dl,
                "branch",
                br_x,
                tab_rect.y + (tab_rect.h - 11.0) * 0.5,
                11.0,
                Some(c.text_en_soluk),
            );
            draw_text_centered(
                dl,
                painter,
                &n.to_string(),
                br_x + 11.0 + 3.0,
                tab_rect.y,
                tab_rect.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                c.text_en_soluk,
                TextAlign::Left,
                None,
            );
        }
        if tab_opacity < 0.999 {
            dl.push(Command::PopClip);
            dl.push(Command::Opacity(1.0));
        }
    }

    // Brief shrinking ghost pills for recently closed tabs
    if !state.motion.closing_tabs.is_empty() {
        let mut gx = layout
            .tabs
            .last()
            .map_or(rect.x, |t| t.rect.x + t.rect.w + 10.0);
        for ghost in &state.motion.closing_tabs {
            let gw = ghost.full_width * ghost.width_factor;
            if gw > 4.0 && ghost.opacity > 0.02 {
                let gr = Rect::new(gx, tab_y, gw, TAB_H);
                dl.push(Command::Opacity(ghost.opacity * 0.8));
                fill_rect(dl, gr, c.bg_blok, R_ROW);
                dl.push(Command::Opacity(1.0));
                gx += gw + 10.0 * ghost.width_factor;
            }
        }
    }

    // New tab "+" button (with smooth hover/press surface + subtle icon emphasis)
    let plus_im = state.motion.interaction(&HitTarget::NewTab);
    let plus_vis = if plus_im.hover > 0.01 || plus_im.press > 0.01 {
        draw_interactive_surface(
            dl,
            theme,
            layout.new_tab,
            R_MED_BTN,
            c.bg_zemin,
            c.hover_yuzey,
            c.press_yuzey,
            c.hover_border,
            plus_im,
            1.0,
            false,
        )
    } else {
        layout.new_tab
    };
    let plus_s = 15.0 * (1.0 + 0.05 * plus_im.hover * (1.0 - plus_im.press.clamp(0.0, 1.0)));
    draw_icon(
        dl,
        "plus",
        plus_vis.x + (plus_vis.w - plus_s) * 0.5,
        plus_vis.y + (plus_vis.h - plus_s) * 0.5,
        plus_s,
        Some(lerp_rgba(c.text_soluk, c.text_baslik, plus_im.hover)),
    );
}

/// Computed rectangles for the `"Code"` / `"Ministür"` view toggle in `session_header`.
#[derive(Debug, Clone, Copy)]
pub(crate) struct SessionHeaderToggleLayout {
    pub toggle_rect: Rect,
    pub code_rect: Rect,
    pub ministur_rect: Rect,
}

pub(crate) fn compute_session_header_toggle<M: TextMeasure>(
    measurer: &mut M,
    rect: Rect,
) -> SessionHeaderToggleLayout {
    let code_w = measurer.text_width("Code", FONT_SMALL, FontFamily::Ui, Weight::Bold) + 24.0;
    let min_w = measurer.text_width("Ministür", FONT_SMALL, FontFamily::Ui, Weight::Bold) + 24.0;
    let toggle_w = 3.0 + code_w + 2.0 + min_w + 3.0;
    let toggle_rect = Rect::new(rect.x + rect.w - 6.0 - toggle_w, rect.y, toggle_w, 32.0);
    let code_rect = Rect::new(toggle_rect.x + 3.0, toggle_rect.y + 3.0, code_w, 26.0);
    let ministur_rect = Rect::new(
        code_rect.x + code_rect.w + 2.0,
        toggle_rect.y + 3.0,
        min_w,
        26.0,
    );
    SessionHeaderToggleLayout {
        toggle_rect,
        code_rect,
        ministur_rect,
    }
}

/// Floating rounded-rectangle tabs bar with info hint and frameless window controls (`Main.dc.html:128-155`).
pub fn draw_tab_bar(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    tabs: &[TabItem],
) {
    let c = &theme.colors;
    let tab_y = rect.y + (rect.h - TAB_H) * 0.5;

    // Right side first: window controls from shared helper
    let wb = window_button_rects(rect);
    let win_start_x = wb.group.x;
    for (icon, b) in [
        ("win-minimize", wb.minimize),
        ("win-maximize", wb.maximize),
        ("win-close", wb.close),
    ] {
        draw_icon(
            dl,
            icon,
            b.x + (b.w - 12.0) * 0.5,
            b.y + (b.h - 12.0) * 0.5,
            12.0,
            Some(c.text_soluk),
        );
    }

    // Info text left of window controls
    let info_text = "Kapatmak oturumu durdurmaz";
    let info_tw = measure_width(
        painter,
        info_text,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    );
    let info_right = win_start_x - 12.0;
    let info_icon_x = info_right - info_tw - 6.0 - 14.0;
    draw_icon(
        dl,
        "info",
        info_icon_x,
        rect.y + (rect.h - 14.0) * 0.5,
        14.0,
        Some(c.text_en_soluk),
    );
    draw_text_centered(
        dl,
        painter,
        info_text,
        info_icon_x + 14.0 + 6.0,
        rect.y,
        rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Left,
        None,
    );

    // Available width for floating tabs + "+" button
    let tabs_limit_x = info_icon_x - 16.0 - 32.0 - 10.0;
    let mut tx = rect.x;
    for tab in tabs {
        let weight = if tab.focused {
            Weight::Bold
        } else {
            Weight::Regular
        };
        let title_w = measure_width(painter, &tab.title, FONT_BODY, FontFamily::Ui, weight);
        let branch_extra = if let Some(n) = tab.branch_count {
            // Canvas specifies weight 500; rounded explicitly to 400 (`Weight::Regular`) to stay
            // subordinate to the 600 focused tab title and match sidebar branch badges.
            let nw = measure_width(
                painter,
                &n.to_string(),
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
            );
            8.0 + 11.0 + 3.0 + nw
        } else {
            0.0
        };
        // padding left 4 + inner left 8 + icon 14 + gap 8 + title + branch + inner right 6 + gap 2 + close 24 + padding right 5
        let natural_w =
            4.0 + 8.0 + 14.0 + 8.0 + title_w + branch_extra + 6.0 + 2.0 + 24.0 + 5.0 + 2.0;
        let max_avail = (tabs_limit_x - tx).max(0.0);
        if max_avail < 110.0 {
            break;
        }
        let clipped = max_avail < natural_w;
        let tab_w = natural_w.min(max_avail);
        let tab_rect = Rect::new(tx, tab_y, tab_w, TAB_H);

        if tab.focused {
            fill_rect_shadow(
                dl,
                tab_rect,
                c.bg_yuzey_arti,
                R_ROW,
                (0.0, 3.0, 4.0, c.shadow_soft),
            );
        } else {
            fill_rect(dl, tab_rect, c.bg_blok, R_ROW);
        }

        // AI icon (14px)
        let icon_cx = tab_rect.x + 12.0 + 7.0;
        let icon_cy = tab_rect.y + tab_rect.h * 0.5;
        draw_ai_icon_centered(dl, theme, tab.provider, icon_cx, icon_cy, 14.0);

        // Close button (24x24, icon 10px)
        let close_x = tab_rect.x + tab_rect.w - 5.0 - 24.0;
        draw_icon(
            dl,
            "tab-close",
            close_x + 7.0,
            tab_rect.y + (tab_rect.h - 10.0) * 0.5,
            10.0,
            Some(c.text_en_soluk),
        );

        let title_x = tab_rect.x + 12.0 + 14.0 + 8.0;
        let title_max_w = (close_x - 2.0 - 6.0 - branch_extra - title_x).max(20.0);
        let text_color = if tab.focused {
            c.text_baslik
        } else {
            c.text_soluk
        };
        draw_text_centered(
            dl,
            painter,
            &tab.title,
            title_x,
            tab_rect.y,
            tab_rect.h,
            FONT_BODY,
            FontFamily::Ui,
            weight,
            text_color,
            TextAlign::Left,
            if clipped { Some(title_max_w) } else { None },
        );

        if let Some(n) = tab.branch_count {
            let used_title_w = title_w.min(title_max_w);
            let br_x = title_x + used_title_w + 8.0;
            draw_icon(
                dl,
                "branch",
                br_x,
                tab_rect.y + (tab_rect.h - 11.0) * 0.5,
                11.0,
                Some(c.text_en_soluk),
            );
            draw_text_centered(
                dl,
                painter,
                &n.to_string(),
                br_x + 11.0 + 3.0,
                tab_rect.y,
                tab_rect.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                c.text_en_soluk,
                TextAlign::Left,
                None,
            );
        }

        tx += tab_w + 10.0;
    }

    // New tab "+" button (32x32)
    let plus_y = rect.y + (rect.h - 32.0) * 0.5;
    draw_icon(
        dl,
        "plus",
        tx + (32.0 - 15.0) * 0.5,
        plus_y + (32.0 - 15.0) * 0.5,
        15.0,
        Some(c.text_soluk),
    );
}

pub(crate) fn session_header_mcp_label(mcp_count: usize) -> String {
    if mcp_count > 0 {
        format!("MCP · {mcp_count}")
    } else {
        "MCP".into()
    }
}

pub(crate) fn resolve_mcp_badge(
    mcp_count: Option<usize>,
    mcp_badge: Option<&McpBadgeState>,
) -> Option<McpBadgeState> {
    if let Some(badge) = mcp_badge {
        return Some(badge.clone());
    }
    let count = mcp_count?;
    Some(McpBadgeState {
        label: session_header_mcp_label(count),
        tone: if count > 0 {
            McpBadgeTone::Active
        } else {
            McpBadgeTone::Neutral
        },
    })
}

pub(crate) fn compute_session_header_mcp_button<M: TextMeasure>(
    measurer: &mut M,
    rect: Rect,
    mcp_count: Option<usize>,
    mcp_badge: Option<&McpBadgeState>,
) -> Option<Rect> {
    let badge = resolve_mcp_badge(mcp_count, mcp_badge)?;
    let toggle = compute_session_header_toggle(measurer, rect);
    let w = measurer.text_width(&badge.label, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 20.0;
    let h = 26.0;
    let x = toggle.toggle_rect.x - 10.0 - w;
    let y = rect.y + (rect.h - h) * 0.5;
    Some(Rect::new(x, y, w, h))
}

/// Session metadata bar: title, project/path, mini context ring, RAM, Code/Ministür switch (`Main.dc.html:157-168`).
pub fn draw_session_header(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    data: &SessionHeaderData,
) {
    draw_session_header_live(dl, painter, theme, rect, data, None, None, None);
}

/// Live session metadata bar with optional per-session `"MCP"` pill button (Claude sessions only)
/// and spring-sliding Code/Ministür toggle thumb + smooth context ring.
#[allow(clippy::too_many_arguments)]
pub(crate) fn draw_session_header_live(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    data: &SessionHeaderData,
    mcp_count: Option<usize>,
    mcp_badge: Option<&McpBadgeState>,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let mut lx = rect.x + 6.0;

    if !data.title.is_empty() {
        draw_text_centered(
            dl,
            painter,
            &data.title,
            lx,
            rect.y,
            rect.h,
            FONT_SESSION_TITLE,
            FontFamily::Ui,
            Weight::Bold,
            c.text_baslik,
            TextAlign::Left,
            None,
        );
        lx += measure_width(
            painter,
            &data.title,
            FONT_SESSION_TITLE,
            FontFamily::Ui,
            Weight::Bold,
        ) + 14.0;
    }

    // Right side first: View toggle ("Code" | "Ministür") with spring-sliding thumb!
    let toggle_layout = compute_session_header_toggle(painter, rect);
    let toggle_rect = toggle_layout.toggle_rect;
    fill_rect(dl, toggle_rect, c.bg_kuyu, R_MED_BTN);

    let code_rect = toggle_layout.code_rect;
    let min_rect = toggle_layout.ministur_rect;
    let code_im = motion
        .map(|m| m.interaction(&HitTarget::ThemeToggle(ViewMode::Code)))
        .unwrap_or(InteractiveMotion::REST);
    let min_im = motion
        .map(|m| m.interaction(&HitTarget::ThemeToggle(ViewMode::Ministur)))
        .unwrap_or(InteractiveMotion::REST);

    let code_active = data.view_mode == ViewMode::Code;
    // Subtle hover pill under inactive half before sliding thumb arrives
    if !code_active && (code_im.hover > 0.01 || code_im.press > 0.01) {
        let vis = interactive_rect(code_rect, code_im, 0.0);
        fill_rect(
            dl,
            vis,
            interactive_fill_color(c.bg_kuyu, c.hover_yuzey, c.press_yuzey, code_im),
            R_TOGGLE_BTN,
        );
    }
    if code_active && (min_im.hover > 0.01 || min_im.press > 0.01) {
        let vis = interactive_rect(min_rect, min_im, 0.0);
        fill_rect(
            dl,
            vis,
            interactive_fill_color(c.bg_kuyu, c.hover_yuzey, c.press_yuzey, min_im),
            R_TOGGLE_BTN,
        );
    }

    let t = motion
        .and_then(|m| m.view_toggle_pos)
        .unwrap_or(if code_active { 0.0 } else { 1.0 })
        .clamp(0.0, 1.0);
    let active_im = if code_active { code_im } else { min_im };
    let thumb_base = Rect::new(
        lerp_f32(code_rect.x, min_rect.x, t),
        code_rect.y,
        lerp_f32(code_rect.w, min_rect.w, t),
        code_rect.h,
    );
    let thumb_rect = interactive_rect(
        thumb_base,
        InteractiveMotion {
            hover: 0.0,
            press: active_im.press,
        },
        0.0,
    );
    fill_rect(dl, thumb_rect, c.bg_yuzey_arti, R_TOGGLE_BTN);

    draw_text_centered(
        dl,
        painter,
        "Code",
        code_rect.x + code_rect.w * 0.5,
        code_rect.y,
        code_rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        if code_active {
            Weight::Bold
        } else {
            Weight::Regular
        },
        if code_active {
            c.text_baslik
        } else {
            lerp_rgba(c.text_soluk, c.text_baslik, code_im.hover)
        },
        TextAlign::Center,
        None,
    );
    draw_text_centered(
        dl,
        painter,
        "Ministür",
        min_rect.x + min_rect.w * 0.5,
        min_rect.y,
        min_rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        if !code_active {
            Weight::Bold
        } else {
            Weight::Regular
        },
        if !code_active {
            c.text_baslik
        } else {
            lerp_rgba(c.text_soluk, c.text_baslik, min_im.hover)
        },
        TextAlign::Center,
        None,
    );

    // Optional per-session MCP trigger pill (Claude sessions only)
    let left_of_toggle = if let Some(badge) = resolve_mcp_badge(mcp_count, mcp_badge) {
        let btn = compute_session_header_mcp_button(painter, rect, mcp_count, mcp_badge)
            .expect("mcp button rect");
        let mcp_im = motion
            .map(|m| m.interaction(&HitTarget::McpButton))
            .unwrap_or(InteractiveMotion::REST);
        let (base_bg, hover_bg, border_col, fg, bold) = match badge.tone {
            McpBadgeTone::Active => (
                c.accent_nane_zemin,
                c.accent_nane_zemin_arti,
                c.accent_nane,
                c.accent_nane_acik,
                true,
            ),
            McpBadgeTone::Starting => (
                c.bg_chip_aktif,
                c.hover_yuzey,
                c.accent_nane,
                c.text_baslik,
                true,
            ),
            McpBadgeTone::Warning => (
                c.warn_kehribar_zemin,
                c.warn_kehribar_dugme,
                c.warn_kehribar,
                c.warn_kehribar,
                true,
            ),
            McpBadgeTone::Neutral => (
                c.bg_kuyu,
                c.hover_yuzey,
                c.hover_border,
                lerp_rgba(c.text_soluk, c.text_baslik, mcp_im.hover),
                false,
            ),
        };
        let vis = draw_interactive_surface(
            dl,
            theme,
            btn,
            R_TOGGLE_BTN,
            base_bg,
            hover_bg,
            c.press_yuzey,
            border_col,
            mcp_im,
            1.0,
            false,
        );
        draw_text_centered(
            dl,
            painter,
            &badge.label,
            vis.x + vis.w * 0.5,
            vis.y,
            vis.h,
            FONT_SMALL,
            FontFamily::Ui,
            if bold { Weight::Bold } else { Weight::Regular },
            fg,
            TextAlign::Center,
            None,
        );
        btn.x
    } else {
        toggle_rect.x
    };

    // RAM label
    let ram_w = measure_width(
        painter,
        &data.ram,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    );
    let ram_x = left_of_toggle - 14.0 - ram_w;
    draw_text_centered(
        dl,
        painter,
        &data.ram,
        ram_x,
        rect.y,
        rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );

    // Context mini ring + "bağlam %64 kalan"
    let right_limit = ram_x - 14.0;
    let ctx_left = if let Some(pct) = data.context_pct {
        let prefix = "bağlam ";
        let pct_str = format!("%{pct}");
        let suffix = " kalan";
        let pw = measure_width(painter, prefix, FONT_SMALL, FontFamily::Ui, Weight::Regular);
        let nw = measure_width(painter, &pct_str, FONT_SMALL, FontFamily::Ui, Weight::Bold);
        let sw = measure_width(painter, suffix, FONT_SMALL, FontFamily::Ui, Weight::Regular);
        let total_w = 16.0 + 6.0 + pw + nw + sw;
        let sx = right_limit - total_w;

        draw_context_ring_smooth(
            dl,
            theme,
            sx + 8.0,
            rect.y + rect.h * 0.5,
            6.0,
            2.5,
            ContextRing::Known {
                remaining_pct: pct,
                stale: false,
            },
            motion.and_then(|m| m.header_ring_pct),
            1.0,
            false,
        );
        let tx = sx + 16.0 + 6.0;
        draw_text_centered(
            dl,
            painter,
            prefix,
            tx,
            rect.y,
            rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        draw_text_centered(
            dl,
            painter,
            &pct_str,
            tx + pw,
            rect.y,
            rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.text_govde,
            TextAlign::Left,
            None,
        );
        draw_text_centered(
            dl,
            painter,
            suffix,
            tx + pw + nw,
            rect.y,
            rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        sx
    } else {
        let unknown_text = "bağlam bilinmiyor";
        let uw = measure_width(
            painter,
            unknown_text,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
        );
        let sx = right_limit - (16.0 + 6.0 + uw);
        draw_context_ring(
            dl,
            theme,
            sx + 8.0,
            rect.y + rect.h * 0.5,
            6.0,
            2.0,
            ContextRing::Unknown,
            1.0,
            false,
        );
        draw_text_centered(
            dl,
            painter,
            unknown_text,
            sx + 16.0 + 6.0,
            rect.y,
            rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            None,
        );
        sx
    };

    // Project/path meta truncated before context indicator
    let meta_max_w = (ctx_left - 16.0 - lx).max(20.0);
    draw_text_centered(
        dl,
        painter,
        &data.meta,
        lx,
        rect.y,
        rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        Some(meta_max_w),
    );
}

#[cfg(test)]
mod tab_fit_tests {
    use super::*;

    #[test]
    fn long_titles_are_capped_and_tabs_shrink_together() {
        // Everything fits: natural widths are kept.
        assert_eq!(fit_tab_widths(&[120.0, 140.0], Some(0), 400.0), vec![120.0, 140.0]);
        // Three long tabs in a narrow bar: nobody exceeds the budget, nobody is below the minimum.
        let w = fit_tab_widths(&[220.0, 220.0, 220.0], Some(2), 500.0);
        assert!((w.iter().sum::<f32>() - 500.0).abs() < 1.0, "{w:?}");
        assert!(w.iter().all(|x| *x >= TAB_MIN_W - 0.1), "{w:?}");
        assert!(w[2] >= TAB_FOCUSED_MIN_W - 0.1, "focused tab keeps room: {w:?}");
        // A short tab keeps its natural width and long ones share the rest.
        let w = fit_tab_widths(&[100.0, 220.0, 220.0], None, 400.0);
        assert!((w[0] - 100.0).abs() < 0.1, "{w:?}");
        assert!((w[1] - 150.0).abs() < 0.1 && (w[2] - 150.0).abs() < 0.1, "{w:?}");
    }

    #[test]
    fn the_focused_tab_stays_visible_when_not_all_tabs_fit() {
        let mut painter = ade_core::CpuPainter::new(64, 64, 1.0, env!("CARGO_MANIFEST_DIR").to_string() + "/../..");
        let mut state = crate::sample::ui_state_code();
        // 9 sessions with very long titles in a narrow tab bar.
        let template = state.sessions[0].clone();
        state.sessions.clear();
        state.open_tabs.clear();
        for i in 0..9 {
            let mut e = template.clone();
            e.id = format!("s{i}");
            e.title = format!("Çok uzun bir oturum başlığı numara {i} ve devamı burada");
            e.children.clear();
            state.open_tabs.push(e.id.clone());
            state.sessions.push(e);
        }
        state.active_session = Some("s8".into());
        let bar = Rect::new(310.0, 14.0, 760.0, 40.0);
        let layout = compute_tab_bar_layout(&mut painter, bar, &state);
        assert!(layout.tabs.iter().any(|t| t.focused), "focused tab must be drawn");
        let limit = layout.new_tab.x;
        for t in &layout.tabs {
            assert!(t.rect.x + t.rect.w <= limit + 0.5, "tab overflows the bar: {:?}", t.rect);
            assert!(t.rect.w <= TAB_MAX_W + 0.5);
        }
        assert!(layout.tabs.last().unwrap().index == 8);
    }
}
