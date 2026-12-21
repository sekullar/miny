use ade_core::{CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::layout::{TextMeasure, measure_width, wrap_text};
use crate::motion::{InteractiveMotion, UiMotionState, lerp_rgba};
use crate::primitives::{draw_icon, draw_interactive_surface, draw_text_centered, fill_rect};
use crate::sample::RamWarningData;
use crate::state::{Banner, BannerTone};
use crate::theme::{FONT_BODY, FONT_SMALL, R_CARD, R_MED_BTN, Theme};

/// Compute required height for a [`Banner`] at `width`.
pub fn banner_height(painter: &mut CpuPainter, width: f32, data: &Banner) -> f32 {
    let text_w = (width - 14.0 * 2.0 - 16.0 - 10.0).max(120.0);
    let lines = wrap_text(
        painter,
        &data.message,
        text_w,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
    );
    let msg_h = (lines.len().max(1) as f32) * 21.0;
    let has_footer =
        data.primary_btn.is_some() || data.secondary_btn.is_some() || data.right_tag.is_some();
    if has_footer {
        12.0 + msg_h + 10.0 + 32.0 + 12.0
    } else {
        12.0 + msg_h + 12.0
    }
}

/// Compute hit rectangles for the banner's optional primary and secondary action buttons.
pub(crate) fn banner_button_rects<M: TextMeasure>(
    measurer: &mut M,
    rect: Rect,
    data: &Banner,
) -> (Option<Rect>, Option<Rect>) {
    let msg_x = rect.x + 14.0 + 16.0 + 10.0;
    let btn_h = 32.0;
    let btn_y = rect.y + rect.h - 12.0 - btn_h;

    let mut cur_x = msg_x;
    let primary = data.primary_btn.as_ref().map(|label| {
        let w = measurer.text_width(label, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 28.0;
        let r = Rect::new(cur_x, btn_y, w, btn_h);
        cur_x += w + 8.0;
        r
    });
    let secondary = data.secondary_btn.as_ref().map(|label| {
        let w = measurer.text_width(label, FONT_SMALL, FontFamily::Ui, Weight::Regular) + 24.0;
        Rect::new(cur_x, btn_y, w, btn_h)
    });
    (primary, secondary)
}

/// Draw a warning/error/info banner between the session header and terminal content.
pub fn draw_banner(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    data: &Banner,
) {
    draw_banner_animated(dl, painter, theme, rect, data, None);
}

/// Draw a warning/error/info banner with smooth hover/press feedback on primary & secondary buttons.
pub fn draw_banner_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    data: &Banner,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let (bg, icon_col, primary_bg, primary_fg, muted_fg) = match data.tone {
        BannerTone::Warning => (
            c.warn_sari_zemin,
            c.warn_sari,
            c.warn_kehribar_dugme,
            c.warn_kehribar_acik,
            c.warn_kehribar_soluk,
        ),
        BannerTone::Error => (
            c.err_gul_zemin,
            c.err_gul,
            c.err_gul_iz,
            c.err_gul,
            c.text_soluk,
        ),
        BannerTone::Info => (
            c.accent_nane_zemin,
            c.accent_nane,
            c.accent_nane_zemin_arti,
            c.accent_nane_acik,
            c.text_soluk,
        ),
    };

    fill_rect(dl, rect, bg, R_CARD);

    let icon_x = rect.x + 14.0;
    let msg_x = icon_x + 16.0 + 10.0;
    let msg_max_w = (rect.x + rect.w - 14.0 - msg_x).max(120.0);
    let lines = wrap_text(
        painter,
        &data.message,
        msg_max_w,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
    );

    let icon_name = if data.icon.is_empty() {
        match data.tone {
            BannerTone::Warning => "ram",
            BannerTone::Error => "alert",
            BannerTone::Info => "info",
        }
    } else {
        data.icon.as_str()
    };
    draw_icon(dl, icon_name, icon_x, rect.y + 14.5, 16.0, Some(icon_col));

    let mut ly = rect.y + 12.0;
    for line in &lines {
        draw_text_centered(
            dl,
            painter,
            line,
            msg_x,
            ly,
            21.0,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Regular,
            c.text_baslik,
            TextAlign::Left,
            None,
        );
        ly += 21.0;
    }

    let has_footer =
        data.primary_btn.is_some() || data.secondary_btn.is_some() || data.right_tag.is_some();
    if !has_footer {
        return;
    }

    let btn_y = ly + 10.0;
    let btn_h = 32.0;
    let mut next_x = msg_x;

    if let Some(primary) = &data.primary_btn {
        let primary_w =
            measure_width(painter, primary, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 28.0;
        let primary_rect = Rect::new(next_x, btn_y, primary_w, btn_h);
        let im = motion
            .map(|m| m.interaction(&HitTarget::BannerPrimary))
            .unwrap_or(InteractiveMotion::REST);
        let p_vis = draw_interactive_surface(
            dl,
            theme,
            primary_rect,
            R_MED_BTN,
            primary_bg,
            lerp_rgba(primary_bg, icon_col, 0.20),
            lerp_rgba(primary_bg, c.press_yuzey, 0.30),
            icon_col,
            im,
            1.0,
            false,
        );
        draw_text_centered(
            dl,
            painter,
            primary,
            p_vis.x + p_vis.w * 0.5,
            p_vis.y,
            p_vis.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            primary_fg,
            TextAlign::Center,
            None,
        );
        next_x += primary_w + 8.0;
    }

    if let Some(secondary) = &data.secondary_btn {
        let sec_w =
            measure_width(painter, secondary, FONT_SMALL, FontFamily::Ui, Weight::Regular) + 24.0;
        let sec_rect = Rect::new(next_x, btn_y, sec_w, btn_h);
        let im = motion
            .map(|m| m.interaction(&HitTarget::BannerSecondary))
            .unwrap_or(InteractiveMotion::REST);
        let s_vis = draw_interactive_surface(
            dl,
            theme,
            sec_rect,
            R_MED_BTN,
            bg,
            lerp_rgba(bg, primary_bg, 0.55),
            lerp_rgba(bg, c.press_yuzey, 0.30),
            muted_fg,
            im,
            0.0,
            false,
        );
        draw_text_centered(
            dl,
            painter,
            secondary,
            s_vis.x + s_vis.w * 0.5,
            s_vis.y,
            s_vis.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            lerp_rgba(muted_fg, c.text_baslik, im.hover),
            TextAlign::Center,
            None,
        );
    }

    if let Some(tag) = &data.right_tag {
        draw_text_centered(
            dl,
            painter,
            tag,
            rect.x + rect.w - 14.0,
            btn_y,
            btn_h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            muted_fg,
            TextAlign::Right,
            None,
        );
    }
}

/// Compute required height for the pale-yellow RAM warning banner (`Durumlar.dc.html:101-111`).
pub fn ram_banner_height(painter: &mut CpuPainter, width: f32, data: &RamWarningData) -> f32 {
    banner_height(painter, width, &Banner::from(data.clone()))
}

/// Pale-yellow RAM warning banner placed above the session area and below the session header.
pub fn draw_ram_banner(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    data: &RamWarningData,
) {
    draw_banner(dl, painter, theme, rect, &Banner::from(data.clone()));
}
