use ade_core::{Command, CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::layout::{TextMeasure, WindowLayout, measure_width, wrap_text};
use crate::motion::{InteractiveMotion, UiMotionState, lerp_rgba};
use crate::primitives::{
    draw_icon, draw_interactive_surface, draw_text_centered, fill_circle, fill_rect,
    fill_rect_shadow, fill_rect_stroked,
};
use crate::sample::{GpuPromptData, McpPanelData, McpServerStatus};
use crate::theme::{
    FONT_BODY, FONT_MONO_SMALL, FONT_SESSION_TITLE, FONT_SMALL, R_BADGE, R_CARD, R_MED_BTN, R_ROW,
    R_SMALL_BTN, Theme,
};

const MCP_PANEL_MAX_VISIBLE_ROWS: usize = 7;

fn motion_of(motion: Option<&UiMotionState>, target: &HitTarget) -> InteractiveMotion {
    motion
        .map(|m| m.interaction(target))
        .unwrap_or(InteractiveMotion::REST)
}

/// Computed hit-test and draw geometry for the centered per-session MCP modal panel.
#[derive(Debug, Clone)]
pub struct McpPanelLayout {
    pub card: Rect,
    pub rows: Vec<(usize, Rect)>,
    pub save_btn: Rect,
    pub cancel_btn: Rect,
}

/// Compute exact logical rectangles for the per-session MCP panel geometrically centered inside
/// the full window (`layout.center_modal`), preserving margins on small/narrow viewports.
pub(crate) fn compute_mcp_panel_layout<M: TextMeasure>(
    measurer: &mut M,
    layout: &WindowLayout,
    data: &McpPanelData,
) -> McpPanelLayout {
    let desired_w = 480.0_f32;
    let max_card_w = (layout.width - 32.0).max(240.0);
    let est_w = desired_w.min(max_card_w);
    let pad = 16.0;
    let inner_w_est = (est_w - pad * 2.0).max(160.0);

    // Estimate wrapped subtitle lines deterministically via measurer.
    let approx_sub_w =
        measurer.text_width(&data.subtitle, FONT_SMALL, FontFamily::Ui, Weight::Regular);
    let sub_lines = ((approx_sub_w / inner_w_est).ceil().max(1.0) as usize).min(4);

    let visible_rows = data.servers.len().min(MCP_PANEL_MAX_VISIBLE_ROWS);
    let rows_h = if visible_rows == 0 {
        44.0
    } else {
        (visible_rows as f32) * 52.0
    };
    let header_and_sub_h = 14.0 + 22.0 + 6.0 + (sub_lines as f32) * 18.0 + 10.0;
    let footer_h = 6.0 + 18.0 + 12.0 + 32.0 + 14.0;
    let desired_h = header_and_sub_h + rows_h + footer_h;

    let card = layout.center_modal(desired_w, desired_h, 16.0, 16.0);

    let x = card.x + pad;
    let inner_w = (card.w - pad * 2.0).max(160.0);
    let mut y = card.y + header_and_sub_h;
    let btn_y = card.y + card.h - 14.0 - 32.0;
    let rows_bottom_limit = btn_y - 30.0;

    let mut rows = Vec::with_capacity(visible_rows);
    for idx in 0..visible_rows {
        if y + 46.0 > rows_bottom_limit {
            break;
        }
        rows.push((idx, Rect::new(x, y, inner_w, 46.0)));
        y += 52.0;
    }

    let save_w =
        measurer.text_width(&data.save_btn, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 28.0;
    let save_btn = Rect::new(x, btn_y, save_w, 32.0);
    let cancel_w = measurer.text_width(
        &data.cancel_btn,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    ) + 24.0;
    let cancel_btn = Rect::new(save_btn.x + save_btn.w + 8.0, btn_y, cancel_w, 32.0);

    McpPanelLayout {
        card,
        rows,
        save_btn,
        cancel_btn,
    }
}

/// Bottom-right GPU prompt notification (`PLAN.md:28`, `MIMARI.md:44`).
pub fn draw_gpu_notification(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    data: &GpuPromptData,
) {
    let c = &theme.colors;
    fill_rect_shadow(
        dl,
        rect,
        c.bg_yuzey,
        R_CARD,
        (0.0, 6.0, 10.0, c.shadow_popover),
    );

    let pad = 16.0;
    let inner_w = rect.w - pad * 2.0;
    let mut y = rect.y + 14.0;

    // Header badge icon + title
    draw_icon(dl, "info", rect.x + pad, y + 3.0, 15.0, Some(c.accent_nane));
    let title_x = rect.x + pad + 15.0 + 9.0;
    let title_w = (inner_w - 24.0).max(120.0);
    for line in wrap_text(
        painter,
        &data.title,
        title_w,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
    ) {
        draw_text_centered(
            dl,
            painter,
            &line,
            title_x,
            y,
            20.0,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Bold,
            c.text_baslik,
            TextAlign::Left,
            None,
        );
        y += 20.0;
    }

    y += 6.0;
    for line in wrap_text(
        painter,
        &data.note,
        title_w,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    ) {
        draw_text_centered(
            dl,
            painter,
            &line,
            title_x,
            y,
            18.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        y += 18.0;
    }

    // Actions: "GPU'yu aç" (primary mint) · "Açma" (surface+) · "Bir daha sorma" (muted link)
    let btn_y = rect.y + rect.h - 14.0 - 32.0;
    let accept_w = measure_width(
        painter,
        &data.accept_btn,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
    ) + 28.0;
    let accept_rect = Rect::new(title_x, btn_y, accept_w, 32.0);
    fill_rect(dl, accept_rect, c.accent_nane_zemin, R_MED_BTN);
    draw_text_centered(
        dl,
        painter,
        &data.accept_btn,
        accept_rect.x + accept_rect.w * 0.5,
        accept_rect.y,
        accept_rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.accent_nane_acik,
        TextAlign::Center,
        None,
    );

    let decline_w = measure_width(
        painter,
        &data.decline_btn,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    ) + 24.0;
    let decline_rect = Rect::new(accept_rect.x + accept_rect.w + 8.0, btn_y, decline_w, 32.0);
    fill_rect(dl, decline_rect, c.bg_yuzey_arti, R_MED_BTN);
    draw_text_centered(
        dl,
        painter,
        &data.decline_btn,
        decline_rect.x + decline_rect.w * 0.5,
        decline_rect.y,
        decline_rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_govde,
        TextAlign::Center,
        None,
    );

    draw_text_centered(
        dl,
        painter,
        &data.never_btn,
        rect.x + rect.w - pad,
        btn_y,
        32.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Right,
        None,
    );
}

/// Per-session MCP selection panel ("MCP belleği" card from `PLAN.md:19`).
pub fn draw_mcp_panel(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    data: &McpPanelData,
) {
    draw_mcp_panel_animated(dl, painter, theme, rect, data, None);
}

/// Per-session MCP selection panel with smooth hover/press feedback on server rows and buttons.
pub fn draw_mcp_panel_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    data: &McpPanelData,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    fill_rect_shadow(
        dl,
        rect,
        c.bg_yuzey,
        R_CARD,
        (0.0, 6.0, 10.0, c.shadow_popover),
    );

    let pad = 16.0;
    let x = rect.x + pad;
    let w = rect.w - pad * 2.0;
    let mut y = rect.y + 14.0;

    // Header: "MCP belleği" + session pill
    draw_icon(dl, "ram", x, y + 3.0, 16.0, Some(c.accent_nane));
    draw_text_centered(
        dl,
        painter,
        &data.title,
        x + 16.0 + 8.0,
        y,
        22.0,
        FONT_SESSION_TITLE,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        None,
    );

    let pill_w = measure_width(
        painter,
        &data.session_name,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    ) + 14.0;
    let pill_rect = Rect::new(x + w - pill_w, y, pill_w, 22.0);
    fill_rect(dl, pill_rect, c.bg_kuyu, R_BADGE);
    draw_text_centered(
        dl,
        painter,
        &data.session_name,
        pill_rect.x + pill_rect.w * 0.5,
        pill_rect.y,
        pill_rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Center,
        None,
    );
    y += 22.0 + 6.0;

    // Subtitle
    for line in wrap_text(
        painter,
        &data.subtitle,
        w,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    ) {
        draw_text_centered(
            dl,
            painter,
            &line,
            x,
            y,
            18.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        y += 18.0;
    }
    y += 10.0;

    // Server rows (or quiet empty state)
    let mut total_selected_mb: u32 = 0;
    let mut selected_count: usize = 0;
    for srv in &data.servers {
        if srv.enabled {
            total_selected_mb += srv.ram_mb;
            selected_count += 1;
        }
    }

    let btn_y = rect.y + rect.h - 14.0 - 32.0;
    let rows_bottom_limit = btn_y - 30.0;

    if data.servers.is_empty() {
        let empty_rect = Rect::new(x, y, w, 40.0);
        fill_rect(dl, empty_rect, c.bg_blok, R_ROW);
        draw_text_centered(
            dl,
            painter,
            "Yapılandırılmış MCP sunucusu bulunamadı",
            empty_rect.x + 12.0,
            empty_rect.y,
            empty_rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            Some(empty_rect.w - 24.0),
        );
        y += 46.0;
    } else {
        for (idx, srv) in data.servers.iter().take(MCP_PANEL_MAX_VISIBLE_ROWS).enumerate() {
            if y + 46.0 > rows_bottom_limit {
                break;
            }
            let row_rect = Rect::new(x, y, w, 46.0);
            let row_bg = if srv.enabled {
                c.bg_odak_satir
            } else {
                c.bg_blok
            };
            let im = motion_of(motion, &HitTarget::McpServerToggle(idx));
            let vis = draw_interactive_surface(
                dl,
                theme,
                row_rect,
                R_ROW,
                row_bg,
                c.hover_yuzey,
                c.press_yuzey,
                if srv.enabled { c.accent_nane } else { c.hover_border },
                im,
                0.0,
                false,
            );

            // Checkbox (16x16)
            let cb = Rect::new(vis.x + 12.0, vis.y + 15.0, 16.0, 16.0);
            if srv.enabled {
                fill_rect(dl, cb, c.accent_nane, 5.0);
                // Checkmark lines in dark badge foreground
                dl.push(Command::Line {
                    x1: cb.x + 4.0,
                    y1: cb.y + 8.3,
                    x2: cb.x + 6.8,
                    y2: cb.y + 11.2,
                    width: 1.8,
                    color: c.badge_ustu,
                });
                dl.push(Command::Line {
                    x1: cb.x + 6.8,
                    y1: cb.y + 11.2,
                    x2: cb.x + 12.2,
                    y2: cb.y + 5.2,
                    width: 1.8,
                    color: c.badge_ustu,
                });
            } else {
                fill_rect_stroked(dl, cb, c.bg_kuyu, 5.0, c.state_bilinmiyor, 1.5);
            }

            // Right-aligned status indicator dot/label (+ optional measured RAM pill)
            let mut text_right = vis.x + vis.w - 12.0;
            if srv.ram_mb > 0 {
                let ram_txt = format!("~{} MB", srv.ram_mb);
                let heavy = srv.ram_mb >= 200;
                let ram_w =
                    measure_width(painter, &ram_txt, FONT_SMALL, FontFamily::Ui, Weight::Bold)
                        + 12.0;
                let ram_rect = Rect::new(
                    text_right - ram_w,
                    vis.y + (vis.h - 20.0) * 0.5,
                    ram_w,
                    20.0,
                );
                fill_rect(
                    dl,
                    ram_rect,
                    if heavy { c.warn_sari_zemin } else { c.bg_kuyu },
                    R_BADGE,
                );
                draw_text_centered(
                    dl,
                    painter,
                    &ram_txt,
                    ram_rect.x + ram_rect.w * 0.5,
                    ram_rect.y,
                    ram_rect.h,
                    FONT_SMALL,
                    FontFamily::Ui,
                    if heavy { Weight::Bold } else { Weight::Regular },
                    if heavy { c.warn_sari } else { c.text_soluk },
                    TextAlign::Center,
                    None,
                );
                text_right = ram_rect.x - 10.0;
            }
            if let Some(status_lbl) = srv.status.label_tr() {
                let (dot_col, txt_col) = match srv.status {
                    McpServerStatus::Active => (c.diff_ekle, c.diff_ekle),
                    McpServerStatus::Starting => (c.accent_nane, c.accent_nane),
                    McpServerStatus::NotRunning => (c.warn_kehribar, c.warn_kehribar),
                    McpServerStatus::PendingApply => (c.text_soluk, c.text_soluk),
                    McpServerStatus::Remote => (c.state_bilinmiyor, c.text_soluk),
                    McpServerStatus::NotSelected => (c.state_bilinmiyor, c.text_en_soluk),
                };
                let lbl_w = measure_width(
                    painter,
                    status_lbl,
                    FONT_SMALL - 1.0,
                    FontFamily::Ui,
                    if matches!(srv.status, McpServerStatus::Active | McpServerStatus::NotRunning) {
                        Weight::Bold
                    } else {
                        Weight::Regular
                    },
                );
                let dot_x = text_right - lbl_w - 11.0;
                fill_circle(dl, dot_x, vis.y + vis.h * 0.5, 6.0, dot_col);
                draw_text_centered(
                    dl,
                    painter,
                    status_lbl,
                    text_right,
                    vis.y,
                    vis.h,
                    FONT_SMALL - 1.0,
                    FontFamily::Ui,
                    if matches!(srv.status, McpServerStatus::Active | McpServerStatus::NotRunning) {
                        Weight::Bold
                    } else {
                        Weight::Regular
                    },
                    txt_col,
                    TextAlign::Right,
                    None,
                );
                text_right = dot_x - 10.0;
            } else {
                // Quiet unselected indicator dot on right edge for consistent visual rhythm
                fill_circle(
                    dl,
                    text_right - 3.0,
                    vis.y + vis.h * 0.5,
                    5.0,
                    c.line_bag,
                );
                text_right -= 14.0;
            }

            let tx = cb.x + cb.w + 10.0;
            let max_tw = (text_right - tx).max(60.0);
            draw_text_centered(
                dl,
                painter,
                &srv.name,
                tx,
                vis.y + 5.0,
                18.0,
                FONT_MONO_SMALL,
                FontFamily::Mono,
                if srv.enabled {
                    Weight::Bold
                } else {
                    Weight::Regular
                },
                if srv.enabled {
                    c.text_baslik
                } else {
                    lerp_rgba(c.text_govde, c.text_baslik, im.hover)
                },
                TextAlign::Left,
                Some(max_tw),
            );
            draw_text_centered(
                dl,
                painter,
                &srv.detail,
                tx,
                vis.y + 23.0,
                17.0,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                c.text_soluk,
                TextAlign::Left,
                Some(max_tw),
            );

            y += 46.0 + 6.0;
        }
    }

    // Summary + actions row (omit estimated MB when no measurement exists)
    let summary_y = (btn_y - 24.0).max(y + 4.0);
    let summary = if total_selected_mb > 0 {
        format!("Seçili: {selected_count} MCP · tahmini ~{total_selected_mb} MB")
    } else {
        format!("Seçili: {selected_count} MCP")
    };
    draw_text_centered(
        dl,
        painter,
        &summary,
        x,
        summary_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );

    let btn_y = rect.y + rect.h - 14.0 - 32.0;
    let save_w = measure_width(
        painter,
        &data.save_btn,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
    ) + 28.0;
    let save_rect = Rect::new(x, btn_y, save_w, 32.0);
    let save_im = motion_of(motion, &HitTarget::McpSave);
    let save_vis = draw_interactive_surface(
        dl,
        theme,
        save_rect,
        R_MED_BTN,
        c.accent_nane_zemin,
        c.accent_nane_zemin_arti,
        lerp_rgba(c.accent_nane_zemin, c.press_yuzey, 0.35),
        c.accent_nane,
        save_im,
        1.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        &data.save_btn,
        save_vis.x + save_vis.w * 0.5,
        save_vis.y,
        save_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.accent_nane_acik,
        TextAlign::Center,
        None,
    );

    let cancel_w = measure_width(
        painter,
        &data.cancel_btn,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    ) + 24.0;
    let cancel_rect = Rect::new(save_rect.x + save_rect.w + 8.0, btn_y, cancel_w, 32.0);
    let cancel_im = motion_of(motion, &HitTarget::McpCancel);
    let cancel_vis = draw_interactive_surface(
        dl,
        theme,
        cancel_rect,
        R_SMALL_BTN,
        c.bg_kuyu,
        c.hover_yuzey,
        c.press_yuzey,
        c.hover_border,
        cancel_im,
        1.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        &data.cancel_btn,
        cancel_vis.x + cancel_vis.w * 0.5,
        cancel_vis.y,
        cancel_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        lerp_rgba(c.text_soluk, c.text_baslik, cancel_im.hover),
        TextAlign::Center,
        None,
    );

    draw_text_centered(
        dl,
        painter,
        "--strict-mcp-config",
        x + w,
        btn_y,
        32.0,
        FONT_MONO_SMALL,
        FontFamily::Mono,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Right,
        None,
    );
}
