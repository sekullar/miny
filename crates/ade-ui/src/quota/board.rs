use ade_core::{Command, CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::layout::{WindowLayout, measure_width, wrap_text};
use crate::primitives::{draw_text_centered, fill_rect_shadow};
use crate::sample::{AgyPopoverGroup, QuotaScenario};
use crate::state::QuotaDisplayMode;
use crate::theme::{
    FONT_BODY, FONT_MINISTUR_BODY, FONT_SESSION_TITLE, FONT_SMALL, QUOTA_STRIP_H, R_CARD, Theme,
};

use super::QUOTA_POPOVER_BAR_WIDTH;
use super::density::QuotaDensity;
use super::strip::{draw_quota_bar_row, draw_quota_strip};

/// Compute the floating popover rectangle anchored directly above the agy quota chip/strip.
pub fn compute_agy_popover_rect(
    layout: &WindowLayout,
    groups: &[AgyPopoverGroup],
    anchor_right_x: Option<f32>,
) -> Rect {
    let max_w = (layout.quota_strip.w - 16.0).max(240.0);
    let pop_w = 456.0_f32.min(max_w);
    let mut inner_h = 24.0_f32;
    for (idx, gr) in groups.iter().enumerate() {
        if idx > 0 {
            inner_h += 10.0;
        }
        inner_h += 18.0 + 4.0 + (gr.bars.len() as f32) * 20.0;
    }
    let pop_h = inner_h.max(64.0);
    let min_x = layout.quota_strip.x + 8.0;
    let max_x = (layout.quota_strip.x + layout.quota_strip.w - 8.0 - pop_w).max(min_x);
    let desired_right =
        anchor_right_x.unwrap_or(layout.quota_strip.x + layout.quota_strip.w - 12.0);
    let pop_x = (desired_right - pop_w).clamp(min_x, max_x);
    let pop_y = (layout.quota_strip.y - 8.0 - pop_h).max(layout.tab_bar.y + layout.tab_bar.h + 8.0);
    Rect::new(pop_x, pop_y, pop_w, pop_h)
}

/// Floating agy 2-group popover panel (`QuotaDisplayMode::Used` default).
pub fn draw_agy_group_popover(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    groups: &[AgyPopoverGroup],
) {
    draw_agy_group_popover_with_mode(dl, painter, theme, rect, groups, QuotaDisplayMode::Used);
}

/// Floating agy 2-group popover panel respecting `mode` (`Kullanılan` / `Kalan`).
pub fn draw_agy_group_popover_with_mode(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    groups: &[AgyPopoverGroup],
    mode: QuotaDisplayMode,
) {
    let c = &theme.colors;
    fill_rect_shadow(
        dl,
        rect,
        c.bg_yuzey,
        R_CARD,
        (0.0, 6.0, 8.0, c.shadow_popover),
    );

    let mut gy = rect.y + 12.0;
    let gx = rect.x + 14.0;
    let gw = rect.w - 28.0;

    for (idx, gr) in groups.iter().enumerate() {
        if idx > 0 {
            gy += 10.0;
        }
        if !gr.active {
            dl.push(Command::Opacity(0.7));
        }
        draw_text_centered(
            dl,
            painter,
            &gr.name,
            gx,
            gy,
            18.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            if gr.active {
                c.accent_nane
            } else {
                c.text_ikincil
            },
            TextAlign::Left,
            None,
        );
        draw_text_centered(
            dl,
            painter,
            &gr.hint,
            gx + gw,
            gy,
            18.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Right,
            None,
        );
        gy += 18.0 + 4.0;

        for bar in &gr.bars {
            draw_quota_bar_row(
                dl,
                painter,
                theme,
                gx,
                gy,
                QUOTA_POPOVER_BAR_WIDTH,
                bar,
                QuotaDensity::TightText,
                mode,
            );
            gy += 16.0 + 4.0;
        }
        if !gr.active {
            dl.push(Command::Opacity(1.0));
        }
    }
}

/// Full 1400×1160 Quota variants artboard matching `design/checkpoint4/Kota.dc.html`.
pub fn draw_quota_board(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    width: f32,
    scenarios: &[QuotaScenario],
) {
    let c = &theme.colors;
    let pad_x = 68.0;
    let strip_w = (width - pad_x * 2.0).min(1264.0);
    let mut y = 52.0;

    draw_text_centered(
        dl,
        painter,
        "Kota şeridi: gerçek veriye göre varyantlar",
        pad_x,
        y,
        40.0,
        32.0,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        None,
    );
    y += 40.0 + 8.0;

    let intro = "Her çubuk KALAN yüzdeyi gösterir (kaynak çoğu yerde \"kullanılan\" verir, Miny çevirir). Claude 5 saatlik + haftalık; Codex tek 30 günlük pencere ve anlık görüntü olduğu için son güncelleme saati; agy iki model grubu, her biri ayrı kotalı. Veri yoksa gri ve sessiz.";
    for line in wrap_text(
        painter,
        intro,
        strip_w.min(1180.0),
        FONT_MINISTUR_BODY,
        FontFamily::Ui,
        Weight::Regular,
    ) {
        draw_text_centered(
            dl,
            painter,
            &line,
            pad_x,
            y,
            24.0,
            FONT_MINISTUR_BODY,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        y += 24.0;
    }
    y += 28.0;

    for sc in scenarios {
        draw_text_centered(
            dl,
            painter,
            &sc.label,
            pad_x,
            y,
            22.0,
            FONT_SESSION_TITLE,
            FontFamily::Ui,
            Weight::Bold,
            c.text_baslik,
            TextAlign::Left,
            None,
        );
        let lw = measure_width(
            painter,
            &sc.label,
            FONT_SESSION_TITLE,
            FontFamily::Ui,
            Weight::Bold,
        );
        draw_text_centered(
            dl,
            painter,
            &sc.desc,
            pad_x + lw + 14.0,
            y,
            22.0,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            Some((strip_w - lw - 14.0).max(120.0)),
        );
        y += 22.0 + 8.0;

        draw_quota_strip(
            dl,
            painter,
            theme,
            Rect::new(pad_x, y, strip_w, QUOTA_STRIP_H),
            &sc.providers,
        );
        y += QUOTA_STRIP_H;

        if let Some(groups) = &sc.popover_groups {
            y += 8.0;
            let pop_w = 408.0;
            let pop_h = 12.0 + 12.0 + (groups.len() as f32) * (18.0 + 4.0 + 2.0 * 20.0) + 10.0;
            let pop_rect = Rect::new(pad_x + strip_w - 60.0 - pop_w, y, pop_w, pop_h);
            draw_agy_group_popover(dl, painter, theme, pop_rect, groups);
            y += pop_h;
        }
        y += 22.0;
    }

    y += 10.0;
    let col_gap = 40.0;
    let col_w = (strip_w - col_gap * 2.0) / 3.0;
    let notes = [
        (
            "Renk kuralı (değişmedi)",
            "nane normal, soluk sarı %15 altı, gül kurusu bitti ve \"… sonra açılır\".",
        ),
        (
            "Veri yok, eski veri",
            "Okunamayınca çubuk boş gri iz, \"–\" ve \"bilinmiyor\". Hata değil, kırmızı yok. Eski veri soluk çizilir, saatin yanında \"eski\" yazar.",
        ),
        (
            "agy model grupları",
            "Kullanılan modelin grubu şeritte; öteki grup tek düğme. Tıklayınca iki grup açılır. Free/Plus'ta yalnız haftalık, Workspace'te sayı yok.",
        ),
    ];
    for (idx, (title, body)) in notes.iter().enumerate() {
        let cx = pad_x + (idx as f32) * (col_w + col_gap);
        draw_text_centered(
            dl,
            painter,
            title,
            cx,
            y,
            22.0,
            FONT_MINISTUR_BODY,
            FontFamily::Ui,
            Weight::Bold,
            c.text_baslik,
            TextAlign::Left,
            None,
        );
        let mut by = y + 28.0;
        for line in wrap_text(
            painter,
            body,
            col_w,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Regular,
        ) {
            draw_text_centered(
                dl,
                painter,
                &line,
                cx,
                by,
                21.0,
                FONT_BODY,
                FontFamily::Ui,
                Weight::Regular,
                c.text_soluk,
                TextAlign::Left,
                None,
            );
            by += 21.0;
        }
    }
}
