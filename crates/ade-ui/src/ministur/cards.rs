use ade_core::{CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::layout::{TextMeasure, measure_width};
use crate::motion::{InteractiveMotion, UiMotionState, lerp_rgba};
use crate::primitives::{
    draw_ai_icon_centered, draw_icon, draw_interactive_surface, draw_text_centered, fill_circle,
    fill_rect, fill_rect_stroked,
};
use crate::sample::{ChoiceCardOption, DelegationBlockStatus, Provider};
use crate::theme::{FONT_BODY, FONT_MONO_SMALL, FONT_SMALL, R_CARD, R_MED_BTN, Theme, with_alpha};

use super::measure::wrap_lines_measured;

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_delegation_sent(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    target: Provider,
    verb: &str,
    task: &str,
    scope: Option<&str>,
    status: &DelegationBlockStatus,
) {
    let c = &theme.colors;
    fill_rect(dl, rect, c.bg_blok, R_CARD);
    draw_icon(
        dl,
        "branch",
        rect.x + 14.0,
        rect.y + (rect.h - 15.0) * 0.5,
        15.0,
        Some(c.text_soluk),
    );
    let mut lx = rect.x + 14.0 + 15.0 + 10.0;
    draw_text_centered(
        dl,
        painter,
        verb,
        lx,
        rect.y,
        rect.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    lx += measure_width(painter, verb, FONT_BODY, FontFamily::Ui, Weight::Regular) + 10.0;
    draw_text_centered(
        dl,
        painter,
        task,
        lx,
        rect.y,
        rect.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        c.text_govde,
        TextAlign::Left,
        None,
    );
    lx += measure_width(painter, task, FONT_BODY, FontFamily::Ui, Weight::Regular) + 10.0;
    if let Some(sc) = scope {
        draw_text_centered(
            dl,
            painter,
            sc,
            lx,
            rect.y,
            rect.h,
            FONT_MONO_SMALL,
            FontFamily::Mono,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
    }

    match status {
        DelegationBlockStatus::Finished(dur) => {
            let tw = measure_width(painter, dur, FONT_SMALL, FontFamily::Ui, Weight::Regular);
            let tx = rect.x + rect.w - 14.0 - tw;
            draw_ai_icon_centered(dl, theme, target, tx - 6.0 - 6.5, rect.y + rect.h * 0.5, 13.0);
            draw_text_centered(
                dl,
                painter,
                dur,
                tx,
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
        DelegationBlockStatus::Running(txt) => {
            let tw = measure_width(painter, txt, FONT_SMALL, FontFamily::Ui, Weight::Regular);
            let tx = rect.x + rect.w - 14.0 - tw;
            fill_circle(
                dl,
                tx - 6.0 - 3.0,
                rect.y + rect.h * 0.5,
                6.0,
                c.accent_nane,
            );
            draw_text_centered(
                dl,
                painter,
                txt,
                tx,
                rect.y,
                rect.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                c.accent_nane,
                TextAlign::Left,
                None,
            );
        }
    }
}

pub(super) fn draw_delegation_returned(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    title: &str,
    summary: &str,
    action: &str,
) {
    let c = &theme.colors;
    fill_rect(dl, rect, c.bg_blok, R_CARD);
    draw_icon(
        dl,
        "result-return",
        rect.x + 14.0,
        rect.y + (rect.h - 15.0) * 0.5,
        15.0,
        Some(c.accent_nane),
    );
    let mut lx = rect.x + 14.0 + 15.0 + 10.0;
    draw_text_centered(
        dl,
        painter,
        title,
        lx,
        rect.y,
        rect.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    lx += measure_width(painter, title, FONT_BODY, FontFamily::Ui, Weight::Regular) + 10.0;
    draw_text_centered(
        dl,
        painter,
        summary,
        lx,
        rect.y,
        rect.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        c.text_govde,
        TextAlign::Left,
        None,
    );

    let chev_x = rect.x + rect.w - 14.0 - 12.0;
    draw_icon(
        dl,
        "chevron-right",
        chev_x,
        rect.y + (rect.h - 12.0) * 0.5,
        12.0,
        Some(c.accent_nane),
    );
    draw_text_centered(
        dl,
        painter,
        action,
        chev_x - 4.0,
        rect.y,
        rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.accent_nane,
        TextAlign::Right,
        None,
    );
}

pub(super) fn draw_delegation_error(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    title: &str,
    summary: &str,
    action: &str,
) {
    let c = &theme.colors;
    fill_rect(dl, rect, c.err_gul_zemin, R_CARD);
    draw_icon(
        dl,
        "alert",
        rect.x + 14.0,
        rect.y + (rect.h - 15.0) * 0.5,
        15.0,
        Some(c.err_gul),
    );
    let mut lx = rect.x + 14.0 + 15.0 + 10.0;
    draw_text_centered(
        dl,
        painter,
        title,
        lx,
        rect.y,
        rect.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    lx += measure_width(painter, title, FONT_BODY, FontFamily::Ui, Weight::Regular) + 10.0;
    draw_text_centered(
        dl,
        painter,
        summary,
        lx,
        rect.y,
        rect.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        c.text_govde,
        TextAlign::Left,
        None,
    );

    let chev_x = rect.x + rect.w - 14.0 - 12.0;
    draw_icon(
        dl,
        "chevron-right",
        chev_x,
        rect.y + (rect.h - 12.0) * 0.5,
        12.0,
        Some(c.err_gul),
    );
    draw_text_centered(
        dl,
        painter,
        action,
        chev_x - 4.0,
        rect.y,
        rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.err_gul,
        TextAlign::Right,
        None,
    );
}

/// Shared button geometry for an approval card so rendering and hit-testing match exactly.
#[allow(clippy::too_many_arguments)]
pub(super) fn compute_approval_button_rects<M: TextMeasure>(
    measurer: &mut M,
    rect: Rect,
    description: &str,
    allow_btn: &str,
    always_btn: &str,
    deny_btn: &str,
) -> (Rect, Rect, Rect) {
    let x = rect.x + 14.0;
    let desc_lines = wrap_lines_measured(
        measurer,
        description,
        (rect.w - 28.0).max(80.0),
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
    );
    let y = rect.y + 12.0 + 20.0 + 10.0 + (desc_lines.len().max(1) as f32) * 21.0 + 10.0;

    let allow_w =
        measurer.text_width(allow_btn, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 28.0;
    let allow_rect = Rect::new(x, y, allow_w, 32.0);

    let always_w =
        measurer.text_width(always_btn, FONT_SMALL, FontFamily::Ui, Weight::Regular) + 24.0;
    let always_rect = Rect::new(allow_rect.x + allow_rect.w + 8.0, y, always_w, 32.0);

    let deny_w =
        measurer.text_width(deny_btn, FONT_SMALL, FontFamily::Ui, Weight::Regular) + 24.0;
    let deny_rect = Rect::new(always_rect.x + always_rect.w + 8.0, y, deny_w, 32.0);
    (allow_rect, always_rect, deny_rect)
}

/// Geometry of a choice card laid out in `rect`'s width: total height and one row per option.
/// Shared by measuring, drawing and hit-testing so they always agree.
pub(super) fn choice_card_layout<M: TextMeasure>(
    measurer: &mut M,
    rect: Rect,
    header: &str,
    question: &str,
    options: &[ChoiceCardOption],
) -> (f32, Vec<Rect>) {
    let inner_w = (rect.w - 28.0).max(80.0);
    let mut y = rect.y + 12.0;
    if !header.is_empty() {
        y += 18.0;
    }
    let q_lines = wrap_lines_measured(measurer, question, inner_w, FONT_BODY, FontFamily::Ui, Weight::Bold);
    y += q_lines.len().max(1) as f32 * 21.0 + 10.0;
    let mut rows = Vec::with_capacity(options.len());
    for o in options {
        let desc_lines = if o.description.is_empty() {
            0
        } else {
            wrap_lines_measured(measurer, &o.description, inner_w - 52.0, FONT_SMALL, FontFamily::Ui, Weight::Regular).len()
        };
        let h = 10.0 + 20.0 + desc_lines as f32 * 17.0 + 10.0;
        rows.push(Rect::new(rect.x + 14.0, y, inner_w, h));
        y += h + 6.0;
    }
    ((y - rect.y + 6.0).max(48.0), rows)
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_choice_card(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    header: &str,
    question: &str,
    options: &[ChoiceCardOption],
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    fill_rect_stroked(dl, rect, c.bg_yuzey, R_CARD, with_alpha(c.accent_nane, 0.55), 1.0);
    let x = rect.x + 14.0;
    let inner_w = (rect.w - 28.0).max(80.0);
    let mut y = rect.y + 12.0;
    if !header.is_empty() {
        draw_text_centered(
            dl, painter, header, x, y, 18.0, FONT_SMALL, FontFamily::Ui, Weight::Regular,
            c.text_soluk, TextAlign::Left, Some(inner_w),
        );
        y += 18.0;
    }
    for line in wrap_lines_measured(painter, question, inner_w, FONT_BODY, FontFamily::Ui, Weight::Bold) {
        draw_text_centered(
            dl, painter, &line, x, y, 21.0, FONT_BODY, FontFamily::Ui, Weight::Bold,
            c.text_govde, TextAlign::Left, None,
        );
        y += 21.0;
    }
    let (_, rows) = choice_card_layout(painter, rect, header, question, options);
    for (idx, (o, row)) in options.iter().zip(rows.iter()).enumerate() {
        let im = motion
            .map(|m| m.interaction(&HitTarget::MinisturChoice(idx)))
            .unwrap_or(InteractiveMotion::REST);
        let vis = draw_interactive_surface(
            dl, theme, *row, R_MED_BTN, c.bg_zemin, c.hover_yuzey, c.press_yuzey, c.accent_nane, im, 0.0, false,
        );
        // Number badge, then label and description.
        let bx = vis.x + 12.0;
        fill_circle(dl, bx + 10.0, vis.y + 20.0, 10.0, c.accent_nane_zemin);
        draw_text_centered(
            dl, painter, &(idx + 1).to_string(), bx + 10.0, vis.y + 10.0, 20.0, FONT_SMALL,
            FontFamily::Ui, Weight::Bold, c.accent_nane_acik, TextAlign::Center, None,
        );
        let tx = bx + 28.0;
        draw_text_centered(
            dl, painter, &o.label, tx, vis.y + 10.0, 20.0, FONT_BODY, FontFamily::Ui, Weight::Regular,
            c.text_govde, TextAlign::Left, Some((vis.w - 52.0).max(40.0)),
        );
        if !o.description.is_empty() {
            let mut dy = vis.y + 30.0;
            for line in wrap_lines_measured(painter, &o.description, row.w - 52.0, FONT_SMALL, FontFamily::Ui, Weight::Regular) {
                draw_text_centered(
                    dl, painter, &line, tx, dy, 17.0, FONT_SMALL, FontFamily::Ui, Weight::Regular,
                    c.text_soluk, TextAlign::Left, None,
                );
                dy += 17.0;
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
pub(super) fn draw_approval_card(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    command: &str,
    description: &str,
    allow_btn: &str,
    always_btn: &str,
    deny_btn: &str,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    fill_rect(dl, rect, c.warn_kehribar_zemin, R_CARD);
    let mut y = rect.y + 12.0;
    let x = rect.x + 14.0;

    fill_circle(dl, x + 3.5, y + 10.0, 7.0, c.warn_kehribar);
    let lbl_x = x + 7.0 + 10.0;
    draw_text_centered(
        dl,
        painter,
        "Onay istiyor",
        lbl_x,
        y,
        20.0,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
        c.warn_kehribar,
        TextAlign::Left,
        None,
    );
    let lbl_w = measure_width(
        painter,
        "Onay istiyor",
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
    );
    draw_text_centered(
        dl,
        painter,
        command,
        lbl_x + lbl_w + 10.0,
        y,
        20.0,
        FONT_MONO_SMALL,
        FontFamily::Mono,
        Weight::Regular,
        c.text_govde,
        TextAlign::Left,
        Some((rect.w - 28.0 - lbl_w - 27.0).max(80.0)),
    );
    y += 20.0 + 10.0;

    let desc_lines = wrap_lines_measured(
        painter,
        description,
        (rect.w - 28.0).max(80.0),
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
    );
    for line in &desc_lines {
        draw_text_centered(
            dl,
            painter,
            line,
            x,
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

    let (allow_rect, always_rect, deny_rect) =
        compute_approval_button_rects(painter, rect, description, allow_btn, always_btn, deny_btn);
    let allow_im = motion
        .map(|m| m.interaction(&HitTarget::MinisturApproveAllow))
        .unwrap_or(InteractiveMotion::REST);
    let allow_vis = draw_interactive_surface(
        dl,
        theme,
        allow_rect,
        R_MED_BTN,
        c.warn_kehribar_dugme,
        lerp_rgba(c.warn_kehribar_dugme, c.warn_kehribar, 0.25),
        c.press_yuzey,
        c.warn_kehribar,
        allow_im,
        1.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        allow_btn,
        allow_vis.x + allow_vis.w * 0.5,
        allow_vis.y,
        allow_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.warn_kehribar_acik,
        TextAlign::Center,
        None,
    );

    let always_im = motion
        .map(|m| m.interaction(&HitTarget::MinisturApproveAlways))
        .unwrap_or(InteractiveMotion::REST);
    let always_vis = draw_interactive_surface(
        dl,
        theme,
        always_rect,
        R_MED_BTN,
        c.warn_kehribar_zemin,
        c.hover_yuzey,
        c.press_yuzey,
        c.warn_kehribar,
        always_im,
        0.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        always_btn,
        always_vis.x + always_vis.w * 0.5,
        always_vis.y,
        always_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        lerp_rgba(c.warn_kehribar_soluk, c.warn_kehribar_acik, always_im.hover),
        TextAlign::Center,
        None,
    );

    let deny_im = motion
        .map(|m| m.interaction(&HitTarget::MinisturApproveDeny))
        .unwrap_or(InteractiveMotion::REST);
    let deny_vis = draw_interactive_surface(
        dl,
        theme,
        deny_rect,
        R_MED_BTN,
        c.warn_kehribar_zemin,
        c.err_gul_zemin,
        c.press_yuzey,
        c.err_gul,
        deny_im,
        0.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        deny_btn,
        deny_vis.x + deny_vis.w * 0.5,
        deny_vis.y,
        deny_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        lerp_rgba(c.warn_kehribar_soluk, c.err_gul, deny_im.hover),
        TextAlign::Center,
        None,
    );
}
