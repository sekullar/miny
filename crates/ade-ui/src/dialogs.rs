//! Floating dialogs, menus, status bars, settings panel, and notifications:
//! - Floating "Yeni oturum" picker (`Picker`) — window-centered
//! - Sidebar session-row context menu (`ContextMenu`) — cursor/button anchored
//! - Modal confirmation dialog (`Confirm`) — window-centered
//! - Compact 7-item Settings modal panel (`SettingsPanelData`) — window-centered
//! - Process exited / error restart strip (`exit_bar`)
//! - Bottom-right multi-line toast notification (`Toast`)

use ade_core::{CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::layout::{TextMeasure, WindowLayout, measure_width, wrap_text};
use crate::motion::{InteractiveMotion, UiMotionState, lerp_rgba};
use crate::primitives::{
    draw_agent_icon_centered, draw_caret, draw_focus_ring, draw_icon, draw_interactive_surface,
    draw_text_centered, fill_circle, fill_rect, fill_rect_shadow, fill_rect_stroked,
    interactive_fill_color, interactive_rect,
};
use crate::sample::ViewMode;
use crate::state::{
    AgentKind, Confirm, ContextMenu, FolderValidation, Picker, PickerFocus, QuotaDisplayMode,
    SessionEntry, SessionStatus, SettingsPanelData, Toast, ToastTone,
};
use crate::theme::{
    ColorTheme, FONT_BODY, FONT_MONO_SMALL, FONT_SESSION_TITLE, FONT_SMALL, R_BADGE, R_CARD,
    R_MED_BTN, R_ROW, R_SMALL_BTN, Theme, with_alpha,
};

fn motion_of(motion: Option<&UiMotionState>, target: &HitTarget) -> InteractiveMotion {
    motion
        .map(|m| m.interaction(target))
        .unwrap_or(InteractiveMotion::REST)
}

/// Computed hit-test and drawing rectangles for the floating "Yeni oturum" picker.
#[derive(Debug, Clone)]
pub struct PickerLayout {
    pub card: Rect,
    pub agents: [Rect; 4],
    pub folder: Rect,
    pub browse: Rect,
    pub recent: Vec<Rect>,
    pub start: Rect,
    pub cancel: Rect,
}

/// Compute exact logical rectangles for the "Yeni oturum" picker geometrically centered inside
/// the full window (`layout.center_modal`), preserving margins on small/narrow viewports.
pub fn compute_picker_layout(layout: &WindowLayout, picker: &Picker) -> PickerLayout {
    let desired_w = 480.0_f32;
    let max_recent = picker.recent.len().min(5);
    let max_card_h = (layout.height - 32.0).max(260.0);

    // Shrink visible recent count gracefully on very short windows so the footer never clips.
    let mut recent_count = max_recent;
    let calc_h = |rc: usize| {
        let recent_rows_h = if rc == 0 {
            26.0
        } else {
            (rc as f32) * 32.0 + (rc.saturating_sub(1) as f32) * 2.0
        };
        20.0 + 24.0
            + 16.0
            + 18.0
            + 8.0
            + 66.0
            + 16.0
            + 18.0
            + 8.0
            + 38.0
            + 16.0
            + 18.0
            + 6.0
            + recent_rows_h
            + 18.0
            + 36.0
            + 20.0
    };
    while recent_count > 0 && calc_h(recent_count) > max_card_h {
        recent_count -= 1;
    }
    let desired_h = calc_h(recent_count);
    let card = layout.center_modal(desired_w, desired_h, 16.0, 16.0);

    let inner_x = card.x + 20.0;
    let inner_w = (card.w - 40.0).max(160.0);
    let mut y = card.y + 20.0 + 24.0 + 16.0 + 18.0 + 8.0;

    let tile_gap = 8.0;
    let tile_w = (inner_w - tile_gap * 3.0) / 4.0;
    let agents = [
        Rect::new(inner_x, y, tile_w, 66.0),
        Rect::new(inner_x + (tile_w + tile_gap), y, tile_w, 66.0),
        Rect::new(inner_x + (tile_w + tile_gap) * 2.0, y, tile_w, 66.0),
        Rect::new(inner_x + (tile_w + tile_gap) * 3.0, y, tile_w, 66.0),
    ];
    y += 66.0 + 16.0 + 18.0 + 8.0;

    let browse_gap = 8.0;
    let browse_w = 96.0_f32.min((inner_w * 0.34).max(76.0));
    let folder_w = (inner_w - browse_w - browse_gap).max(80.0);
    let folder = Rect::new(inner_x, y, folder_w, 38.0);
    let browse = Rect::new(folder.x + folder.w + browse_gap, y, browse_w, 38.0);
    y += 38.0 + 16.0 + 18.0 + 6.0;

    let mut recent = Vec::with_capacity(recent_count);
    for i in 0..recent_count {
        recent.push(Rect::new(inner_x, y + (i as f32) * 34.0, inner_w, 32.0));
    }

    let start_w = 104.0;
    let cancel_w = 94.0;
    let btn_y = card.y + card.h - 20.0 - 36.0;
    let start = Rect::new(inner_x + inner_w - start_w, btn_y, start_w, 36.0);
    let cancel = Rect::new(start.x - 8.0 - cancel_w, btn_y, cancel_w, 36.0);

    PickerLayout {
        card,
        agents,
        folder,
        browse,
        recent,
        start,
        cancel,
    }
}

/// Draw the floating "Yeni oturum" picker panel (settled, without live hover/press motion).
pub fn draw_picker(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    picker: &Picker,
) {
    draw_picker_animated(dl, painter, theme, layout, picker, None);
}

/// Draw the floating "Yeni oturum" picker panel with smooth per-control hover/press/focus motion.
pub fn draw_picker_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    picker: &Picker,
    motion: Option<&UiMotionState>,
) {
    if !picker.open {
        return;
    }
    let c = &theme.colors;
    let pl = compute_picker_layout(layout, picker);

    // Subtle scrim over the full window so the centered modal stands out cleanly
    fill_rect(
        dl,
        Rect::new(0.0, 0.0, layout.width, layout.height),
        c.scrim_modal,
        0.0,
    );

    // Card surface
    fill_rect_shadow(
        dl,
        pl.card,
        c.bg_yuzey,
        R_CARD,
        (0.0, 10.0, 16.0, c.shadow_popover),
    );

    let inner_x = pl.card.x + 20.0;
    let inner_w = (pl.card.w - 40.0).max(160.0);
    let header_y = pl.card.y + 20.0;

    // Header: title + Esc hint pill
    draw_text_centered(
        dl,
        painter,
        "Yeni oturum",
        inner_x,
        header_y,
        24.0,
        FONT_SESSION_TITLE,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        None,
    );
    let esc_w = measure_width(painter, "Esc", FONT_SMALL, FontFamily::Ui, Weight::Regular) + 14.0;
    let esc_rect = Rect::new(inner_x + inner_w - esc_w, header_y + 2.0, esc_w, 20.0);
    fill_rect(dl, esc_rect, c.bg_chip_aktif, R_BADGE);
    draw_text_centered(
        dl,
        painter,
        "Esc",
        esc_rect.x + esc_rect.w * 0.5,
        esc_rect.y,
        esc_rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Center,
        None,
    );

    // Section 1: Agent selector (4 tiles: Claude, Codex, agy, Kabuk) — clear selected vs hover distinction
    let agent_lbl_y = header_y + 24.0 + 16.0;
    draw_text_centered(
        dl,
        painter,
        "Ajan",
        inner_x,
        agent_lbl_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.text_soluk,
        TextAlign::Left,
        None,
    );

    for (idx, agent) in AgentKind::ALL.iter().enumerate() {
        let tile = pl.agents[idx];
        let selected = *agent == picker.agent;
        let im = motion_of(motion, &HitTarget::PickerAgent(idx));
        let (base_bg, hover_bg, press_bg, border_col) = if selected {
            (
                c.accent_nane_zemin,
                c.accent_nane_zemin_arti,
                lerp_rgba(c.accent_nane_zemin, c.press_yuzey, 0.35),
                c.accent_nane,
            )
        } else {
            (c.bg_kuyu, c.hover_yuzey, c.press_yuzey, c.hover_border)
        };
        let vis = interactive_rect(tile, im, 1.5);
        let fill = interactive_fill_color(base_bg, hover_bg, press_bg, im);
        if selected {
            // Selected tile always shows a crisp accent stroke; hover slightly deepens it.
            let stroke_alpha = (0.68 + 0.32 * im.hover).clamp(0.0, 1.0);
            fill_rect_stroked(dl, vis, fill, R_ROW, with_alpha(c.accent_nane, stroke_alpha), 1.5);
        } else if im.hover > 0.02 || im.press > 0.02 {
            fill_rect_stroked(
                dl,
                vis,
                fill,
                R_ROW,
                with_alpha(border_col, (im.hover * 0.72 + im.press * 0.25).clamp(0.0, 0.9)),
                1.0,
            );
        } else {
            fill_rect(dl, vis, fill, R_ROW);
        }
        if selected && picker.focus == PickerFocus::Agent {
            draw_focus_ring(dl, theme, tile, R_ROW);
        }
        let icon_size = 20.0 * (1.0 + 0.04 * im.hover * (1.0 - im.press.clamp(0.0, 1.0)));
        draw_agent_icon_centered(
            dl,
            theme,
            *agent,
            vis.x + vis.w * 0.5,
            vis.y + 24.0,
            icon_size,
        );
        draw_text_centered(
            dl,
            painter,
            agent.display_name(),
            vis.x + vis.w * 0.5,
            vis.y + 42.0,
            18.0,
            FONT_SMALL,
            FontFamily::Ui,
            if selected {
                Weight::Bold
            } else {
                Weight::Regular
            },
            if selected {
                c.accent_nane_acik
            } else {
                lerp_rgba(c.text_govde, c.text_baslik, im.hover)
            },
            TextAlign::Center,
            Some((vis.w - 8.0).max(20.0)),
        );
    }

    // Section 2: Working folder text input + "Gözat…" button + subtle validation status
    let folder_lbl_y = pl.agents[0].y + pl.agents[0].h + 16.0;
    draw_text_centered(
        dl,
        painter,
        "Çalışma klasörü",
        inner_x,
        folder_lbl_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    if picker.folder_validation == FolderValidation::Invalid {
        let hint = picker
            .folder_hint
            .as_deref()
            .unwrap_or("Klasör bulunamadı");
        draw_text_centered(
            dl,
            painter,
            hint,
            inner_x + inner_w,
            folder_lbl_y,
            18.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.warn_kehribar,
            TextAlign::Right,
            Some((inner_w - 120.0).max(80.0)),
        );
    }

    let folder_im = motion_of(motion, &HitTarget::PickerFolder);
    let folder_border = if picker.folder_validation == FolderValidation::Invalid {
        c.warn_kehribar
    } else {
        c.hover_border
    };
    let folder_vis = draw_interactive_surface(
        dl,
        theme,
        pl.folder,
        R_ROW,
        c.bg_kuyu,
        lerp_rgba(c.bg_kuyu, c.hover_yuzey, 0.55),
        c.bg_kuyu,
        folder_border,
        InteractiveMotion {
            hover: folder_im.hover,
            press: 0.0,
        },
        0.0,
        picker.focus == PickerFocus::Folder,
    );
    if picker.folder_validation == FolderValidation::Invalid && picker.focus != PickerFocus::Folder {
        fill_rect_stroked(
            dl,
            folder_vis,
            crate::theme::TRANSPARENT,
            R_ROW,
            with_alpha(c.warn_kehribar, 0.52),
            1.0,
        );
    }
    draw_icon(
        dl,
        "folder",
        folder_vis.x + 11.0,
        folder_vis.y + (folder_vis.h - 14.0) * 0.5,
        14.0,
        Some(if picker.focus == PickerFocus::Folder {
            c.accent_nane
        } else {
            lerp_rgba(c.text_soluk, c.text_baslik, folder_im.hover)
        }),
    );

    let status_pad_r = match picker.folder_validation {
        FolderValidation::Neutral => 10.0,
        FolderValidation::Valid | FolderValidation::Invalid => 28.0,
    };
    let text_x = folder_vis.x + 11.0 + 14.0 + 8.0;
    let text_max_w = (folder_vis.x + folder_vis.w - status_pad_r - text_x).max(40.0);
    if picker.folder_text.is_empty() {
        draw_text_centered(
            dl,
            painter,
            "Klasör yolu yaz…",
            text_x,
            folder_vis.y,
            folder_vis.h,
            FONT_MONO_SMALL,
            FontFamily::Mono,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            Some(text_max_w),
        );
        if picker.focus == PickerFocus::Folder {
            draw_caret(dl, theme, text_x, folder_vis.y + 10.0, 18.0);
        }
    } else {
        draw_text_centered(
            dl,
            painter,
            &picker.folder_text,
            text_x,
            folder_vis.y,
            folder_vis.h,
            FONT_MONO_SMALL,
            FontFamily::Mono,
            Weight::Regular,
            c.text_baslik,
            TextAlign::Left,
            Some(text_max_w),
        );
        if picker.focus == PickerFocus::Folder {
            let tw = measure_width(
                painter,
                &picker.folder_text,
                FONT_MONO_SMALL,
                FontFamily::Mono,
                Weight::Regular,
            )
            .min(text_max_w);
            draw_caret(dl, theme, text_x + tw + 1.5, folder_vis.y + 10.0, 18.0);
        }
    }

    // Subtle validation indicator inside the right edge of the folder field
    let status_icon_size = 13.0;
    let status_icon_x = folder_vis.x + folder_vis.w - 10.0 - status_icon_size;
    let status_icon_y = folder_vis.y + (folder_vis.h - status_icon_size) * 0.5;
    match picker.folder_validation {
        FolderValidation::Valid => {
            crate::icons::draw_embedded_svg(
                dl,
                crate::icons::CHECK_SVG,
                status_icon_x,
                status_icon_y,
                status_icon_size,
                c.diff_ekle,
            );
        }
        FolderValidation::Invalid => {
            draw_icon(
                dl,
                "alert",
                status_icon_x,
                status_icon_y,
                status_icon_size,
                Some(c.warn_kehribar),
            );
        }
        FolderValidation::Neutral => {}
    }

    // "Gözat…" native folder picker button to the right of the folder input
    let browse_im = if picker.browse_open {
        InteractiveMotion::REST
    } else {
        motion_of(motion, &HitTarget::PickerBrowse)
    };
    let browse_vis = draw_interactive_surface(
        dl,
        theme,
        pl.browse,
        R_ROW,
        if picker.browse_open {
            c.bg_kuyu
        } else {
            c.bg_chip_aktif
        },
        c.hover_yuzey,
        c.press_yuzey,
        c.hover_border,
        browse_im,
        0.5,
        picker.focus == PickerFocus::Browse,
    );
    if browse_im.hover <= 0.02 && browse_im.press <= 0.02 {
        fill_rect_stroked(
            dl,
            browse_vis,
            crate::theme::TRANSPARENT,
            R_ROW,
            with_alpha(c.line_iz, 0.9),
            1.0,
        );
    }
    let browse_label = "Gözat…";
    let browse_icon_sz = 13.5;
    let browse_gap = 6.0;
    let browse_text_w = measure_width(painter, browse_label, FONT_SMALL, FontFamily::Ui, Weight::Bold);
    let content_w = browse_icon_sz + browse_gap + browse_text_w;
    let content_x = browse_vis.x + (browse_vis.w - content_w).max(8.0) * 0.5;
    let browse_fg = if picker.browse_open {
        c.text_soluk
    } else {
        lerp_rgba(c.text_govde, c.text_baslik, browse_im.hover)
    };
    let browse_icon_col = if picker.browse_open {
        c.text_en_soluk
    } else {
        lerp_rgba(c.accent_nane, c.accent_nane_acik, browse_im.hover)
    };
    draw_icon(
        dl,
        "folder",
        content_x,
        browse_vis.y + (browse_vis.h - browse_icon_sz) * 0.5,
        browse_icon_sz,
        Some(browse_icon_col),
    );
    draw_text_centered(
        dl,
        painter,
        browse_label,
        content_x + browse_icon_sz + browse_gap,
        browse_vis.y,
        browse_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        browse_fg,
        TextAlign::Left,
        Some((browse_vis.x + browse_vis.w - 6.0 - (content_x + browse_icon_sz + browse_gap)).max(24.0)),
    );

    // Section 3: Recent folders (up to 5 rows)
    let recent_lbl_y = pl.folder.y + pl.folder.h + 16.0;
    draw_text_centered(
        dl,
        painter,
        "Son kullanılanlar",
        inner_x,
        recent_lbl_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.text_soluk,
        TextAlign::Left,
        None,
    );

    if pl.recent.is_empty() {
        draw_text_centered(
            dl,
            painter,
            "Henüz son kullanılan klasör yok",
            inner_x + 4.0,
            recent_lbl_y + 24.0,
            24.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            None,
        );
    } else {
        for (idx, row_rect) in pl.recent.iter().enumerate() {
            let path = &picker.recent[idx];
            let focused = picker.focus == PickerFocus::Recent(idx);
            let active_match = !picker.folder_text.is_empty() && picker.folder_text == *path;
            let im = motion_of(motion, &HitTarget::PickerRecent(idx));
            let base_bg = if focused {
                c.bg_yuzey_arti
            } else if active_match {
                c.bg_odak_satir
            } else {
                c.bg_blok
            };
            let vis = draw_interactive_surface(
                dl,
                theme,
                *row_rect,
                R_SMALL_BTN,
                base_bg,
                c.hover_yuzey,
                c.press_yuzey,
                c.hover_border,
                im,
                0.0,
                focused,
            );
            draw_icon(
                dl,
                "folder",
                vis.x + 10.0,
                vis.y + (vis.h - 13.0) * 0.5,
                13.0,
                Some(if active_match {
                    c.accent_nane
                } else {
                    lerp_rgba(c.text_en_soluk, c.text_soluk, im.hover)
                }),
            );
            let rx = vis.x + 10.0 + 13.0 + 8.0;
            draw_text_centered(
                dl,
                painter,
                path,
                rx,
                vis.y,
                vis.h,
                FONT_SMALL,
                FontFamily::Ui,
                if active_match {
                    Weight::Bold
                } else {
                    Weight::Regular
                },
                if active_match || focused {
                    c.text_baslik
                } else {
                    lerp_rgba(c.text_govde, c.text_baslik, im.hover)
                },
                TextAlign::Left,
                Some((vis.x + vis.w - 10.0 - rx).max(40.0)),
            );
        }
    }

    // Footer buttons: "Vazgeç" and "Başlat"
    let cancel_im = motion_of(motion, &HitTarget::PickerCancel);
    let cancel_vis = draw_interactive_surface(
        dl,
        theme,
        pl.cancel,
        R_MED_BTN,
        c.bg_kuyu,
        c.hover_yuzey,
        c.press_yuzey,
        c.hover_border,
        cancel_im,
        1.0,
        picker.focus == PickerFocus::Cancel,
    );
    draw_text_centered(
        dl,
        painter,
        "Vazgeç",
        cancel_vis.x + cancel_vis.w * 0.5,
        cancel_vis.y,
        cancel_vis.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        lerp_rgba(c.text_soluk, c.text_baslik, cancel_im.hover),
        TextAlign::Center,
        None,
    );

    let start_blocked = picker.folder_validation == FolderValidation::Invalid;
    let start_im = motion_of(motion, &HitTarget::PickerStart);
    let (start_bg, start_hover, start_press, start_border, start_fg) = if start_blocked {
        (
            c.bg_blok,
            c.bg_kuyu,
            c.press_yuzey,
            c.line_iz,
            c.text_en_soluk,
        )
    } else {
        (
            c.accent_nane_zemin,
            c.accent_nane_zemin_arti,
            lerp_rgba(c.accent_nane_zemin, c.press_yuzey, 0.35),
            c.accent_nane,
            c.accent_nane_acik,
        )
    };
    let start_vis = draw_interactive_surface(
        dl,
        theme,
        pl.start,
        R_MED_BTN,
        start_bg,
        start_hover,
        start_press,
        start_border,
        start_im,
        if start_blocked { 0.0 } else { 1.0 },
        picker.focus == PickerFocus::Start,
    );
    if start_blocked && start_im.hover <= 0.02 {
        fill_rect_stroked(
            dl,
            start_vis,
            crate::theme::TRANSPARENT,
            R_MED_BTN,
            with_alpha(c.line_iz, 0.85),
            1.0,
        );
    }
    draw_text_centered(
        dl,
        painter,
        "Başlat",
        start_vis.x + start_vis.w * 0.5,
        start_vis.y,
        start_vis.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
        start_fg,
        TextAlign::Center,
        None,
    );
}

/// Draw the calm drag-and-drop window overlay ("Klasörü bırak") with theme tokens and smooth
/// entrance/exit progress (`0.0..=1.0`).
pub fn draw_drop_overlay(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    progress: f32,
) {
    let p = progress.clamp(0.0, 1.0);
    if p <= 0.005 {
        return;
    }
    let c = &theme.colors;
    let full = Rect::new(0.0, 0.0, layout.width, layout.height);

    // Calm veil so underlying workspace remains recognizable while signalling drop readiness
    fill_rect(dl, full, with_alpha(c.bg_zemin, 0.38 * p), 0.0);

    // Inset perimeter border highlight using theme accent tokens (zero neon glow)
    let inset = 12.0;
    if layout.width > inset * 2.0 + 40.0 && layout.height > inset * 2.0 + 40.0 {
        let frame = Rect::new(
            inset,
            inset,
            layout.width - inset * 2.0,
            layout.height - inset * 2.0,
        );
        fill_rect_stroked(
            dl,
            frame,
            with_alpha(c.accent_nane_zemin, 0.22 * p),
            R_CARD,
            with_alpha(c.accent_nane, 0.84 * p),
            2.0,
        );
    }

    // Centered drop cue pill: folder icon + "Klasörü bırak"
    let label = "Klasörü bırak";
    let icon_sz = 18.0;
    let gap = 10.0;
    let label_w = measure_width(painter, label, FONT_SESSION_TITLE, FontFamily::Ui, Weight::Bold);
    let pill_w = (icon_sz + gap + label_w + 40.0).clamp(180.0, (layout.width - 48.0).max(180.0));
    let pill_h = 52.0;
    let base_pill = layout.center_modal(pill_w, pill_h, 24.0, 24.0);
    let tr = crate::motion::PopupTransform::from_progress(p);
    let start_idx = dl.commands.len();

    fill_rect_shadow(
        dl,
        base_pill,
        c.bg_yuzey,
        R_CARD,
        (0.0, 10.0, 18.0, c.shadow_popover),
    );
    fill_rect_stroked(
        dl,
        base_pill,
        crate::theme::TRANSPARENT,
        R_CARD,
        with_alpha(c.accent_nane, 0.82),
        1.5,
    );

    let content_w = icon_sz + gap + label_w;
    let content_x = base_pill.x + (base_pill.w - content_w).max(16.0) * 0.5;
    draw_icon(
        dl,
        "folder",
        content_x,
        base_pill.y + (base_pill.h - icon_sz) * 0.5,
        icon_sz,
        Some(c.accent_nane),
    );
    draw_text_centered(
        dl,
        painter,
        label,
        content_x + icon_sz + gap,
        base_pill.y,
        base_pill.h,
        FONT_SESSION_TITLE,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        Some((base_pill.w - 32.0 - icon_sz - gap).max(60.0)),
    );
    tr.apply_to_display_list(dl, start_idx, base_pill);
}

/// Computed rectangles for the sidebar session-row context menu (`Sekmede aç`, `Yeniden başlat`, `Oturumu bitir…`).
#[derive(Debug, Clone, Copy)]
pub(crate) struct ContextMenuLayout {
    pub card: Rect,
    pub items: [Rect; 3],
}

pub(crate) fn compute_context_menu_layout(
    layout: &WindowLayout,
    menu: &ContextMenu,
) -> ContextMenuLayout {
    let w = 196.0;
    let pad = 6.0;
    let item_h = 34.0;
    let gap = 2.0;
    let h = pad * 2.0 + item_h * 3.0 + gap * 2.0;

    let x = menu.anchor.0.clamp(8.0, (layout.width - w - 8.0).max(8.0));
    let y = menu.anchor.1.clamp(8.0, (layout.height - h - 8.0).max(8.0));
    let card = Rect::new(x, y, w, h);
    let inner_x = card.x + pad;
    let inner_w = card.w - pad * 2.0;
    let items = [
        Rect::new(inner_x, card.y + pad, inner_w, item_h),
        Rect::new(inner_x, card.y + pad + item_h + gap, inner_w, item_h),
        Rect::new(
            inner_x,
            card.y + pad + (item_h + gap) * 2.0,
            inner_w,
            item_h,
        ),
    ];
    ContextMenuLayout { card, items }
}

/// Draw the floating session-row context menu (settled).
pub fn draw_context_menu(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    menu: &ContextMenu,
) {
    draw_context_menu_animated(dl, painter, theme, layout, menu, None);
}

/// Draw the floating session-row context menu with smooth hover/press feedback.
pub fn draw_context_menu_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    menu: &ContextMenu,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let ml = compute_context_menu_layout(layout, menu);
    fill_rect_shadow(
        dl,
        ml.card,
        c.bg_yuzey,
        R_CARD,
        (0.0, 8.0, 14.0, c.shadow_popover),
    );

    let targets = [
        HitTarget::ContextMenuOpenTab(menu.session_id.clone()),
        HitTarget::ContextMenuRestart(menu.session_id.clone()),
        HitTarget::ContextMenuClose(menu.session_id.clone()),
    ];
    let labels = [
        ("Sekmede aç", false),
        ("Yeniden başlat", false),
        ("Oturumu bitir…", true),
    ];

    for (idx, (label, destructive)) in labels.iter().enumerate() {
        let r = ml.items[idx];
        let focused = menu.focused_item == Some(idx);
        let im = motion_of(motion, &targets[idx]);
        let eff_hover = if focused { im.hover.max(1.0) } else { im.hover };
        let vis = interactive_rect(r, InteractiveMotion { hover: eff_hover, press: im.press }, 0.0);

        if eff_hover > 0.01 || im.press > 0.01 {
            let (hover_bg, press_bg) = if *destructive {
                (c.err_gul_zemin, c.err_gul_iz)
            } else {
                (c.hover_yuzey, c.press_yuzey)
            };
            let bg = interactive_fill_color(
                c.bg_yuzey,
                hover_bg,
                press_bg,
                InteractiveMotion {
                    hover: eff_hover,
                    press: im.press,
                },
            );
            fill_rect(dl, vis, bg, R_SMALL_BTN);
        }
        let color = if *destructive {
            c.err_gul
        } else {
            lerp_rgba(c.text_govde, c.text_baslik, eff_hover)
        };
        draw_text_centered(
            dl,
            painter,
            label,
            vis.x + 10.0,
            vis.y,
            vis.h,
            FONT_BODY,
            FontFamily::Ui,
            if focused {
                Weight::Bold
            } else {
                Weight::Regular
            },
            color,
            TextAlign::Left,
            Some((vis.w - 20.0).max(20.0)),
        );
    }
}

/// Computed rectangles for the modal confirmation dialog (`Confirm`).
#[derive(Debug, Clone, Copy)]
pub struct ConfirmLayout {
    pub card: Rect,
    pub ok: Rect,
    pub cancel: Rect,
}

/// Compute exact logical rectangles for the confirmation dialog geometrically centered inside the full window.
pub fn compute_confirm_layout(layout: &WindowLayout, confirm: &Confirm) -> ConfirmLayout {
    let desired_h = if confirm.body.chars().count() > 80 {
        204.0
    } else {
        176.0
    };
    let card = layout.center_modal(440.0, desired_h, 16.0, 16.0);

    let btn_y = card.y + card.h - 18.0 - 34.0;
    let ok_w = 128.0_f32.min((card.w - 48.0) * 0.55);
    let cancel_w = 96.0_f32.min((card.w - 48.0) * 0.40);
    let ok = Rect::new(card.x + card.w - 20.0 - ok_w, btn_y, ok_w, 34.0);
    let cancel = Rect::new(ok.x - 8.0 - cancel_w, btn_y, cancel_w, 34.0);
    ConfirmLayout { card, ok, cancel }
}

/// Draw the centered modal confirmation dialog (`Confirm { title, body, ok, cancel }`).
pub fn draw_confirm_dialog(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    confirm: &Confirm,
) {
    draw_confirm_dialog_animated(dl, painter, theme, layout, confirm, None);
}

/// Draw the centered modal confirmation dialog with smooth hover/press feedback.
pub fn draw_confirm_dialog_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    confirm: &Confirm,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let cl = compute_confirm_layout(layout, confirm);

    fill_rect(
        dl,
        Rect::new(0.0, 0.0, layout.width, layout.height),
        c.scrim_confirm,
        0.0,
    );

    fill_rect_shadow(
        dl,
        cl.card,
        c.bg_yuzey,
        R_CARD,
        (0.0, 10.0, 16.0, c.shadow_popover),
    );

    let inner_x = cl.card.x + 20.0;
    let inner_w = (cl.card.w - 40.0).max(120.0);
    let mut y = cl.card.y + 18.0;

    let (icon_name, icon_col) = if confirm.destructive {
        ("alert", c.err_gul)
    } else {
        ("info", c.accent_nane)
    };
    draw_icon(dl, icon_name, inner_x, y + 3.5, 16.0, Some(icon_col));
    draw_text_centered(
        dl,
        painter,
        &confirm.title,
        inner_x + 16.0 + 8.0,
        y,
        24.0,
        FONT_SESSION_TITLE,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        Some((inner_w - 24.0).max(60.0)),
    );
    y += 24.0 + 10.0;

    for line in wrap_text(
        painter,
        &confirm.body,
        inner_w,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
    )
    .into_iter()
    .take(4)
    {
        draw_text_centered(
            dl,
            painter,
            &line,
            inner_x,
            y,
            21.0,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        y += 21.0;
    }

    // Cancel button
    let cancel_im = motion_of(motion, &HitTarget::ConfirmCancel);
    let cancel_vis = draw_interactive_surface(
        dl,
        theme,
        cl.cancel,
        R_MED_BTN,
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
        &confirm.cancel,
        cancel_vis.x + cancel_vis.w * 0.5,
        cancel_vis.y,
        cancel_vis.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        lerp_rgba(c.text_soluk, c.text_baslik, cancel_im.hover),
        TextAlign::Center,
        Some((cancel_vis.w - 12.0).max(20.0)),
    );

    // Confirm / primary OK button (destructive rose vs calm accent)
    let ok_im = motion_of(motion, &HitTarget::ConfirmOk);
    let (ok_bg, ok_hover, ok_border, ok_fg) = if confirm.destructive {
        (c.err_gul_zemin, c.err_gul_iz, c.err_gul, c.err_gul)
    } else {
        (
            c.accent_nane_zemin,
            c.accent_nane_zemin_arti,
            c.accent_nane,
            c.accent_nane_acik,
        )
    };
    let ok_vis = draw_interactive_surface(
        dl,
        theme,
        cl.ok,
        R_MED_BTN,
        ok_bg,
        ok_hover,
        lerp_rgba(ok_bg, c.press_yuzey, 0.35),
        ok_border,
        ok_im,
        1.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        &confirm.ok,
        ok_vis.x + ok_vis.w * 0.5,
        ok_vis.y,
        ok_vis.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
        ok_fg,
        TextAlign::Center,
        Some((ok_vis.w - 12.0).max(20.0)),
    );
}

/// Computed rectangles for the exited/error session bar below the terminal.
#[derive(Debug, Clone, Copy)]
pub(crate) struct ExitBarLayout {
    pub bar: Rect,
    pub restart_btn: Rect,
}

pub(crate) fn compute_exit_bar_layout(bar: Rect) -> ExitBarLayout {
    let btn_w = 132.0;
    let btn_h = 30.0;
    let restart_btn = Rect::new(
        bar.x + bar.w - 12.0 - btn_w,
        bar.y + (bar.h - btn_h) * 0.5,
        btn_w,
        btn_h,
    );
    ExitBarLayout { bar, restart_btn }
}

/// Human-readable Turkish status message rendered inside `draw_exit_bar`.
pub fn exit_bar_message(status: SessionStatus) -> String {
    match status {
        SessionStatus::Error(code) => format!("Süreç bitti, çıkış kodu {code}"),
        SessionStatus::Finished => "Süreç bitti, çıkış kodu 0".to_string(),
        SessionStatus::ExitedUnknown => "Süreç bitti, çıkış kodu bilinmiyor".to_string(),
        SessionStatus::NotFound => "Oturum bulunamadı · çalışma klasörü veya komut eksik".into(),
        _ => "Oturum sonlandı".into(),
    }
}

/// Draw the exited/error/not-found status bar below the terminal with a `"Yeniden başlat"` button.
pub fn draw_exit_bar(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    bar: Rect,
    entry: &SessionEntry,
) {
    draw_exit_bar_animated(dl, painter, theme, bar, entry, None);
}

pub fn draw_exit_bar_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    bar: Rect,
    entry: &SessionEntry,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let el = compute_exit_bar_layout(bar);
    let is_error = matches!(
        entry.status,
        SessionStatus::Error(_) | SessionStatus::NotFound
    );
    let bg = if is_error { c.err_gul_zemin } else { c.bg_blok };
    fill_rect(dl, el.bar, bg, R_CARD);

    let dot_col = if is_error { c.err_gul } else { c.text_soluk };
    let msg = exit_bar_message(entry.status);

    fill_circle(dl, bar.x + 18.0, bar.y + bar.h * 0.5, 8.0, dot_col);
    let msg_x = bar.x + 32.0;
    let msg_max_w = (el.restart_btn.x - 12.0 - msg_x).max(60.0);
    draw_text_centered(
        dl,
        painter,
        &msg,
        msg_x,
        bar.y,
        bar.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
        if is_error { c.err_gul } else { c.text_baslik },
        TextAlign::Left,
        Some(msg_max_w),
    );

    let im = motion_of(motion, &HitTarget::RestartSession);
    let btn_vis = draw_interactive_surface(
        dl,
        theme,
        el.restart_btn,
        R_MED_BTN,
        c.accent_nane_zemin,
        c.accent_nane_zemin_arti,
        lerp_rgba(c.accent_nane_zemin, c.press_yuzey, 0.35),
        c.accent_nane,
        im,
        1.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        "Yeniden başlat",
        btn_vis.x + btn_vis.w * 0.5,
        btn_vis.y,
        btn_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.accent_nane_acik,
        TextAlign::Center,
        None,
    );
}

/// Computed multi-line layout for the bottom-right toast notification.
#[derive(Debug, Clone)]
pub struct ToastLayout {
    pub card: Rect,
    pub text_w: f32,
    pub title_lines: Vec<String>,
    pub body_lines: Vec<String>,
}

/// Word-wrap `text` using any `TextMeasure`, capping at `max_lines` and ellipsizing ONLY the
/// final line when the message genuinely overflows.
fn wrap_text_measured<M: TextMeasure>(
    measurer: &mut M,
    text: &str,
    max_width: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
    max_lines: usize,
) -> Vec<String> {
    if max_width <= 0.0 || max_lines == 0 {
        return Vec::new();
    }
    let mut lines: Vec<String> = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        for word in paragraph.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if !current.is_empty()
                && measurer.text_width(&candidate, size, font, weight) > max_width
            {
                lines.push(current);
                current = word.to_string();
            } else {
                current = candidate;
            }
        }
        if !current.is_empty() || lines.is_empty() {
            lines.push(current);
        }
    }
    if lines.len() <= max_lines {
        return lines;
    }
    let mut kept = lines[..max_lines].to_vec();
    let overflow_tail = lines[max_lines..].join(" ");
    let last_combined = format!("{} {}", kept[max_lines - 1], overflow_tail);
    let mut trimmed = String::new();
    for ch in last_combined.chars() {
        let mut cand = trimmed.clone();
        cand.push(ch);
        cand.push('…');
        if measurer.text_width(&cand, size, font, weight) > max_width {
            break;
        }
        trimmed.push(ch);
    }
    while trimmed.ends_with(' ') {
        trimmed.pop();
    }
    trimmed.push('…');
    kept[max_lines - 1] = trimmed;
    kept
}

/// Compute bottom-right toast rectangle and wrapped lines so Turkish messages read cleanly
/// without premature single-line truncation (`…` only when genuinely exceeding 2 title / 3 body lines).
pub(crate) fn compute_toast_layout<M: TextMeasure>(
    measurer: &mut M,
    layout: &WindowLayout,
    toast: &Toast,
) -> ToastLayout {
    let max_card_w = 448.0_f32.min((layout.content.w - 24.0).max(220.0));
    let min_card_w = 280.0_f32.min(max_card_w);
    let chrome_x = 32.0 + 16.0; // left dot gutter (32) + right pad (16)

    let title_single_w = measurer.text_width(&toast.title, FONT_BODY, FontFamily::Ui, Weight::Bold);
    let body_single_w = toast
        .body
        .as_deref()
        .map(|b| measurer.text_width(b, FONT_SMALL, FontFamily::Ui, Weight::Regular))
        .unwrap_or(0.0);
    let desired_w = (title_single_w.max(body_single_w) + chrome_x + 4.0).clamp(min_card_w, max_card_w);
    let text_w = (desired_w - chrome_x).max(120.0);

    let title_lines = wrap_text_measured(
        measurer,
        &toast.title,
        text_w,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
        2,
    );
    let body_lines = toast
        .body
        .as_deref()
        .filter(|b| !b.trim().is_empty())
        .map(|b| {
            wrap_text_measured(
                measurer,
                b,
                text_w,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                3,
            )
        })
        .unwrap_or_default();

    let title_h = (title_lines.len().max(1) as f32) * 20.0;
    let body_h = if body_lines.is_empty() {
        0.0
    } else {
        4.0 + (body_lines.len() as f32) * 18.0
    };
    let card_h = 12.0 + title_h + body_h + 12.0;
    let card = Rect::new(
        (layout.content.x + layout.content.w - desired_w).max(12.0),
        (layout.quota_strip.y - 12.0 - card_h).max(layout.content.y + 8.0),
        desired_w,
        card_h,
    );

    ToastLayout {
        card,
        text_w,
        title_lines,
        body_lines,
    }
}

/// Draw a bottom-right transient toast notification card above `layout.quota_strip`.
pub fn draw_toast(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    toast: &Toast,
) {
    draw_toast_animated(dl, painter, theme, layout, toast, None);
}

pub fn draw_toast_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    toast: &Toast,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let tl = compute_toast_layout(painter, layout, toast);
    let im = motion_of(motion, &HitTarget::Toast);

    let (base_bg, accent) = match toast.tone {
        ToastTone::Info => (c.bg_yuzey, c.accent_nane),
        ToastTone::Success => (c.accent_nane_zemin, c.accent_nane),
        ToastTone::Warning => (c.warn_sari_zemin, c.warn_kehribar),
        ToastTone::Error => (c.err_gul_zemin, c.err_gul),
    };
    let hover_bg = lerp_rgba(base_bg, c.hover_yuzey, 0.35);
    let press_bg = lerp_rgba(base_bg, c.press_yuzey, 0.25);
    let vis = interactive_rect(tl.card, im, 1.5);
    let fill = interactive_fill_color(base_bg, hover_bg, press_bg, im);

    fill_rect_shadow(dl, vis, fill, R_CARD, (0.0, 6.0, 12.0, c.shadow_popover));
    if im.hover > 0.02 || im.press > 0.02 {
        fill_rect_stroked(
            dl,
            vis,
            crate::theme::TRANSPARENT,
            R_CARD,
            with_alpha(accent, (im.hover * 0.55 + im.press * 0.30).clamp(0.0, 0.85)),
            1.0,
        );
    }
    fill_circle(dl, vis.x + 18.0, vis.y + 22.0, 7.0, accent);

    let tx = vis.x + 32.0;
    let mut ty = vis.y + 12.0;
    for line in &tl.title_lines {
        draw_text_centered(
            dl,
            painter,
            line,
            tx,
            ty,
            20.0,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Bold,
            c.text_baslik,
            TextAlign::Left,
            None,
        );
        ty += 20.0;
    }

    if !tl.body_lines.is_empty() {
        ty += 4.0;
        for line in &tl.body_lines {
            draw_text_centered(
                dl,
                painter,
                line,
                tx,
                ty,
                18.0,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                c.text_soluk,
                TextAlign::Left,
                None,
            );
            ty += 18.0;
        }
    }
}

/// Computed hit-test and drawing rectangles for the grouped Settings modal panel
/// (`Görünüm`, `Kota`, `Gelişmiş`).
#[derive(Debug, Clone, Copy)]
pub struct SettingsPanelLayout {
    pub card: Rect,
    pub group_headers: [(Rect, &'static str); 4],
    pub rows: [Rect; 14],
    pub tool_btns: [Rect; 3],
    pub view_code: Rect,
    pub view_ministur: Rect,
    pub theme_swatches: [Rect; 6],
    pub mascots_toggle: Rect,
    pub quota_mode_used: Rect,
    pub quota_mode_remaining: Rect,
    pub claude_status_toggle: Rect,
    pub claude_probe_toggle: Rect,
    pub agy_refresh_toggle: Rect,
    pub font_dec: Rect,
    pub font_val: Rect,
    pub font_inc: Rect,
    pub scroll_dec: Rect,
    pub scroll_val: Rect,
    pub scroll_inc: Rect,
    pub ram_dec: Rect,
    pub ram_val: Rect,
    pub ram_inc: Rect,
    pub restore_toggle: Rect,
    pub finish_sound_toggle: Rect,
    pub remote_action: Rect,
    pub remote_toggle: Rect,
    pub close_btn: Rect,
}

/// Compute exact logical rectangles for the grouped Settings modal geometrically centered inside the window.
pub fn compute_settings_panel_layout(layout: &WindowLayout) -> SettingsPanelLayout {
    let desired_w = 532.0_f32;
    let pad = 18.0;
    let header_h = 24.0;
    let group_h = 18.0;
    let group_gap_above = 8.0;
    let group_gap_below = 4.0;
    let row_h = 28.0;
    let theme_row_h = 52.0;
    let row_gap = 4.0;
    // Group 0 (Görünüm): 3 rows (row 1 = theme_row_h) -> 2*34 + 56 + 2*4 = 132
    // Group 1 (Kota): 4 rows -> 4*34 + 3*4 = 148
    // Group 2 (Gelişmiş): 4 rows -> 4*34 + 3*4 = 148
    let groups_total_h = (group_h + group_gap_below) * 4.0
        + group_gap_above * 3.0
        + (row_h * 2.0 + theme_row_h + row_gap * 2.0)
        + (row_h * 4.0 + row_gap * 3.0)
        + (row_h * 5.0 + row_gap * 4.0)
        + (row_h * 2.0 + row_gap);
    let footer_h = 32.0;
    let desired_h = pad + header_h + 10.0 + groups_total_h + 12.0 + footer_h + pad;

    let card = layout.center_modal(desired_w, desired_h, 16.0, 16.0);

    let inner_x = card.x + pad;
    let inner_w = (card.w - pad * 2.0).max(200.0);
    let mut y = card.y + pad + header_h + 10.0;

    let mut group_headers = [
        (Rect::default(), "Görünüm"),
        (Rect::default(), "Kota"),
        (Rect::default(), "Gelişmiş"),
        (Rect::default(), "Araçlar ve uzaktan yönetme"),
    ];
    let mut rows = [Rect::default(); 14];

    // Group 0: Görünüm (rows 0, 1, 2)
    group_headers[0].0 = Rect::new(inner_x + 2.0, y, inner_w - 4.0, group_h);
    y += group_h + group_gap_below;
    for (i, h) in [(0usize, row_h), (1, theme_row_h), (2, row_h)] {
        rows[i] = Rect::new(inner_x, y, inner_w, h);
        y += h + if i < 2 { row_gap } else { 0.0 };
    }

    // Group 1: Kota (rows 3, 4, 5, 6)
    y += group_gap_above;
    group_headers[1].0 = Rect::new(inner_x + 2.0, y, inner_w - 4.0, group_h);
    y += group_h + group_gap_below;
    for (idx, row) in rows[3..=6].iter_mut().enumerate() {
        *row = Rect::new(inner_x, y, inner_w, row_h);
        y += row_h + if idx < 3 { row_gap } else { 0.0 };
    }

    // Group 2: Gelişmiş (rows 7, 8, 9, 10, 11)
    y += group_gap_above;
    group_headers[2].0 = Rect::new(inner_x + 2.0, y, inner_w - 4.0, group_h);
    y += group_h + group_gap_below;
    for (idx, row) in rows[7..=11].iter_mut().enumerate() {
        *row = Rect::new(inner_x, y, inner_w, row_h);
        y += row_h + if idx < 4 { row_gap } else { 0.0 };
    }

    // Group 3: Araçlar ve telefon (rows 12, 13)
    y += group_gap_above;
    group_headers[3].0 = Rect::new(inner_x + 2.0, y, inner_w - 4.0, group_h);
    y += group_h + group_gap_below;
    rows[12] = Rect::new(inner_x, y, inner_w, row_h);
    y += row_h + row_gap;
    // Row 13: Telefon (uzaktan yönetim), in the same group
    rows[13] = Rect::new(inner_x, y, inner_w, row_h);

    let ctrl_h = 26.0;
    let row_ctrl_y = |r: Rect| r.y + (r.h - ctrl_h) * 0.5;
    let right_x = inner_x + inner_w - 10.0;
    let toggle_w = 74.0;
    let step_w = 28.0;
    let val_w = 64.0;

    // Row 0: Görünüm teması [Code | Ministür]
    let min_w = 76.0;
    let code_w = 60.0;
    let view_ministur = Rect::new(right_x - min_w, row_ctrl_y(rows[0]), min_w, ctrl_h);
    let view_code = Rect::new(
        view_ministur.x - 4.0 - code_w,
        row_ctrl_y(rows[0]),
        code_w,
        ctrl_h,
    );

    // Row 1: Renk teması (6 swatch+label pills)
    let sw_pad_x = 10.0;
    let sw_gap = 5.0;
    let sw_avail = (rows[1].w - sw_pad_x * 2.0 - sw_gap * 5.0).max(120.0);
    let sw_w = sw_avail / 6.0;
    let sw_h = 26.0;
    let sw_y = rows[1].y + rows[1].h - 6.0 - sw_h;
    let mut theme_swatches = [Rect::default(); 6];
    for (i, slot) in theme_swatches.iter_mut().enumerate() {
        *slot = Rect::new(
            rows[1].x + sw_pad_x + (i as f32) * (sw_w + sw_gap),
            sw_y,
            sw_w,
            sw_h,
        );
    }

    // Row 2: Maskotlar (Ministür)
    let mascots_toggle = Rect::new(right_x - toggle_w, row_ctrl_y(rows[2]), toggle_w, ctrl_h);

    // Row 3 (Kota): Kota gösterimi [Kullanılan | Kalan]
    let rem_w = 62.0;
    let used_w = 84.0;
    let quota_mode_remaining = Rect::new(right_x - rem_w, row_ctrl_y(rows[3]), rem_w, ctrl_h);
    let quota_mode_used = Rect::new(
        quota_mode_remaining.x - 4.0 - used_w,
        row_ctrl_y(rows[3]),
        used_w,
        ctrl_h,
    );

    // Row 4 (Kota): Claude durum ve kota okuma
    let claude_status_toggle = Rect::new(right_x - toggle_w, row_ctrl_y(rows[4]), toggle_w, ctrl_h);

    // Row 5 (Kota): Claude kotasını mesajsız oku
    let claude_probe_toggle = Rect::new(right_x - toggle_w, row_ctrl_y(rows[5]), toggle_w, ctrl_h);

    // Row 6 (Kota): Açılışta agy kota yenileme
    let agy_refresh_toggle = Rect::new(right_x - toggle_w, row_ctrl_y(rows[6]), toggle_w, ctrl_h);

    // Row 7 (Gelişmiş): Terminal yazı boyutu
    let font_inc = Rect::new(right_x - step_w, row_ctrl_y(rows[7]), step_w, ctrl_h);
    let font_val = Rect::new(font_inc.x - 4.0 - val_w, row_ctrl_y(rows[7]), val_w, ctrl_h);
    let font_dec = Rect::new(font_val.x - 4.0 - step_w, row_ctrl_y(rows[7]), step_w, ctrl_h);

    // Row 8 (Gelişmiş): Kaydırma hızı
    let scroll_inc = Rect::new(right_x - step_w, row_ctrl_y(rows[8]), step_w, ctrl_h);
    let scroll_val = Rect::new(
        scroll_inc.x - 4.0 - val_w,
        row_ctrl_y(rows[8]),
        val_w,
        ctrl_h,
    );
    let scroll_dec = Rect::new(
        scroll_val.x - 4.0 - step_w,
        row_ctrl_y(rows[8]),
        step_w,
        ctrl_h,
    );

    // Row 9 (Gelişmiş): RAM uyarı eşiği
    let ram_inc = Rect::new(right_x - step_w, row_ctrl_y(rows[9]), step_w, ctrl_h);
    let ram_val = Rect::new(ram_inc.x - 4.0 - val_w, row_ctrl_y(rows[9]), val_w, ctrl_h);
    let ram_dec = Rect::new(ram_val.x - 4.0 - step_w, row_ctrl_y(rows[9]), step_w, ctrl_h);

    // Row 10 (Gelişmiş): Açılışta oturumları geri yükle
    let restore_toggle = Rect::new(right_x - toggle_w, row_ctrl_y(rows[10]), toggle_w, ctrl_h);

    // Row 11 (Gelişmiş): Bitiş sesi
    let finish_sound_toggle = Rect::new(right_x - toggle_w, row_ctrl_y(rows[11]), toggle_w, ctrl_h);

    // Row 12 (Araçlar): three install / sign-in buttons (Claude, Codex, agy)
    let tool_w = 92.0;
    let mut tool_btns = [Rect::default(); 3];
    for (i, slot) in tool_btns.iter_mut().enumerate() {
        *slot = Rect::new(
            right_x - (3 - i) as f32 * tool_w - (2 - i) as f32 * 4.0,
            row_ctrl_y(rows[12]),
            tool_w,
            ctrl_h,
        );
    }

    // Row 13 (Telefon): [action button][toggle]
    let remote_toggle = Rect::new(right_x - toggle_w, row_ctrl_y(rows[13]), toggle_w, ctrl_h);
    let remote_action_w = 92.0;
    let remote_action = Rect::new(
        remote_toggle.x - 4.0 - remote_action_w,
        row_ctrl_y(rows[13]),
        remote_action_w,
        ctrl_h,
    );

    let close_w = 92.0;
    let close_y = card.y + card.h - pad - footer_h;
    let close_btn = Rect::new(inner_x + inner_w - close_w, close_y, close_w, footer_h);

    SettingsPanelLayout {
        card,
        group_headers,
        rows,
        tool_btns,
        view_code,
        view_ministur,
        theme_swatches,
        mascots_toggle,
        quota_mode_used,
        quota_mode_remaining,
        claude_status_toggle,
        claude_probe_toggle,
        agy_refresh_toggle,
        font_dec,
        font_val,
        font_inc,
        scroll_dec,
        scroll_val,
        scroll_inc,
        ram_dec,
        ram_val,
        ram_inc,
        restore_toggle,
        finish_sound_toggle,
        remote_action,
        remote_toggle,
        close_btn,
    }
}

/// Draw the compact 7-item Turkish settings panel (settled).
pub fn draw_settings_panel(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    data: &SettingsPanelData,
) {
    draw_settings_panel_animated(dl, painter, theme, layout, data, None);
}

/// Draw the compact 7-item Turkish settings panel (instant-apply, no save button) with hover/press feedback.
pub fn draw_settings_panel_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    data: &SettingsPanelData,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let sl = compute_settings_panel_layout(layout);

    fill_rect(
        dl,
        Rect::new(0.0, 0.0, layout.width, layout.height),
        c.scrim_modal,
        0.0,
    );
    fill_rect_shadow(
        dl,
        sl.card,
        c.bg_yuzey,
        R_CARD,
        (0.0, 10.0, 16.0, c.shadow_popover),
    );

    let inner_x = sl.card.x + 18.0;
    let inner_w = (sl.card.w - 36.0).max(200.0);
    let header_y = sl.card.y + 18.0;

    draw_icon(
        dl,
        "settings",
        inner_x,
        header_y + 4.0,
        16.0,
        Some(c.accent_nane),
    );
    draw_text_centered(
        dl,
        painter,
        "Ayarlar",
        inner_x + 24.0,
        header_y,
        24.0,
        FONT_SESSION_TITLE,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        None,
    );

    let esc_w = measure_width(painter, "Esc", FONT_SMALL, FontFamily::Ui, Weight::Regular) + 14.0;
    let esc_rect = Rect::new(inner_x + inner_w - esc_w, header_y + 2.0, esc_w, 20.0);
    fill_rect(dl, esc_rect, c.bg_chip_aktif, R_BADGE);
    draw_text_centered(
        dl,
        painter,
        "Esc",
        esc_rect.x + esc_rect.w * 0.5,
        esc_rect.y,
        esc_rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Center,
        None,
    );

    // Clean sentence-case section headings (Görünüm, Kota, Gelişmiş — no ALL-CAPS eyebrows)
    for (g_rect, g_title) in sl.group_headers {
        draw_text_centered(
            dl,
            painter,
            g_title,
            g_rect.x,
            g_rect.y,
            g_rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
    }

    let labels = [
        "Görünüm teması",
        "Renk teması",
        "Maskotlar (Ministür)",
        "Kota gösterimi",
        "Claude durum ve kota okuma",
        "Claude kotasını mesajsız oku",
        "Açılışta agy kota yenileme",
        "Yazı boyutu (terminal ve Ministür)",
        "Kaydırma hızı",
        "RAM uyarı eşiği",
        "Açılışta oturumları geri yükle",
        "Bitiş sesi",
        "Kurulum ve giriş",
        "Uzaktan yönetme",
    ];

    for (idx, row) in sl.rows.iter().enumerate() {
        fill_rect(dl, *row, c.bg_blok, R_ROW);
        let row_dimmed = idx == 5 && !data.claude_status_enabled;
        let label_col = if row_dimmed {
            c.text_en_soluk
        } else {
            c.text_govde
        };
        if idx == 1 {
            // Color theme row: label on top-left, active theme name subtly on top-right, 6 swatches below.
            draw_text_centered(
                dl,
                painter,
                labels[idx],
                row.x + 12.0,
                row.y + 4.0,
                18.0,
                FONT_BODY,
                FontFamily::Ui,
                Weight::Regular,
                c.text_govde,
                TextAlign::Left,
                None,
            );
            draw_text_centered(
                dl,
                painter,
                data.color_theme.label(),
                row.x + row.w - 12.0,
                row.y + 4.0,
                18.0,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Bold,
                c.accent_nane,
                TextAlign::Right,
                None,
            );
        } else {
            draw_text_centered(
                dl,
                painter,
                labels[idx],
                row.x + 12.0,
                row.y,
                row.h,
                FONT_BODY,
                FontFamily::Ui,
                Weight::Regular,
                label_col,
                TextAlign::Left,
                Some((row.w - 180.0).max(110.0)),
            );
        }
    }

    // 1. Görünüm teması
    let code_active = data.view_mode == ViewMode::Code;
    let code_im = motion_of(motion, &HitTarget::SettingsViewMode(ViewMode::Code));
    let code_vis = draw_interactive_surface(
        dl,
        theme,
        sl.view_code,
        R_SMALL_BTN,
        if code_active {
            c.accent_nane_zemin
        } else {
            c.bg_kuyu
        },
        if code_active {
            c.accent_nane_zemin_arti
        } else {
            c.hover_yuzey
        },
        c.press_yuzey,
        if code_active {
            c.accent_nane
        } else {
            c.hover_border
        },
        code_im,
        0.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        "Code",
        code_vis.x + code_vis.w * 0.5,
        code_vis.y,
        code_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        if code_active {
            Weight::Bold
        } else {
            Weight::Regular
        },
        if code_active {
            c.accent_nane_acik
        } else {
            lerp_rgba(c.text_soluk, c.text_baslik, code_im.hover)
        },
        TextAlign::Center,
        None,
    );

    let min_im = motion_of(motion, &HitTarget::SettingsViewMode(ViewMode::Ministur));
    let min_vis = draw_interactive_surface(
        dl,
        theme,
        sl.view_ministur,
        R_SMALL_BTN,
        if !code_active {
            c.accent_nane_zemin
        } else {
            c.bg_kuyu
        },
        if !code_active {
            c.accent_nane_zemin_arti
        } else {
            c.hover_yuzey
        },
        c.press_yuzey,
        if !code_active {
            c.accent_nane
        } else {
            c.hover_border
        },
        min_im,
        0.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        "Ministür",
        min_vis.x + min_vis.w * 0.5,
        min_vis.y,
        min_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        if !code_active {
            Weight::Bold
        } else {
            Weight::Regular
        },
        if !code_active {
            c.accent_nane_acik
        } else {
            lerp_rgba(c.text_soluk, c.text_baslik, min_im.hover)
        },
        TextAlign::Center,
        None,
    );

    // 2. Renk teması (6 swatch+label buttons: Nane, Mavi, Pembe, Kırmızı, Siyah, Beyaz)
    for (idx, variant) in ColorTheme::ALL.iter().copied().enumerate() {
        let r = sl.theme_swatches[idx];
        let active = data.color_theme == variant;
        let im = motion_of(motion, &HitTarget::SettingsColorTheme(variant));
        let vis = interactive_rect(r, im, 1.0);
        let fill = interactive_fill_color(
            if active {
                c.accent_nane_zemin
            } else {
                c.bg_kuyu
            },
            if active {
                c.accent_nane_zemin_arti
            } else {
                c.hover_yuzey
            },
            c.press_yuzey,
            im,
        );
        if active {
            fill_rect_stroked(dl, vis, fill, R_SMALL_BTN, c.accent_nane, 1.5);
        } else if im.hover > 0.02 || im.press > 0.02 {
            fill_rect_stroked(
                dl,
                vis,
                fill,
                R_SMALL_BTN,
                with_alpha(c.hover_border, (im.hover * 0.72 + im.press * 0.25).clamp(0.0, 0.9)),
                1.0,
            );
        } else {
            fill_rect(dl, vis, fill, R_SMALL_BTN);
        }

        // Color swatch dot with crisp contrast ring so Siyah & Beyaz stay legible on every theme
        let dot_d = 9.0;
        let dot_cx = vis.x + 11.0;
        let dot_cy = vis.y + vis.h * 0.5;
        fill_circle(dl, dot_cx, dot_cy, dot_d + 2.2, with_alpha(c.text_soluk, 0.55));
        fill_circle(dl, dot_cx, dot_cy, dot_d, variant.swatch_color());

        let tx = vis.x + 20.0;
        draw_text_centered(
            dl,
            painter,
            variant.label(),
            tx,
            vis.y,
            vis.h,
            FONT_SMALL - 1.0,
            FontFamily::Ui,
            if active { Weight::Bold } else { Weight::Regular },
            if active {
                c.accent_nane_acik
            } else {
                lerp_rgba(c.text_soluk, c.text_baslik, im.hover)
            },
            TextAlign::Left,
            Some((vis.x + vis.w - 4.0 - tx).max(16.0)),
        );
    }

    // Helper for stepper controls (disabled buttons get zero hover/press)
    let mut draw_step = |dec: Rect,
                         val: Rect,
                         inc: Rect,
                         text: &str,
                         can_dec: bool,
                         can_inc: bool,
                         dec_target: HitTarget,
                         inc_target: HitTarget| {
        let dec_im = if can_dec {
            motion_of(motion, &dec_target)
        } else {
            InteractiveMotion::REST
        };
        let dec_vis = draw_interactive_surface(
            dl,
            theme,
            dec,
            R_SMALL_BTN,
            c.bg_kuyu,
            c.hover_yuzey,
            c.press_yuzey,
            c.hover_border,
            dec_im,
            0.0,
            false,
        );
        draw_text_centered(
            dl,
            painter,
            "−",
            dec_vis.x + dec_vis.w * 0.5,
            dec_vis.y,
            dec_vis.h,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Bold,
            if can_dec {
                c.text_baslik
            } else {
                c.text_en_soluk
            },
            TextAlign::Center,
            None,
        );
        fill_rect(dl, val, c.bg_yuzey_arti, R_SMALL_BTN);
        draw_text_centered(
            dl,
            painter,
            text,
            val.x + val.w * 0.5,
            val.y,
            val.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.text_baslik,
            TextAlign::Center,
            None,
        );
        let inc_im = if can_inc {
            motion_of(motion, &inc_target)
        } else {
            InteractiveMotion::REST
        };
        let inc_vis = draw_interactive_surface(
            dl,
            theme,
            inc,
            R_SMALL_BTN,
            c.bg_kuyu,
            c.hover_yuzey,
            c.press_yuzey,
            c.hover_border,
            inc_im,
            0.0,
            false,
        );
        draw_text_centered(
            dl,
            painter,
            "+",
            inc_vis.x + inc_vis.w * 0.5,
            inc_vis.y,
            inc_vis.h,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Bold,
            if can_inc {
                c.text_baslik
            } else {
                c.text_en_soluk
            },
            TextAlign::Center,
            None,
        );
    };

    // 3. RAM uyarı eşiği
    draw_step(
        sl.ram_dec,
        sl.ram_val,
        sl.ram_inc,
        &data.ram_threshold_label,
        data.can_decrease_ram,
        data.can_increase_ram,
        HitTarget::SettingsRamStep(-1),
        HitTarget::SettingsRamStep(1),
    );

    // 5. Terminal yazı boyutu
    let font_label = format!("%{}", data.font_scale_pct);
    draw_step(
        sl.font_dec,
        sl.font_val,
        sl.font_inc,
        &font_label,
        data.can_decrease_font,
        data.can_increase_font,
        HitTarget::SettingsFontStep(-1),
        HitTarget::SettingsFontStep(1),
    );

    // 9. Kaydırma hızı
    draw_step(
        sl.scroll_dec,
        sl.scroll_val,
        sl.scroll_inc,
        &data.scroll_speed_label,
        data.can_decrease_scroll_speed,
        data.can_increase_scroll_speed,
        HitTarget::SettingsScrollSpeedStep(-1),
        HitTarget::SettingsScrollSpeedStep(1),
    );

    // Kota gösterimi: [Kullanılan | Kalan]
    let used_active = data.quota_display_mode == QuotaDisplayMode::Used;
    for (rect, label, active, target) in [
        (
            sl.quota_mode_used,
            "Kullanılan",
            used_active,
            HitTarget::SettingsQuotaDisplayMode(QuotaDisplayMode::Used),
        ),
        (
            sl.quota_mode_remaining,
            "Kalan",
            !used_active,
            HitTarget::SettingsQuotaDisplayMode(QuotaDisplayMode::Remaining),
        ),
    ] {
        let im = motion_of(motion, &target);
        let vis = draw_interactive_surface(
            dl,
            theme,
            rect,
            R_SMALL_BTN,
            if active { c.accent_nane_zemin } else { c.bg_kuyu },
            if active {
                c.accent_nane_zemin_arti
            } else {
                c.hover_yuzey
            },
            c.press_yuzey,
            if active { c.accent_nane } else { c.hover_border },
            im,
            0.0,
            false,
        );
        draw_text_centered(
            dl,
            painter,
            label,
            vis.x + vis.w * 0.5,
            vis.y,
            vis.h,
            FONT_SMALL,
            FontFamily::Ui,
            if active { Weight::Bold } else { Weight::Regular },
            if active {
                c.accent_nane_acik
            } else {
                lerp_rgba(c.text_soluk, c.text_baslik, im.hover)
            },
            TextAlign::Center,
            None,
        );
    }

    // Helper for boolean toggle pill (supports disabled state cleanly)
    let mut draw_toggle = |r: Rect, enabled: bool, interactive: bool, target: HitTarget| {
        if !interactive {
            fill_rect(dl, r, c.bg_kuyu, R_SMALL_BTN);
            draw_text_centered(
                dl,
                painter,
                "Kapalı",
                r.x + r.w * 0.5,
                r.y,
                r.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                c.text_en_soluk,
                TextAlign::Center,
                None,
            );
            return;
        }
        let im = motion_of(motion, &target);
        let vis = draw_interactive_surface(
            dl,
            theme,
            r,
            R_SMALL_BTN,
            if enabled {
                c.accent_nane_zemin
            } else {
                c.bg_kuyu
            },
            if enabled {
                c.accent_nane_zemin_arti
            } else {
                c.hover_yuzey
            },
            c.press_yuzey,
            if enabled {
                c.accent_nane
            } else {
                c.hover_border
            },
            im,
            0.0,
            false,
        );
        draw_text_centered(
            dl,
            painter,
            if enabled { "Açık" } else { "Kapalı" },
            vis.x + vis.w * 0.5,
            vis.y,
            vis.h,
            FONT_SMALL,
            FontFamily::Ui,
            if enabled {
                Weight::Bold
            } else {
                Weight::Regular
            },
            if enabled {
                c.accent_nane_acik
            } else {
                lerp_rgba(c.text_soluk, c.text_baslik, im.hover)
            },
            TextAlign::Center,
            None,
        );
    };

    // Boolean toggles (Görünüm: maskotlar; Kota: Claude okuma, mesajsız okuma, agy yenile; Gelişmiş: geri yükle)
    draw_toggle(
        sl.mascots_toggle,
        data.ministur_mascots,
        true,
        HitTarget::SettingsToggleMascots,
    );
    draw_toggle(
        sl.claude_status_toggle,
        data.claude_status_enabled,
        true,
        HitTarget::SettingsToggleClaudeStatus,
    );
    draw_toggle(
        sl.claude_probe_toggle,
        data.claude_probe_without_message,
        data.claude_status_enabled,
        HitTarget::SettingsToggleClaudeProbe,
    );
    draw_toggle(
        sl.agy_refresh_toggle,
        data.agy_auto_refresh,
        true,
        HitTarget::SettingsToggleAgyAutoRefresh,
    );
    draw_toggle(
        sl.restore_toggle,
        data.restore_sessions,
        true,
        HitTarget::SettingsToggleRestore,
    );
    draw_toggle(
        sl.finish_sound_toggle,
        data.finish_sound,
        true,
        HitTarget::SettingsToggleFinishSound,
    );
    draw_toggle(
        sl.remote_toggle,
        data.remote_enabled,
        true,
        HitTarget::SettingsRemoteToggle,
    );

    // Telefon: link status next to the label, and the action button (pair / remove).
    let remote_row = sl.rows[13];
    let status_x = remote_row.x + 12.0 + 118.0;
    let status_right = if data.remote_action.is_empty() { sl.remote_toggle.x } else { sl.remote_action.x } - 8.0;
    if !data.remote_status.is_empty() && status_right - status_x > 40.0 {
        draw_text_centered(
            dl,
            painter,
            &data.remote_status,
            status_x,
            remote_row.y,
            remote_row.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            Some(status_right - status_x),
        );
    }
    if !data.remote_action.is_empty() {
        let target = HitTarget::SettingsRemoteAction;
        let im = motion_of(motion, &target);
        let vis = draw_interactive_surface(
            dl,
            theme,
            sl.remote_action,
            R_SMALL_BTN,
            c.accent_nane_zemin,
            c.accent_nane_zemin_arti,
            c.press_yuzey,
            c.accent_nane,
            im,
            0.0,
            false,
        );
        draw_text_centered(
            dl,
            painter,
            &data.remote_action,
            vis.x + vis.w * 0.5,
            vis.y,
            vis.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.accent_nane,
            TextAlign::Center,
            None,
        );
    }

    // Araçlar: [Claude · Kur|Giriş] [Codex · ...] [agy · ...]
    for (i, (name, rect)) in ["Claude", "Codex", "agy"].iter().zip(sl.tool_btns).enumerate() {
        let installed = data.tools_installed[i];
        let target = HitTarget::SettingsTool(i as u8);
        let im = motion_of(motion, &target);
        let vis = draw_interactive_surface(
            dl,
            theme,
            rect,
            R_SMALL_BTN,
            if installed { c.bg_kuyu } else { c.accent_nane_zemin },
            if installed { c.hover_yuzey } else { c.accent_nane_zemin_arti },
            c.press_yuzey,
            if installed { c.hover_border } else { c.accent_nane },
            im,
            0.0,
            false,
        );
        let label = format!("{name} · {}", if installed { "Giriş" } else { "Kur" });
        draw_text_centered(
            dl,
            painter,
            &label,
            vis.x + vis.w * 0.5,
            vis.y,
            vis.h,
            FONT_SMALL,
            FontFamily::Ui,
            if installed { Weight::Regular } else { Weight::Bold },
            if installed { c.text_govde } else { c.accent_nane },
            TextAlign::Center,
            None,
        );
    }


    // Footer hint + close button
    draw_text_centered(
        dl,
        painter,
        "Değişiklikler anında uygulanır",
        inner_x,
        sl.close_btn.y,
        sl.close_btn.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Left,
        None,
    );
    let close_im = motion_of(motion, &HitTarget::SettingsClose);
    let close_vis = draw_interactive_surface(
        dl,
        theme,
        sl.close_btn,
        R_MED_BTN,
        c.bg_kuyu,
        c.hover_yuzey,
        c.press_yuzey,
        c.hover_border,
        close_im,
        1.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        "Kapat",
        close_vis.x + close_vis.w * 0.5,
        close_vis.y,
        close_vis.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        lerp_rgba(c.text_govde, c.text_baslik, close_im.hover),
        TextAlign::Center,
        None,
    );
}
