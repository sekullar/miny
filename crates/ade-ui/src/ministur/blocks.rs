use ade_core::{Command, CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::layout::measure_width;
use crate::motion::{InteractiveMotion, UiMotionState, lerp_rgba};
use crate::primitives::{
    ChevronDir, draw_chevron, draw_icon, draw_interactive_surface, draw_text_centered, fill_circle,
    fill_rect, fill_rect_stroked,
};
use crate::sample::{
    MinisturBlock, MinisturToolRow, SpanKind, StyledSpan, TermLineBg, ToolIconKind, span_color,
};
use crate::theme::{
    FONT_BODY, FONT_MINISTUR_BODY, FONT_MONO_SMALL, FONT_SMALL, R_BADGE, R_BUBBLE, R_ROW,
    R_SMALL_BTN, Theme, with_alpha,
};

use super::cards::{
    draw_approval_card, draw_delegation_error, draw_delegation_returned, draw_delegation_sent,
};
use super::measure::{
    TABLE_FONT, TABLE_LINE_H, TABLE_PAD_X, TABLE_PAD_Y, layout_inline_spans, measure_tool_row_height,
    table_layout, weight_for, wrap_lines_measured,
};

pub(super) fn draw_block(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    block: &MinisturBlock,
    motion: Option<&UiMotionState>,
) {
    match block {
        MinisturBlock::UserBubble(text) => draw_user_bubble(dl, painter, theme, rect, text),
        MinisturBlock::Thinking(label) => draw_thinking(dl, painter, theme, rect, label, motion),
        MinisturBlock::Table { header, rows } => draw_table(dl, painter, theme, rect, header, rows),
        MinisturBlock::ToolGroup(rows) => draw_tool_group(dl, painter, theme, rect, rows, motion),
        MinisturBlock::Paragraph(spans) => draw_paragraph(dl, painter, theme, rect, spans),
        MinisturBlock::CodeBlock { language, lines } => {
            draw_code_block(dl, painter, theme, rect, language.as_deref(), lines)
        }
        MinisturBlock::EditWithDiff {
            file,
            added,
            removed,
            lines,
            more_label,
        } => draw_edit_with_diff(
            dl, painter, theme, rect, file, *added, *removed, lines, more_label,
        ),
        MinisturBlock::DelegationSent {
            target,
            verb,
            task,
            scope,
            status,
        } => draw_delegation_sent(
            dl,
            painter,
            theme,
            rect,
            *target,
            verb,
            task,
            scope.as_deref(),
            status,
        ),
        MinisturBlock::DelegationReturned {
            title,
            summary,
            action,
        } => draw_delegation_returned(dl, painter, theme, rect, title, summary, action),
        MinisturBlock::DelegationError {
            title,
            summary,
            action,
        } => draw_delegation_error(dl, painter, theme, rect, title, summary, action),
        MinisturBlock::ChoiceCard { header, question, options } => {
            super::cards::draw_choice_card(dl, painter, theme, rect, header, question, options, motion)
        }
        MinisturBlock::ApprovalCard {
            command,
            description,
            allow_btn,
            always_btn,
            deny_btn,
        } => draw_approval_card(
            dl,
            painter,
            theme,
            rect,
            command,
            description,
            allow_btn,
            always_btn,
            deny_btn,
            motion,
        ),
    }
}

fn draw_user_bubble(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    text: &str,
) {
    let c = &theme.colors;
    let max_bubble_w = rect.w.min(620.0);
    let lines = wrap_lines_measured(
        painter,
        text,
        (max_bubble_w - 32.0).max(60.0),
        FONT_MINISTUR_BODY,
        FontFamily::Ui,
        Weight::Regular,
    );
    let longest = lines
        .iter()
        .map(|l| {
            measure_width(
                painter,
                l,
                FONT_MINISTUR_BODY,
                FontFamily::Ui,
                Weight::Regular,
            )
        })
        .fold(0.0_f32, f32::max);
    let bubble_w = (longest + 32.0).clamp(64.0, max_bubble_w);
    let bubble_rect = Rect::new(rect.x + rect.w - bubble_w, rect.y, bubble_w, rect.h);
    fill_rect_stroked(
        dl,
        bubble_rect,
        c.bg_yuzey,
        R_BUBBLE,
        with_alpha(c.line_iz, 0.7),
        1.0,
    );

    let mut ly = bubble_rect.y + 11.0;
    for line in &lines {
        draw_text_centered(
            dl,
            painter,
            line,
            bubble_rect.x + 16.0,
            ly,
            23.0,
            FONT_MINISTUR_BODY,
            FontFamily::Ui,
            Weight::Regular,
            c.text_govde,
            TextAlign::Left,
            Some((bubble_rect.w - 32.0).max(24.0)),
        );
        ly += 23.0;
    }
}

fn draw_thinking(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    label: &str,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let phase = motion.map_or(0, |m| m.mascot_phase) % 4;
    let cx = rect.x + 7.0;
    let cy = rect.y + rect.h * 0.5;
    // Calm orbital thinking dot: small center pulse + orbiting satellite pixel (only rendered when live-working)
    fill_circle(dl, cx, cy, 4.5, with_alpha(c.accent_nane, 0.35));
    let (ox, oy) = match phase {
        0 => (0.0, -3.5),
        1 => (3.5, 0.0),
        2 => (0.0, 3.5),
        _ => (-3.5, 0.0),
    };
    fill_circle(dl, cx + ox, cy + oy, 2.2, c.accent_nane);
    let parts: Vec<&str> = label.splitn(2, " · ").collect();
    let main_txt = parts[0];
    draw_text_centered(
        dl,
        painter,
        main_txt,
        rect.x + 18.0,
        rect.y,
        rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.accent_nane,
        TextAlign::Left,
        None,
    );
    if let Some(detail) = parts.get(1) {
        let mw = measure_width(painter, main_txt, FONT_SMALL, FontFamily::Ui, Weight::Bold);
        draw_text_centered(
            dl,
            painter,
            &format!(" · {detail}"),
            rect.x + 18.0 + mw,
            rect.y,
            rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            Some((rect.w - 24.0 - mw).max(40.0)),
        );
    }
}

fn draw_tool_group(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    rows: &[MinisturToolRow],
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let mut ry = rect.y;
    for row in rows {
        let has_detail = row.detail.as_deref().is_some_and(|d| !d.trim().is_empty());
        let header_rect = Rect::new(rect.x, ry, rect.w, 28.0);
        let im = if has_detail {
            motion
                .map(|m| m.interaction(&HitTarget::MinisturToolToggle(row.id)))
                .unwrap_or(InteractiveMotion::REST)
        } else {
            InteractiveMotion::REST
        };

        let vis = if has_detail && (im.hover > 0.01 || im.press > 0.01 || row.expanded) {
            draw_interactive_surface(
                dl,
                theme,
                header_rect,
                R_SMALL_BTN,
                if row.expanded { c.bg_blok } else { c.bg_zemin },
                c.bg_blok,
                c.press_yuzey,
                c.line_iz,
                im,
                0.0,
                false,
            )
        } else {
            header_rect
        };

        let icon_name = match row.icon {
            ToolIconKind::FileRead => "file-read",
            ToolIconKind::Search => "search",
            ToolIconKind::Edit => "edit",
        };
        let pad_x = if has_detail { 6.0 } else { 0.0 };
        draw_icon(
            dl,
            icon_name,
            vis.x + pad_x,
            vis.y + (vis.h - 15.0) * 0.5,
            15.0,
            Some(lerp_rgba(c.text_soluk, c.accent_nane, im.hover)),
        );
        let verb_x = vis.x + pad_x + 15.0 + 9.0;
        draw_text_centered(
            dl,
            painter,
            &row.verb,
            verb_x,
            vis.y,
            vis.h,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        let verb_w = measure_width(
            painter,
            &row.verb,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Regular,
        );

        let right_chevron_space = if has_detail { 20.0 } else { 0.0 };
        let sum_w = if row.summary.is_empty() {
            0.0
        } else {
            measure_width(
                painter,
                &row.summary,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
            ) + 12.0
        };
        let target_x = verb_x + verb_w + 10.0;
        let target_max_w =
            (vis.x + vis.w - pad_x - right_chevron_space - sum_w - 8.0 - target_x).max(40.0);
        draw_text_centered(
            dl,
            painter,
            &row.target,
            target_x,
            vis.y,
            vis.h,
            FONT_MONO_SMALL,
            FontFamily::Mono,
            Weight::Regular,
            c.text_govde,
            TextAlign::Left,
            Some(target_max_w),
        );
        if !row.summary.is_empty() {
            draw_text_centered(
                dl,
                painter,
                &row.summary,
                vis.x + vis.w - pad_x - right_chevron_space,
                vis.y,
                vis.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                c.text_en_soluk,
                TextAlign::Right,
                None,
            );
        }
        if has_detail {
            draw_chevron(
                dl,
                vis.x + vis.w - pad_x - 11.0,
                vis.y + (vis.h - 10.0) * 0.5,
                10.0,
                if row.expanded {
                    ChevronDir::Up
                } else {
                    ChevronDir::Down
                },
                lerp_rgba(c.text_en_soluk, c.text_baslik, im.hover),
            );
        }

        let row_h = measure_tool_row_height(painter, rect.w, row.detail.as_deref(), row.expanded);
        if row.expanded
            && let Some(detail) = row.detail.as_deref()
            && !detail.trim().is_empty()
        {
            let drawer_y = ry + 32.0;
            let drawer_h = (row_h - 34.0).max(24.0);
            let drawer_rect = Rect::new(rect.x + 12.0, drawer_y, (rect.w - 12.0).max(80.0), drawer_h);
            fill_rect_stroked(
                dl,
                drawer_rect,
                c.bg_kuyu,
                R_SMALL_BTN,
                with_alpha(c.line_iz, 0.7),
                1.0,
            );
            dl.push(Command::PushClip(drawer_rect));
            let lines = wrap_lines_measured(
                painter,
                detail,
                (drawer_rect.w - 24.0).max(60.0),
                FONT_MONO_SMALL - 0.5,
                FontFamily::Mono,
                Weight::Regular,
            );
            let mut dy = drawer_rect.y + 7.0;
            for line in lines.iter().take(14) {
                draw_text_centered(
                    dl,
                    painter,
                    line,
                    drawer_rect.x + 12.0,
                    dy,
                    18.0,
                    FONT_MONO_SMALL - 0.5,
                    FontFamily::Mono,
                    Weight::Regular,
                    c.text_soluk,
                    TextAlign::Left,
                    Some((drawer_rect.w - 24.0).max(40.0)),
                );
                dy += 18.0;
            }
            dl.push(Command::PopClip);
        }

        ry += row_h + 4.0;
    }
}

fn draw_table(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    header: &[String],
    rows: &[Vec<String>],
) {
    let c = &theme.colors;
    let layout = table_layout(painter, rect.w, header, rows);
    let grid = with_alpha(c.line_iz, 0.75);
    fill_rect(dl, rect, c.bg_blok, R_ROW);
    let head_h = layout.row_h[0];
    fill_rect(
        dl,
        Rect::new(rect.x + 1.0, rect.y + 1.0, rect.w - 2.0, head_h - 1.0),
        c.bg_kuyu,
        0.0,
    );
    dl.push(Command::PushClip(rect));
    let mut y = rect.y;
    for (r, h) in layout.row_h.iter().enumerate() {
        if r > 0 {
            fill_rect(dl, Rect::new(rect.x, y, rect.w, 1.0), grid, 0.0);
        }
        let mut x = rect.x;
        for (col, cw) in layout.col_w.iter().enumerate() {
            if col > 0 {
                fill_rect(dl, Rect::new(x, y, 1.0, *h), grid, 0.0);
            }
            for (i, line) in layout.cells[r][col].iter().enumerate() {
                if line.is_empty() {
                    continue;
                }
                draw_text_centered(
                    dl,
                    painter,
                    line,
                    x + TABLE_PAD_X,
                    y + TABLE_PAD_Y + i as f32 * TABLE_LINE_H,
                    TABLE_LINE_H,
                    TABLE_FONT,
                    FontFamily::Ui,
                    if r == 0 { Weight::Bold } else { Weight::Regular },
                    if r == 0 { c.text_baslik } else { c.text_govde },
                    TextAlign::Left,
                    Some((cw - 2.0 * TABLE_PAD_X).max(24.0)),
                );
            }
            x += cw;
        }
        y += h;
    }
    dl.push(Command::PopClip);
    fill_rect_stroked(
        dl,
        rect,
        crate::theme::TRANSPARENT,
        R_ROW,
        with_alpha(c.line_iz, 0.9),
        1.0,
    );
}

fn draw_paragraph(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    spans: &[StyledSpan],
) {
    let lines = layout_inline_spans(painter, spans, rect.w);
    let mut ly = rect.y;
    for line in lines {
        let mut lx = rect.x;
        for run in line {
            let (font, size) = match run.kind {
                SpanKind::InlineCode | SpanKind::InlineCodeAmber => (FontFamily::Mono, 13.5),
                _ => (FontFamily::Ui, FONT_MINISTUR_BODY),
            };
            draw_text_centered(
                dl,
                painter,
                &run.text,
                lx,
                ly,
                24.0,
                size,
                font,
                weight_for(run.kind),
                span_color(theme, run.kind),
                TextAlign::Left,
                Some((rect.x + rect.w - lx).max(16.0)),
            );
            lx += run.width;
        }
        ly += 24.0;
    }
}

fn draw_code_block(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    language: Option<&str>,
    lines: &[String],
) {
    let c = &theme.colors;
    fill_rect_stroked(
        dl,
        rect,
        c.bg_blok,
        R_ROW,
        with_alpha(c.line_iz, 0.8),
        1.0,
    );
    dl.push(Command::PushClip(rect));
    let mut y = rect.y + 8.0;
    if let Some(lang) = language.filter(|l| !l.trim().is_empty()) {
        let badge_w = measure_width(painter, lang, FONT_SMALL - 1.0, FontFamily::Mono, Weight::Regular) + 12.0;
        let badge = Rect::new(rect.x + rect.w - 10.0 - badge_w, rect.y + 6.0, badge_w, 18.0);
        fill_rect(dl, badge, c.bg_kuyu, R_BADGE);
        draw_text_centered(
            dl,
            painter,
            lang,
            badge.x + badge.w * 0.5,
            badge.y,
            badge.h,
            FONT_SMALL - 1.0,
            FontFamily::Mono,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Center,
            None,
        );
        y += 20.0;
    }
    let inner_w = (rect.w - 28.0).max(80.0);
    let mut emitted = 0usize;
    for raw in lines.iter().take(40) {
        let wrapped = wrap_lines_measured(
            painter,
            raw,
            inner_w,
            FONT_MONO_SMALL,
            FontFamily::Mono,
            Weight::Regular,
        );
        for wline in wrapped {
            if emitted >= 40 {
                break;
            }
            draw_text_centered(
                dl,
                painter,
                &wline,
                rect.x + 14.0,
                y,
                19.0,
                FONT_MONO_SMALL,
                FontFamily::Mono,
                Weight::Regular,
                c.text_govde,
                TextAlign::Left,
                Some(inner_w),
            );
            y += 19.0;
            emitted += 1;
        }
    }
    dl.push(Command::PopClip);
}

#[allow(clippy::too_many_arguments)]
fn draw_edit_with_diff(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    file: &str,
    added: u32,
    removed: u32,
    lines: &[(TermLineBg, String)],
    more_label: &str,
) {
    let c = &theme.colors;
    draw_icon(dl, "edit", rect.x, rect.y + 4.5, 15.0, Some(c.text_soluk));
    let verb_x = rect.x + 15.0 + 10.0;
    draw_text_centered(
        dl,
        painter,
        "Düzenledi",
        verb_x,
        rect.y,
        24.0,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    let verb_w = measure_width(
        painter,
        "Düzenledi",
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
    );
    let add_str = format!("+{added}");
    let rem_str = format!("−{removed}");
    let rem_w = measure_width(painter, &rem_str, FONT_SMALL, FontFamily::Ui, Weight::Bold);
    let add_w = measure_width(painter, &add_str, FONT_SMALL, FontFamily::Ui, Weight::Bold);
    let stats_x = rect.x + rect.w - rem_w - 6.0 - add_w;

    draw_text_centered(
        dl,
        painter,
        file,
        verb_x + verb_w + 10.0,
        rect.y,
        24.0,
        FONT_MONO_SMALL,
        FontFamily::Mono,
        Weight::Regular,
        c.text_govde,
        TextAlign::Left,
        Some((stats_x - 16.0 - (verb_x + verb_w + 10.0)).max(60.0)),
    );
    draw_text_centered(
        dl,
        painter,
        &add_str,
        stats_x,
        rect.y,
        24.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.diff_ekle,
        TextAlign::Left,
        None,
    );
    draw_text_centered(
        dl,
        painter,
        &rem_str,
        rect.x + rect.w,
        rect.y,
        24.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.err_gul,
        TextAlign::Right,
        None,
    );

    let diff_y = rect.y + 24.0 + 8.0;
    let diff_rect = Rect::new(rect.x, diff_y, rect.w, (rect.h - 32.0).max(24.0));
    fill_rect_stroked(
        dl,
        diff_rect,
        c.bg_blok,
        R_ROW,
        with_alpha(c.line_iz, 0.7),
        1.0,
    );
    dl.push(Command::PushClip(diff_rect));

    let mut dy = diff_rect.y + 8.0;
    for (bg, line_txt) in lines {
        let (row_bg, fg) = match bg {
            TermLineBg::DiffAdd => (Some(c.diff_ekle_zemin), c.diff_ekle),
            TermLineBg::DiffDel => (Some(c.err_gul_zemin), c.err_gul),
            TermLineBg::None => (None, c.text_soluk),
        };
        if let Some(bg_col) = row_bg {
            fill_rect(
                dl,
                Rect::new(diff_rect.x, dy, diff_rect.w, 20.0),
                bg_col,
                0.0,
            );
        }
        draw_text_centered(
            dl,
            painter,
            line_txt,
            diff_rect.x + 14.0,
            dy,
            20.0,
            FONT_MONO_SMALL,
            FontFamily::Mono,
            Weight::Regular,
            fg,
            TextAlign::Left,
            Some((diff_rect.w - 28.0).max(40.0)),
        );
        dy += 20.0;
    }
    if !more_label.is_empty() {
        draw_text_centered(
            dl,
            painter,
            more_label,
            diff_rect.x + 14.0,
            dy,
            20.0,
            FONT_MONO_SMALL,
            FontFamily::Mono,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            None,
        );
    }
    dl.push(Command::PopClip);
}
