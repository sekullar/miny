use ade_core::{Command, CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::layout::measure_width;
use crate::motion::{InteractiveMotion, UiMotionState, lerp_rgba};
use crate::primitives::{
    ChevronDir, draw_ai_icon_centered, draw_chevron, draw_icon, draw_interactive_surface,
    draw_text_centered, fill_circle, fill_rect,
};
use crate::sample::{Provider, QuotaBarData, QuotaProviderData};
use crate::state::{QuotaDisplayMode, QuotaProviderState};
use crate::theme::{FONT_BODY, FONT_SMALL, R_QUOTA_BAR, R_ROW, Theme};

use super::density::{
    QuotaDensity, capsule_rects, empty_hint_for, format_bar_label, format_chip_label,
    format_codex_note, format_reset_text, select_quota_density, select_quota_density_states,
    short_window_tag,
};

/// Floating sibling-capsule quota strip (Phase 6.2 polished Alternative C).
///
/// Architectural symmetry with top floating tabs:
/// - Each provider occupies an equal-width floating capsule (`bg_blok`, radius `10 px`, `10 px` gap).
/// - Top line holds `[Icon] [Name]` left and `[Primary %] [Secondary %] [Reset / Chip]` right.
/// - Bottom anchors a full-width `3.5 px` rounded progress track (split 62%/38% when 2 windows exist).
/// - Empty / error states omit the track and display calm, actionable Turkish guidance centered vertically.
pub fn draw_quota_strip(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    providers: &[QuotaProviderData],
) {
    let density = select_quota_density(painter, rect.w, providers);
    let cells = capsule_rects(rect, providers.len());
    for (idx, (p, cell)) in providers.iter().zip(cells).enumerate() {
        draw_quota_capsule_data(
            dl,
            painter,
            theme,
            cell,
            idx,
            p,
            density,
            QuotaDisplayMode::Used,
            None,
            None,
        );
    }
}

/// Draw the live Phase 4/6 quota strip from `&[QuotaProviderState]` (settled / non-animated).
pub fn draw_quota_strip_live(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    states: &[QuotaProviderState],
) {
    draw_quota_strip_live_with_mode(
        dl,
        painter,
        theme,
        rect,
        states,
        QuotaDisplayMode::Used,
        false,
        false,
        None,
    );
}

/// Draw the live quota strip with optional `"yenileniyor…"` state and smooth ease-out bar animation.
pub fn draw_quota_strip_live_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    states: &[QuotaProviderState],
    refreshing: bool,
    motion: Option<&UiMotionState>,
) {
    draw_quota_strip_live_with_mode(
        dl,
        painter,
        theme,
        rect,
        states,
        QuotaDisplayMode::Used,
        refreshing,
        false,
        motion,
    );
}

/// Draw the live quota strip respecting `mode` (`Kullanılan` / `Kalan`), agy refresh, and
/// Claude messageless `/usage` probing indicator.
#[allow(clippy::too_many_arguments)]
pub fn draw_quota_strip_live_with_mode(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    states: &[QuotaProviderState],
    mode: QuotaDisplayMode,
    refreshing: bool,
    claude_probing: bool,
    motion: Option<&UiMotionState>,
) {
    let density = select_quota_density_states(rect.w, states);
    let cells = capsule_rects(rect, states.len());
    for (idx, (state, cell)) in states.iter().zip(cells).enumerate() {
        let active_status: Option<&'static str> = match state.provider() {
            Provider::Agy if refreshing => Some("yenileniyor…"),
            Provider::Claude if claude_probing => Some("mesajsız okunuyor…"),
            _ => None,
        };
        match state {
            QuotaProviderState::Unknown { provider } => {
                draw_quota_capsule_unknown(
                    dl,
                    painter,
                    theme,
                    cell,
                    idx,
                    *provider,
                    density,
                    active_status,
                    motion,
                );
            }
            QuotaProviderState::Error { provider, reason } => {
                draw_quota_capsule_error(
                    dl,
                    painter,
                    theme,
                    cell,
                    idx,
                    *provider,
                    reason,
                    density,
                    active_status,
                    motion,
                );
            }
            QuotaProviderState::Data(p) => {
                draw_quota_capsule_data(
                    dl,
                    painter,
                    theme,
                    cell,
                    idx,
                    p,
                    density,
                    mode,
                    active_status,
                    motion,
                );
            }
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn draw_quota_capsule_unknown(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    cell: Rect,
    idx: usize,
    provider: Provider,
    density: QuotaDensity,
    active_status: Option<&str>,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let im = motion
        .map(|m| m.interaction(&HitTarget::QuotaProvider(idx)))
        .unwrap_or(InteractiveMotion::REST);
    let cell = draw_interactive_surface(
        dl,
        theme,
        cell,
        R_ROW,
        c.bg_blok,
        lerp_rgba(c.bg_blok, c.hover_yuzey, 0.55),
        c.press_yuzey,
        c.hover_border,
        im,
        1.0,
        false,
    );
    dl.push(Command::PushClip(cell));

    let pad = 14.0;
    let cy = cell.y + cell.h * 0.5;
    let mut lx = cell.x + pad;

    dl.push(Command::Opacity(0.50 + 0.25 * im.hover));
    draw_ai_icon_centered(dl, theme, provider, lx + 7.0, cy, 14.0);
    lx += 14.0 + 8.0;
    if density.show_provider_name() {
        let name = provider.display_name();
        draw_text_centered(
            dl,
            painter,
            name,
            lx,
            cell.y,
            cell.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        lx += measure_width(painter, name, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 10.0;
    }
    dl.push(Command::Opacity(1.0));

    let msg = active_status.unwrap_or_else(|| empty_hint_for(provider, density));
    let msg_col = if active_status.is_some() {
        c.accent_nane
    } else {
        c.text_en_soluk
    };
    let max_w = (cell.x + cell.w - pad - lx).max(24.0);
    draw_text_centered(
        dl,
        painter,
        msg,
        cell.x + cell.w - pad,
        cell.y,
        cell.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        msg_col,
        TextAlign::Right,
        Some(max_w),
    );
    dl.push(Command::PopClip);
}

#[allow(clippy::too_many_arguments)]
fn draw_quota_capsule_error(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    cell: Rect,
    idx: usize,
    provider: Provider,
    reason: &str,
    density: QuotaDensity,
    active_status: Option<&str>,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let im = motion
        .map(|m| m.interaction(&HitTarget::QuotaProvider(idx)))
        .unwrap_or(InteractiveMotion::REST);
    let cell = draw_interactive_surface(
        dl,
        theme,
        cell,
        R_ROW,
        c.bg_blok,
        lerp_rgba(c.bg_blok, c.hover_yuzey, 0.55),
        c.press_yuzey,
        c.hover_border,
        im,
        1.0,
        false,
    );
    dl.push(Command::PushClip(cell));

    let pad = 14.0;
    let cy = cell.y + cell.h * 0.5;
    let mut lx = cell.x + pad;

    dl.push(Command::Opacity(0.75 + 0.15 * im.hover));
    draw_ai_icon_centered(dl, theme, provider, lx + 7.0, cy, 14.0);
    lx += 14.0 + 8.0;
    if density.show_provider_name() {
        let name = provider.display_name();
        draw_text_centered(
            dl,
            painter,
            name,
            lx,
            cell.y,
            cell.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.text_ikincil,
            TextAlign::Left,
            None,
        );
        lx += measure_width(painter, name, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 10.0;
    }
    dl.push(Command::Opacity(1.0));

    let is_passive_hint = reason.contains("ilk mesajdan sonra");
    let msg = if let Some(status) = active_status {
        status
    } else if matches!(density, QuotaDensity::Minimal) {
        if is_passive_hint { "–" } else { "hata" }
    } else {
        reason
    };
    let msg_col = if active_status.is_some() {
        c.accent_nane
    } else if is_passive_hint {
        c.text_en_soluk
    } else {
        c.warn_sari
    };
    let max_w = (cell.x + cell.w - pad - lx - 10.0).max(24.0);
    let tw = measure_width(painter, msg, FONT_SMALL, FontFamily::Ui, Weight::Regular).min(max_w);
    if active_status.is_none() && !is_passive_hint && max_w > 32.0 {
        fill_circle(dl, cell.x + cell.w - pad - tw - 8.0, cy, 5.0, c.warn_sari);
    }
    draw_text_centered(
        dl,
        painter,
        msg,
        cell.x + cell.w - pad,
        cell.y,
        cell.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        msg_col,
        TextAlign::Right,
        Some(max_w),
    );
    dl.push(Command::PopClip);
}

#[allow(clippy::too_many_arguments)]
fn draw_quota_capsule_data(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    cell: Rect,
    idx: usize,
    p: &QuotaProviderData,
    density: QuotaDensity,
    mode: QuotaDisplayMode,
    active_status: Option<&str>,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let im = motion
        .map(|m| m.interaction(&HitTarget::QuotaProvider(idx)))
        .unwrap_or(InteractiveMotion::REST);
    let cell = draw_interactive_surface(
        dl,
        theme,
        cell,
        R_ROW,
        c.bg_blok,
        lerp_rgba(c.bg_blok, c.hover_yuzey, 0.55),
        c.press_yuzey,
        c.hover_border,
        im,
        1.0,
        false,
    );
    dl.push(Command::PushClip(cell));

    let pad = 14.0;
    let inner_w = (cell.w - pad * 2.0).max(40.0);

    // Info-only mode (e.g. Workspace / PAYG without numeric bars)
    if let Some(info) = &p.info_text {
        let cy = cell.y + cell.h * 0.5;
        let mut lx = cell.x + pad;
        if let Some(tag) = &p.tag {
            draw_text_centered(
                dl,
                painter,
                tag,
                lx,
                cell.y,
                cell.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                c.text_en_soluk,
                TextAlign::Left,
                None,
            );
            lx += measure_width(painter, tag, FONT_SMALL, FontFamily::Ui, Weight::Regular) + 8.0;
        }
        draw_ai_icon_centered(dl, theme, p.provider, lx + 7.0, cy, 14.0);
        lx += 14.0 + 8.0;
        if density.show_provider_name() {
            let name = p.provider.display_name();
            draw_text_centered(
                dl,
                painter,
                name,
                lx,
                cell.y,
                cell.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Bold,
                c.text_ikincil,
                TextAlign::Left,
                None,
            );
            lx += measure_width(painter, name, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 10.0;
        }
        draw_icon(dl, "info", lx, cy - 6.5, 13.0, Some(c.text_soluk));
        lx += 13.0 + 6.0;
        draw_text_centered(
            dl,
            painter,
            info,
            lx,
            cell.y,
            cell.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            Some((cell.x + cell.w - pad - lx).max(32.0)),
        );
        dl.push(Command::PopClip);
        return;
    }

    let is_stale = p.note_stale || (!p.bars.is_empty() && p.bars.iter().all(|b| b.stale));
    if is_stale {
        dl.push(Command::Opacity(0.62));
    }

    let top_y = cell.y + 7.0;
    let top_h = 22.0;
    let bar_y = cell.y + cell.h - 10.5;
    let bar_h = 3.5;

    // Left anchor: optional tag + provider icon + name + optional subgroup
    let mut lx = cell.x + pad;
    if let Some(tag) = &p.tag
        && density.show_provider_name()
    {
        draw_text_centered(
            dl,
            painter,
            tag,
            lx,
            top_y,
            top_h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            None,
        );
        lx += measure_width(painter, tag, FONT_SMALL, FontFamily::Ui, Weight::Regular) + 8.0;
    }
    draw_ai_icon_centered(dl, theme, p.provider, lx + 7.0, top_y + top_h * 0.5, 14.0);
    lx += 14.0 + 8.0;

    if density.show_provider_name() {
        let name = p.provider.display_name();
        draw_text_centered(
            dl,
            painter,
            name,
            lx,
            top_y,
            top_h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.text_ikincil,
            TextAlign::Left,
            None,
        );
        lx += measure_width(painter, name, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 7.0;
    }
    if density.show_sub_group()
        && let Some(sub) = &p.sub_group
    {
        draw_text_centered(
            dl,
            painter,
            sub,
            lx,
            top_y,
            top_h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        lx += measure_width(painter, sub, FONT_SMALL, FontFamily::Ui, Weight::Regular) + 8.0;
    }

    // Right anchor: chip / active status / secondary / reset / primary %
    let mut rx = cell.x + cell.w - pad;

    if let Some(status) = active_status {
        let rw = measure_width(painter, status, FONT_SMALL, FontFamily::Ui, Weight::Regular);
        draw_text_centered(
            dl,
            painter,
            status,
            rx,
            top_y,
            top_h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.accent_nane,
            TextAlign::Right,
            None,
        );
        rx -= rw + 10.0;
    } else if density.show_chip()
        && let Some(chip) = &p.chip
    {
        let chevron_only = chip.label.is_empty() && chip.pct_text.is_empty();
        let chip_im = motion
            .map(|m| m.interaction(&HitTarget::QuotaChip(idx)))
            .unwrap_or(InteractiveMotion::REST);
        let chip_bg = if chip.open {
            c.bg_yuzey_arti
        } else {
            c.bg_kuyu
        };
        if chevron_only {
            let chip_w = 22.0;
            let chip_rect = Rect::new(rx - chip_w, cell.y + 8.0, chip_w, 20.0);
            let chip_vis = draw_interactive_surface(
                dl,
                theme,
                chip_rect,
                6.0,
                chip_bg,
                c.hover_yuzey,
                c.press_yuzey,
                c.hover_border,
                chip_im,
                0.0,
                false,
            );
            draw_chevron(
                dl,
                chip_vis.x + (chip_vis.w - 9.0) * 0.5,
                chip_vis.y + 5.5,
                9.0,
                if chip.open {
                    ChevronDir::Up
                } else {
                    ChevronDir::Down
                },
                if chip.open {
                    c.text_baslik
                } else {
                    lerp_rgba(c.text_soluk, c.text_baslik, chip_im.hover)
                },
            );
            rx = chip_rect.x - 8.0;
        } else {
            let label = format_chip_label(&chip.label, density);
            let chip_txt = if label.is_empty() {
                chip.pct_text.clone()
            } else {
                format!("{label} {}", chip.pct_text)
            };
            let txt_w =
                measure_width(painter, &chip_txt, FONT_SMALL, FontFamily::Ui, Weight::Regular);
            let chip_w = (7.0 + txt_w + 5.0 + 9.0 + 6.0).min((cell.w * 0.42).max(48.0));
            let chip_rect = Rect::new(rx - chip_w, cell.y + 8.0, chip_w, 20.0);
            let chip_vis = draw_interactive_surface(
                dl,
                theme,
                chip_rect,
                6.0,
                chip_bg,
                c.hover_yuzey,
                c.press_yuzey,
                c.hover_border,
                chip_im,
                0.0,
                false,
            );
            draw_text_centered(
                dl,
                painter,
                &chip_txt,
                chip_vis.x + 7.0,
                chip_vis.y,
                chip_vis.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                if chip.open {
                    c.text_baslik
                } else {
                    lerp_rgba(c.text_soluk, c.text_baslik, chip_im.hover)
                },
                TextAlign::Left,
                Some((chip_vis.w - 24.0).max(16.0)),
            );
            draw_chevron(
                dl,
                chip_vis.x + chip_vis.w - 14.0,
                chip_vis.y + 5.5,
                9.0,
                if chip.open {
                    ChevronDir::Up
                } else {
                    ChevronDir::Down
                },
                lerp_rgba(c.text_en_soluk, c.text_baslik, chip_im.hover),
            );
            rx = chip_rect.x - 10.0;
        }
    }

    // Resolve primary vs secondary window for dual-window capsules (e.g. Claude 5h + Weekly).
    // Normally 5-hour is primary and Weekly is the quiet 1.5px hairline rail below; if Weekly
    // is in warning/depleted territory (>80% used) and exceeds 5-hour (or 5h is unknown),
    // elevate Weekly to primary so critical weekly exhaustion is never hidden.
    let (primary_bar, secondary_bar, elevated_secondary) = if p.bars.len() >= 2 {
        let b0 = &p.bars[0];
        let b1 = &p.bars[1];
        let u0 = b0.remaining_pct.map(QuotaDisplayMode::used_pct);
        let u1 = b1.remaining_pct.map(QuotaDisplayMode::used_pct);
        let promote_weekly = match (u0, u1) {
            (None, Some(_)) => true,
            (Some(v0), Some(v1)) => v1 > 80 && v1 > v0,
            _ => false,
        };
        if promote_weekly {
            (Some(b1), Some(b0), true)
        } else {
            (Some(b0), Some(b1), false)
        }
    } else {
        (p.bars.first(), None, false)
    };

    // Quiet secondary note (Codex updated time / stale cache note) OR primary reset countdown
    if let Some(note) = format_codex_note(p, density)
        && rx - lx > 72.0
    {
        let nw = measure_width(painter, &note, FONT_SMALL, FontFamily::Ui, Weight::Regular);
        if rx - nw > lx + 44.0 {
            draw_text_centered(
                dl,
                painter,
                &note,
                rx,
                top_y,
                top_h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                if p.note_stale {
                    c.text_soluk
                } else {
                    c.text_en_soluk
                },
                TextAlign::Right,
                None,
            );
            rx -= nw + 10.0;
        }
    } else if let Some(primary) = primary_bar {
        let is_depleted = primary.remaining_pct == Some(0);
        let allow_reset = density.show_reset()
            || (is_depleted && matches!(density, QuotaDensity::Narrow));
        if allow_reset {
            // Gracefully step down verbose depleted copy when capsule width is tight so the
            // countdown never collides with the left provider label or vanishes prematurely.
            let candidates: [QuotaDensity; 3] = match density {
                QuotaDensity::Full => [
                    QuotaDensity::Full,
                    QuotaDensity::TightText,
                    QuotaDensity::Narrow,
                ],
                QuotaDensity::TightText => [
                    QuotaDensity::TightText,
                    QuotaDensity::Narrow,
                    QuotaDensity::Compact,
                ],
                _ => [density, QuotaDensity::Compact, QuotaDensity::Minimal],
            };
            let chosen = candidates.into_iter().find_map(|cand| {
                let txt = format_reset_text(primary, cand);
                if txt.is_empty() {
                    return None;
                }
                let rw = measure_width(painter, &txt, FONT_SMALL, FontFamily::Ui, Weight::Regular);
                let reserve = if is_depleted { 52.0 } else { 44.0 };
                (rx - rw > lx + reserve).then_some((txt, rw))
            });
            if let Some((rtxt, rw)) = chosen {
                let rcol = if is_depleted {
                    lerp_rgba(c.text_soluk, c.err_gul, 0.25)
                } else {
                    c.text_en_soluk
                };
                draw_text_centered(
                    dl,
                    painter,
                    &rtxt,
                    rx,
                    top_y,
                    top_h,
                    FONT_SMALL,
                    FontFamily::Ui,
                    Weight::Regular,
                    rcol,
                    TextAlign::Right,
                    None,
                );
                rx -= rw + if is_depleted { 6.0 } else { 8.0 };
            }
        }
    }

    // Primary bold tabular percentage (clean single metric matching Codex & agy visual rhythm)
    if let Some(primary) = primary_bar {
        let (ptxt, pcol) = match primary.remaining_pct {
            None => ("–".to_string(), c.text_en_soluk),
            Some(v) => {
                let used = QuotaDisplayMode::used_pct(v);
                let col = c.quota_pct_color_for_used(used);
                let verbose = mode.format_pct_label(v, true);
                let vw = measure_width(painter, &verbose, FONT_BODY, FontFamily::Ui, Weight::Bold);
                let chosen = if matches!(density, QuotaDensity::Full | QuotaDensity::TightText)
                    && rx - vw > lx + 4.0
                {
                    verbose
                } else {
                    mode.format_pct_label(v, false)
                };
                (chosen, col)
            }
        };
        let pw = measure_width(painter, &ptxt, FONT_BODY, FontFamily::Ui, Weight::Bold);
        draw_text_centered(
            dl,
            painter,
            &ptxt,
            rx,
            top_y,
            top_h,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Bold,
            pcol,
            TextAlign::Right,
            None,
        );
        // Only show a subtle window tag ("Hft") when the weekly window was elevated over 5-hour
        if elevated_secondary && matches!(density, QuotaDensity::Full | QuotaDensity::TightText) {
            let ptag = short_window_tag(&primary.label);
            let ptw = measure_width(painter, ptag, FONT_SMALL, FontFamily::Ui, Weight::Regular);
            if rx - pw - 5.0 - ptw > lx + 4.0 {
                draw_text_centered(
                    dl,
                    painter,
                    ptag,
                    rx - pw - 5.0,
                    top_y,
                    top_h,
                    FONT_SMALL,
                    FontFamily::Ui,
                    Weight::Regular,
                    c.text_en_soluk,
                    TextAlign::Right,
                    None,
                );
            }
        }
    }

    // Bottom full-width progress meter:
    // - Single-window (Codex / agy): one crisp 3.5px rounded track
    // - Dual-window (Claude): stacked full-width primary 3.5px rail + 2px gap + quiet 1.5px secondary hairline
    //   sharing the exact same 0..100% horizontal scale (zero split-width distortion!).
    let pkey = p.provider.icon_name();
    if let (Some(prim), Some(sec)) = (primary_bar, secondary_bar) {
        let primary_bar_y = cell.y + cell.h - 12.0;
        let secondary_bar_y = cell.y + cell.h - 6.5;
        draw_micro_track(
            dl,
            theme,
            Rect::new(cell.x + pad, primary_bar_y, inner_w, 3.5),
            pkey,
            prim,
            mode,
            motion,
        );
        let sec_urgent = sec
            .remaining_pct
            .is_some_and(|rem| QuotaDisplayMode::used_pct(rem) > 80);
        if !sec_urgent && !is_stale {
            dl.push(Command::Opacity(0.68));
        }
        draw_micro_track(
            dl,
            theme,
            Rect::new(cell.x + pad, secondary_bar_y, inner_w, 1.5),
            pkey,
            sec,
            mode,
            motion,
        );
        if !sec_urgent && !is_stale {
            dl.push(Command::Opacity(1.0));
        }
    } else if let Some(bar) = primary_bar {
        draw_micro_track(
            dl,
            theme,
            Rect::new(cell.x + pad, bar_y, inner_w, bar_h),
            pkey,
            bar,
            mode,
            motion,
        );
    }

    if is_stale {
        dl.push(Command::Opacity(1.0));
    }
    dl.push(Command::PopClip);
}

fn draw_micro_track(
    dl: &mut DisplayList,
    theme: &Theme,
    rect: Rect,
    provider_key: &str,
    bar: &QuotaBarData,
    mode: QuotaDisplayMode,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let rad = rect.h * 0.5;
    match bar.remaining_pct {
        None => {
            fill_rect(dl, rect, c.line_iz, rad);
        }
        Some(rem) => {
            let used = QuotaDisplayMode::used_pct(rem);
            let target_pct = mode.display_pct(rem);
            if used >= 100 {
                match mode {
                    QuotaDisplayMode::Used => {
                        fill_rect(dl, rect, c.err_gul, rad);
                    }
                    QuotaDisplayMode::Remaining => {
                        fill_rect(dl, rect, c.err_gul_iz, rad);
                    }
                }
                return;
            }
            let display_pct = motion
                .map(|m| m.quota_display_pct(provider_key, &bar.label, target_pct))
                .unwrap_or(f32::from(target_pct));
            fill_rect(dl, rect, c.bg_yuzey_arti, rad);
            let fw = rect.w * (display_pct / 100.0).clamp(0.0, 1.0);
            if fw > 0.5 {
                fill_rect(
                    dl,
                    Rect::new(rect.x, rect.y, fw, rect.h),
                    c.quota_fill_color_for_used(used),
                    rad,
                );
            }
        }
    }
}

/// Shared bar-row renderer used inside floating quota popovers (`board.rs`).
#[allow(clippy::too_many_arguments)]
pub(super) fn draw_quota_bar_row(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    x: f32,
    y: f32,
    bar_w: f32,
    bar: &QuotaBarData,
    density: QuotaDensity,
    mode: QuotaDisplayMode,
) -> f32 {
    let c = &theme.colors;
    if bar.stale {
        dl.push(Command::Opacity(0.6));
    }

    let label_col_w = density.label_col_width();
    let label_str = format_bar_label(&bar.label, density);
    draw_text_centered(
        dl,
        painter,
        &label_str,
        x,
        y,
        16.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        Some(label_col_w),
    );

    let bx = x + label_col_w + 6.0;
    let by = y + (16.0 - 4.0) * 0.5;
    let raw_reset = format_reset_text(bar, density);
    let reset_str = raw_reset.trim_start_matches("· ").to_string();

    let (pct_str, pct_col, reset_col, track_col, fill_opt) = match bar.remaining_pct {
        None => (
            "–".to_string(),
            c.text_en_soluk,
            c.text_en_soluk,
            c.line_iz,
            None,
        ),
        Some(rem) => {
            let used = QuotaDisplayMode::used_pct(rem);
            if used >= 100 {
                match mode {
                    QuotaDisplayMode::Used => (
                        "doldu".to_string(),
                        c.err_gul,
                        lerp_rgba(c.text_soluk, c.err_gul, 0.25),
                        c.err_gul_iz,
                        Some((bar_w, c.err_gul)),
                    ),
                    QuotaDisplayMode::Remaining => (
                        "doldu".to_string(),
                        c.err_gul,
                        lerp_rgba(c.text_soluk, c.err_gul, 0.25),
                        c.err_gul_iz,
                        None,
                    ),
                }
            } else {
                let shown = mode.display_pct(rem);
                let fw = bar_w * (shown as f32) / 100.0;
                (
                    mode.format_pct_label(rem, true),
                    c.quota_pct_color_for_used(used),
                    c.text_en_soluk,
                    c.line_iz,
                    Some((fw, c.quota_fill_color_for_used(used))),
                )
            }
        }
    };

    fill_rect(dl, Rect::new(bx, by, bar_w, 4.0), track_col, R_QUOTA_BAR);
    if let Some((fw, fill_col)) = fill_opt
        && fw > 0.5
    {
        fill_rect(dl, Rect::new(bx, by, fw, 4.0), fill_col, R_QUOTA_BAR);
    }

    let pct_col_w = 88.0;
    let pct_right = bx + bar_w + 8.0 + pct_col_w;
    draw_text_centered(
        dl,
        painter,
        &pct_str,
        pct_right,
        y,
        16.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        pct_col,
        TextAlign::Right,
        Some(pct_col_w),
    );

    let mut end_x = pct_right;
    if density.show_reset() && !reset_str.is_empty() {
        let rx = pct_right + 6.0;
        draw_text_centered(
            dl,
            painter,
            &reset_str,
            rx,
            y,
            16.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            reset_col,
            TextAlign::Left,
            None,
        );
        let rw = measure_width(
            painter,
            &reset_str,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
        );
        end_x = rx + rw;
    }

    if bar.stale {
        dl.push(Command::Opacity(1.0));
    }

    end_x
}
