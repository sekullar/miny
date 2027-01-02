//! Ministür structured stream + multi-line composer + optional calm mascot companion.

mod blocks;
mod cards;
mod measure;

use ade_core::{
    Command, CpuPainter, DisplayList, FontFamily, Gradient, Rect, TextAlign, Weight,
};

use crate::hit::HitTarget;
use crate::layout::{TextMeasure, measure_width};
use crate::mascots::{
    MascotPose, compute_mascot_hit_rect, compute_mascot_stage_rect,
    draw_mascot_roaming_stage,
};
use crate::motion::{InteractiveMotion, UiMotionState, lerp_rgba};
use crate::primitives::{
    draw_agent_icon_centered, draw_interactive_surface, draw_text_centered, fill_rect,
    fill_rect_stroked,
};
use crate::sample::{MinisturBlock, MinisturData, MinisturEmptyState};
use crate::scrollbar::{
    ScrollMetrics, ScrollbarGeometry, compute_scroll_bottom_pill_rect, compute_scrollbar_geometry,
    draw_scroll_to_bottom_pill, draw_scrollbar,
};
use crate::theme::{
    FONT_BODY, FONT_MINISTUR_BODY, FONT_MONO_SMALL, FONT_SMALL, R_BADGE, R_BUBBLE, R_MED_BTN,
    R_SMALL_BTN, Theme, uniform_radii, with_alpha,
};

use self::blocks::draw_block;
use self::cards::compute_approval_button_rects;
use self::measure::{
    measure_block_height, measure_session_strip_height, measure_tool_row_height,
    wrap_composer_ranges,
};

/// Height of the composer card with one line of text (it grows by one line height per extra line).
pub const MINISTUR_INPUT_HEIGHT: f32 = 84.0;
const MINISTUR_COMPOSER_LINE_H: f32 = 22.0;
const MINISTUR_COMPOSER_MAX_VISIBLE_LINES: usize = 5;
const MINISTUR_ATTACHMENT_ROW_H: f32 = 34.0;
/// Widest the conversation column gets; wide windows no longer leave large empty side strips.
const STREAM_MAX_W: f32 = 1180.0;
/// Breathing room kept on each side of the column.
const STREAM_SIDE_MARGIN: f32 = 20.0;

/// Compute dynamic composer height: one line of text fits a compact card, and it grows cleanly
/// (explicit newlines and an estimate of soft wrapping) up to 5 visible lines. Adds headroom for
/// attached image/file chips when present.
pub fn ministur_input_height(data: &MinisturData) -> f32 {
    let lines = data.composer_text.as_deref().map_or(1, |t| {
        let explicit = t.split('\n').count();
        let wrapped = wrap_composer_ranges(
            &mut crate::layout::ApproxMeasure,
            t,
            (STREAM_MAX_W - 28.0).max(80.0),
            FONT_MINISTUR_BODY,
            FontFamily::Ui,
            Weight::Regular,
        )
        .len();
        explicit.max(wrapped)
    });
    let lines = lines.clamp(1, MINISTUR_COMPOSER_MAX_VISIBLE_LINES);
    let extra_lines = lines.saturating_sub(1) as f32;
    let attach_h = if data.attachments.is_empty() {
        0.0
    } else {
        MINISTUR_ATTACHMENT_ROW_H
    };
    MINISTUR_INPUT_HEIGHT + extra_lines * MINISTUR_COMPOSER_LINE_H + attach_h
}

/// Interactive hit rectangles inside Ministür (shared between renderer and `hit_regions`).
#[derive(Debug, Clone)]
pub struct MinisturHitRects {
    pub tool_rows: Vec<(usize, Rect)>,
    pub approval: Option<(Rect, Rect, Rect)>,
    /// Option rows of the visible choice card: `(option index, rect)`.
    pub choices: Vec<(usize, Rect)>,
    pub mascot: Option<Rect>,
    pub attachment_removes: Vec<(usize, Rect)>,
    pub scrollbar: Option<ScrollbarGeometry>,
    pub scroll_bottom: Option<Rect>,
    pub send_btn: Rect,
    /// The model/effort label next to the send button (opens the model picker).
    pub model_label: Option<Rect>,
    /// Quick reply pills (`index`, rect) in the composer bar.
    pub quick: Vec<(usize, Rect)>,
}

fn compute_column(content_rect: Rect, align_left_override: Option<f32>) -> (f32, f32) {
    let col_w = (content_rect.w - 2.0 * STREAM_SIDE_MARGIN)
        .max(content_rect.w.min(320.0))
        .min(STREAM_MAX_W);
    let col_x = match align_left_override {
        Some(left_x) => left_x,
        None => content_rect.x + (content_rect.w - col_w) * 0.5,
    };
    (col_x, col_w)
}

/// Compute the safe roaming stage rect inside `content_rect` (used by renderer, hit-test, and narrow damage).
pub fn ministur_mascot_stage_rect(content_rect: Rect, align_left_override: Option<f32>) -> Rect {
    let (col_x, col_w) = compute_column(content_rect, align_left_override);
    compute_mascot_stage_rect(content_rect, col_x, col_w)
}

/// Compute exact Ministür stream viewport and scrollable content metrics using a `CpuPainter`
/// (used by scroll anchoring on incoming messages and scrollbar dragging).
pub fn compute_ministur_scroll_metrics(
    painter: &mut CpuPainter,
    content_rect: Rect,
    data: &MinisturData,
    align_left_override: Option<f32>,
) -> (Rect, ScrollMetrics) {
    compute_ministur_scroll_metrics_with(painter, content_rect, data, align_left_override)
}

/// Compute Ministür stream viewport and scrollable content metrics without needing a `CpuPainter`.
pub fn compute_ministur_scroll_metrics_approx(
    content_rect: Rect,
    data: &MinisturData,
    align_left_override: Option<f32>,
) -> (Rect, ScrollMetrics) {
    let mut approx = crate::layout::ApproxMeasure;
    compute_ministur_scroll_metrics_with(&mut approx, content_rect, data, align_left_override)
}

fn compute_ministur_scroll_metrics_with<M: TextMeasure>(
    measurer: &mut M,
    content_rect: Rect,
    data: &MinisturData,
    align_left_override: Option<f32>,
) -> (Rect, ScrollMetrics) {
    let (_col_x, _col_w, _strip_h, stream_rect, _heights, _gap, _start_y, total_h) =
        compute_stream_layout(measurer, content_rect, data, align_left_override);
    let total = if total_h > stream_rect.h {
        total_h + 8.0
    } else {
        total_h
    };
    let metrics = ScrollMetrics {
        total,
        visible: stream_rect.h,
        offset_from_bottom: data.scroll_offset,
    };
    (stream_rect, metrics)
}

/// Text zoom of the stream, kept in a range where the layout stays sane.
fn stream_zoom(data: &MinisturData) -> f32 {
    if data.zoom.is_finite() { data.zoom.clamp(0.7, 1.8) } else { 1.0 }
}

/// Map a rect laid out in virtual pixels around `origin` to real pixels.
fn zoom_rect(r: Rect, origin: (f32, f32), z: f32) -> Rect {
    Rect::new(origin.0 + (r.x - origin.0) * z, origin.1 + (r.y - origin.1) * z, r.w * z, r.h * z)
}

fn compute_stream_layout<M: TextMeasure>(
    measurer: &mut M,
    content_rect: Rect,
    data: &MinisturData,
    align_left_override: Option<f32>,
) -> (f32, f32, f32, Rect, Vec<f32>, f32, f32, f32) {
    let (col_x, col_w) = compute_column(content_rect, align_left_override);
    // The mascot stands on the composer's top edge and reserves no stream space.
    let stage_reserve = 0.0_f32;
    let usable_h = (content_rect.h - stage_reserve).max(48.0);
    let strip_h = measure_session_strip_height(
        measurer,
        col_w,
        None, // the header already shows folder and session name
        &data.notices,
    );
    let stream_rect = Rect::new(
        content_rect.x,
        content_rect.y + strip_h,
        content_rect.w,
        (usable_h - strip_h).max(24.0),
    );

    // Zoomed text: measure in "virtual" pixels (column `1/z` as wide), report real pixels.
    let z = stream_zoom(data);
    let mut heights: Vec<f32> = Vec::with_capacity(data.blocks.len());
    for block in &data.blocks {
        heights.push(measure_block_height(measurer, col_w / z, block) * z);
    }

    let gap = 12.0_f32 * z;
    let blocks_sum: f32 = heights.iter().sum();
    let count = data.blocks.len();
    let total_h = blocks_sum + if count > 1 { gap * ((count - 1) as f32) } else { 0.0 };

    // TOP-ALIGNED when content fits inside the viewport (eliminates empty top void!).
    // When overflowing, follow the newest bottom blocks by default and allow scrolling up.
    let start_y = if total_h <= stream_rect.h {
        stream_rect.y + 4.0
    } else {
        let max_scroll = (total_h - stream_rect.h + 8.0).max(0.0);
        let offset = data.scroll_offset.clamp(0.0, max_scroll);
        stream_rect.y + stream_rect.h - total_h - 4.0 + offset
    };
    (col_x, col_w, strip_h, stream_rect, heights, gap, start_y, total_h)
}

/// What quick reply `idx` does.
pub(crate) fn quick_target(data: &MinisturData, idx: usize) -> HitTarget {
    if data.cancel_queued {
        HitTarget::MinisturCancelQueued
    } else {
        HitTarget::MinisturQuick(idx)
    }
}

/// Compute exact interactive hit rectangles for Ministür (tool rows, approval buttons, mascot, send button).
/// Pill rects for `data.quick_replies`, laid out left to right after the composer chips and kept
/// left of `right_limit`. `width(text, size, weight)` measures label text at `FONT_SMALL`.
fn quick_reply_rects(
    mut width: impl FnMut(&str, f32, Weight) -> f32,
    in_rect: Rect,
    data: &MinisturData,
    right_limit: f32,
) -> Vec<(usize, Rect)> {
    let bar_y = in_rect.y + in_rect.h - 10.0 - 32.0;
    let mut x = in_rect.x + 14.0;
    for (label, _) in &data.chips {
        x += width(label, FONT_SMALL, Weight::Regular) + 20.0 + 6.0;
    }
    let mut out = Vec::new();
    for (idx, label) in data.quick_replies.iter().enumerate() {
        let w = width(label, FONT_SMALL, Weight::Regular) + 20.0;
        if x + w > right_limit - 8.0 {
            break;
        }
        out.push((idx, Rect::new(x, bar_y + 1.0, w, 30.0)));
        x += w + 6.0;
    }
    out
}

pub(crate) fn compute_ministur_hit_rects<M: TextMeasure>(
    measurer: &mut M,
    content_rect: Rect,
    input_rect: Rect,
    data: &MinisturData,
    align_left_override: Option<f32>,
    mascot_pose: Option<MascotPose>,
) -> MinisturHitRects {
    let (col_x, col_w, _strip_h, stream_rect, heights, gap, mut y, total_h) =
        compute_stream_layout(measurer, content_rect, data, align_left_override);

    let mut tool_rows = Vec::new();
    let mut approval = None;
    let mut choices: Vec<(usize, Rect)> = Vec::new();
    let z = stream_zoom(data);
    let col_w_v = col_w / z;

    for (block, h) in data.blocks.iter().zip(heights.iter()) {
        // Real rect (visibility) and virtual rect (what the block was laid out in).
        let block_rect = Rect::new(col_x, y, col_w, *h);
        let block_rect_v = Rect::new(col_x, y, col_w_v, *h / z);
        let visible = block_rect.y + block_rect.h > stream_rect.y
            && block_rect.y < stream_rect.y + stream_rect.h;
        if visible {
            match block {
                MinisturBlock::ToolGroup(rows) => {
                    let mut ry = y;
                    for row in rows {
                        let has_detail = row.detail.as_deref().is_some_and(|d| !d.trim().is_empty());
                        if has_detail {
                            let hit_r = zoom_rect(Rect::new(col_x, ry, col_w_v, 28.0), (col_x, y), z);
                            if hit_r.y + hit_r.h > stream_rect.y
                                && hit_r.y < stream_rect.y + stream_rect.h
                            {
                                tool_rows.push((row.id, hit_r));
                            }
                        }
                        ry += measure_tool_row_height(
                            measurer,
                            col_w_v,
                            row.detail.as_deref(),
                            row.expanded,
                        ) + 4.0;
                    }
                }
                MinisturBlock::ChoiceCard { header, question, options } => {
                    let (_, rows) = cards::choice_card_layout(measurer, block_rect_v, header, question, options);
                    for (idx, r) in rows.into_iter().enumerate() {
                        choices.push((idx, zoom_rect(r, (col_x, y), z)));
                    }
                }
                MinisturBlock::ApprovalCard {
                    description,
                    allow_btn,
                    always_btn,
                    deny_btn,
                    ..
                } => {
                    let (a, b, c) = compute_approval_button_rects(
                        measurer,
                        block_rect_v,
                        description,
                        allow_btn,
                        always_btn,
                        deny_btn,
                    );
                    let origin = (col_x, y);
                    approval = Some((zoom_rect(a, origin, z), zoom_rect(b, origin, z), zoom_rect(c, origin, z)));
                }
                _ => {}
            }
        }
        y += *h + gap;
    }

    let in_rect = Rect::new(col_x, input_rect.y, col_w, input_rect.h);
    let bar_y = in_rect.y + in_rect.h - 10.0 - 32.0;
    let send_w = measurer.text_width(&data.send_label, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 32.0;
    let send_btn = Rect::new(in_rect.x + in_rect.w - 14.0 - send_w, bar_y, send_w, 32.0);
    let model_label = data.model_label.as_deref().map(|l| {
        let w = measurer.text_width(l, FONT_SMALL - 0.5, FontFamily::Ui, Weight::Regular);
        Rect::new(send_btn.x - 8.0 - w - 6.0, send_btn.y, w + 12.0, send_btn.h)
    });
    let quick = quick_reply_rects(
        |t, f, w| measurer.text_width(t, f, FontFamily::Ui, w),
        in_rect,
        data,
        model_label.map_or(send_btn.x, |r| r.x),
    );
    let mascot = data.mascot_agent.map(|_| {
        let stage = compute_mascot_stage_rect(content_rect, col_x, col_w);
        compute_mascot_hit_rect(stage, mascot_pose.unwrap_or_default())
    });

    let mut attachment_removes = Vec::new();
    if !data.attachments.is_empty() {
        let mut ax = in_rect.x + 12.0;
        let ay = in_rect.y + 8.0;
        for (idx, att) in data.attachments.iter().enumerate() {
            let label = if att.dims_label.is_empty() {
                att.label.clone()
            } else {
                format!("{} · {}", att.label, att.dims_label)
            };
            let lw = measurer.text_width(&label, FONT_SMALL - 1.0, FontFamily::Ui, Weight::Regular);
            let chip_w = (26.0 + lw + 26.0).min((in_rect.w - 24.0).max(96.0));
            if ax + chip_w > in_rect.x + in_rect.w - 12.0 {
                break;
            }
            let remove_rect = Rect::new(ax + chip_w - 22.0, ay + 3.0, 20.0, 20.0);
            attachment_removes.push((idx, remove_rect));
            ax += chip_w + 6.0;
        }
    }

    let showing_empty = data.empty_state.is_some() && data.blocks.is_empty();
    let (scrollbar, scroll_bottom) = if showing_empty {
        (None, None)
    } else {
        let metrics = ScrollMetrics {
            total: if total_h > stream_rect.h {
                total_h + 8.0
            } else {
                total_h
            },
            visible: stream_rect.h,
            offset_from_bottom: data.scroll_offset,
        };
        let sb = compute_scrollbar_geometry(stream_rect, metrics);
        let pill = (metrics.is_scrollable() && metrics.clamped_offset() > 4.0)
            .then(|| compute_scroll_bottom_pill_rect(stream_rect));
        (sb, pill)
    };

    MinisturHitRects {
        tool_rows,
        approval,
        choices,
        mascot,
        attachment_removes,
        scrollbar,
        scroll_bottom,
        send_btn,
        model_label,
        quick,
    }
}

/// Draw the Ministür theme center stream + multi-line input card (settled, no motion).
pub fn draw_ministur_view(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    content_rect: Rect,
    input_rect: Rect,
    data: &MinisturData,
    align_left_override: Option<f32>,
) {
    draw_ministur_view_animated(
        dl,
        painter,
        theme,
        content_rect,
        input_rect,
        data,
        align_left_override,
        None,
    );
}

/// Draw the Ministür theme center stream + multi-line input card + optional mascot companion.
#[allow(clippy::too_many_arguments)]
pub fn draw_ministur_view_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    content_rect: Rect,
    input_rect: Rect,
    data: &MinisturData,
    align_left_override: Option<f32>,
    motion: Option<&UiMotionState>,
) {
    draw_ministur_view_animated_with_scroll(
        dl,
        painter,
        theme,
        content_rect,
        input_rect,
        data,
        align_left_override,
        motion,
        false,
    );
}

/// Draw the Ministür theme center stream with scrollbar drag feedback and `"En alta dön ↓"` pill.
#[allow(clippy::too_many_arguments)]
pub fn draw_ministur_view_animated_with_scroll(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    content_rect: Rect,
    input_rect: Rect,
    data: &MinisturData,
    align_left_override: Option<f32>,
    motion: Option<&UiMotionState>,
    scrollbar_dragging: bool,
) {
    let showing_empty = data.empty_state.is_some() && data.blocks.is_empty();
    let (col_x, col_w, _strip_h, stream_rect, heights, gap, mut y, total_h) =
        compute_stream_layout(painter, content_rect, data, align_left_override);

    if let Some(empty) = data.empty_state.as_ref().filter(|_| showing_empty) {
        // Reserve bottom promenade strip when mascot is enabled so welcome never overlaps roaming mascot
        let stage_reserve = 0.0_f32;
        let welcome_bounds = Rect::new(
            content_rect.x,
            content_rect.y,
            content_rect.w,
            (content_rect.h - stage_reserve).max(48.0),
        );
        draw_ministur_empty_welcome(
            dl,
            painter,
            theme,
            welcome_bounds,
            col_x,
            col_w,
            empty,
            &data.notices,
        );
    } else {
        // Quiet single-line session metadata strip + compact notice pills (replaces noisy TUI chrome)
        draw_session_strip(
            dl,
            painter,
            theme,
            col_x,
            content_rect.y,
            col_w,
            None,
            &data.notices,
        );

        // Smooth lift-in when transitioning from empty welcome to the first real message
        let reveal = motion.map_or(1.0, |m| m.ministur_stream_reveal);
        y += (1.0 - reveal) * 10.0;

        dl.push(Command::PushClip(stream_rect));
        let z = stream_zoom(data);
        for (block, h) in data.blocks.iter().zip(heights.iter()) {
            if y + *h >= stream_rect.y && y <= stream_rect.y + stream_rect.h {
                // Drawn in virtual pixels, then scaled about the block's top-left corner.
                let start = dl.commands.len();
                draw_block(
                    dl,
                    painter,
                    theme,
                    Rect::new(col_x, y, col_w / z, *h / z),
                    block,
                    motion,
                );
                crate::motion::PopupTransform { scale: z, offset_y: 0.0, opacity: 1.0 }
                    .apply_to_display_list(dl, start, Rect::new(col_x, y, 0.0, 0.0));
            }
            y += *h + gap;
        }
        dl.push(Command::PopClip);

        // Soft fade where the stream scrolls under the top edge, so lines are never sliced flat.
        if total_h > stream_rect.h {
            let fade_h = 22.0_f32.min(stream_rect.h * 0.25);
            dl.push(Command::GradientRect {
                rect: Rect::new(stream_rect.x, stream_rect.y, stream_rect.w, fade_h),
                radii: uniform_radii(0.0),
                gradient: Gradient {
                    from: (0.0, stream_rect.y),
                    to: (0.0, stream_rect.y + fade_h),
                    stops: vec![
                        (0.0, theme.colors.bg_zemin),
                        (1.0, with_alpha(theme.colors.bg_zemin, 0.0)),
                    ],
                },
            });
        }

        let metrics = ScrollMetrics {
            total: if total_h > stream_rect.h {
                total_h + 8.0
            } else {
                total_h
            },
            visible: stream_rect.h,
            offset_from_bottom: data.scroll_offset,
        };
        if let Some(sb_geom) = compute_scrollbar_geometry(stream_rect, metrics) {
            let thumb_hover = motion.map_or(0.0, |m| m.interaction(&HitTarget::ScrollThumb).hover);
            let track_hover = motion.map_or(0.0, |m| m.interaction(&HitTarget::ScrollTrack).hover);
            draw_scrollbar(
                dl,
                theme,
                sb_geom,
                thumb_hover.max(track_hover),
                scrollbar_dragging,
            );
        }
        if metrics.is_scrollable() && metrics.clamped_offset() > 4.0 {
            let pill = compute_scroll_bottom_pill_rect(stream_rect);
            draw_scroll_to_bottom_pill(dl, painter, theme, pill, motion);
        }
    }

    // Roaming mascot on its dedicated safe bottom promenade strip (never overlaps conversation text!)
    if let Some(agent) = data.mascot_agent {
        let phase = motion.map_or(0, |m| m.mascot_phase);
        let pose = motion.map_or_else(MascotPose::default, |m| m.mascot_pose);
        let stage_rect = compute_mascot_stage_rect(content_rect, col_x, col_w);
        draw_mascot_roaming_stage(
            dl,
            painter,
            theme,
            stage_rect,
            agent,
            data.mascot_mood,
            phase,
            pose,
        );
    }

    // Single clean Ministür composer card
    let in_rect = Rect::new(col_x, input_rect.y, col_w, input_rect.h);
    draw_ministur_composer(dl, painter, theme, in_rect, data, motion);
}

#[allow(clippy::too_many_arguments)]
fn draw_ministur_empty_welcome(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    content_rect: Rect,
    col_x: f32,
    col_w: f32,
    empty: &MinisturEmptyState,
    notices: &[String],
) {
    let c = &theme.colors;
    let block_w = col_w.min(620.0);
    let bx = col_x + (col_w - block_w) * 0.5;

    // 4 concise, actionable tips in a single hairline-divided reference panel (no 4-card SaaS grid)
    const TIPS: [(&str, &str); 4] = [
        ("/", "Slash komutları (/compact, /clear, /help)"),
        ("@", "Dosya veya klasör bağlamı ekle"),
        ("Shift+Enter", "Göndermeden yeni satır ekle"),
        ("Ctrl+V", "Metin veya panodan görüntü yapıştır"),
    ];
    let strip_h = 30.0_f32;
    let notices_h = if notices.is_empty() { 0.0 } else { 28.0 };
    let header_h = 56.0_f32;
    let row_h = 38.0_f32;
    let panel_h = (TIPS.len() as f32) * row_h;
    let total_h = strip_h + notices_h + 18.0 + header_h + 22.0 + panel_h;

    let top_y = (content_rect.y + ((content_rect.h - total_h) * 0.40).max(16.0))
        .min((content_rect.y + content_rect.h - total_h - 8.0).max(content_rect.y + 8.0));

    dl.push(Command::PushClip(content_rect));

    // 1. Quiet session context strip (SVG agent icon + agent/model/folder — never raw TUI text)
    let mut meta_parts: Vec<String> = vec![empty.agent_label.clone()];
    if let Some(model) = empty.model.as_deref().filter(|s| !s.trim().is_empty()) {
        meta_parts.push(model.to_owned());
    }
    if let Some(folder) = empty.folder.as_deref().filter(|s| !s.trim().is_empty()) {
        meta_parts.push(folder.to_owned());
    }
    let meta_text = meta_parts.join("  ·  ");
    let strip_rect = Rect::new(bx, top_y, block_w, strip_h);
    fill_rect_stroked(
        dl,
        strip_rect,
        c.bg_blok,
        R_SMALL_BTN,
        with_alpha(c.line_iz, 0.65),
        1.0,
    );
    draw_agent_icon_centered(
        dl,
        theme,
        empty.agent,
        strip_rect.x + 19.0,
        strip_rect.y + strip_rect.h * 0.5,
        14.0,
    );
    draw_text_centered(
        dl,
        painter,
        &meta_text,
        strip_rect.x + 34.0,
        strip_rect.y,
        strip_rect.h,
        FONT_SMALL - 0.5,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        Some((strip_rect.w - 46.0).max(60.0)),
    );

    let mut cy = top_y + strip_h + 6.0;
    if !notices.is_empty() {
        let mut nx = bx;
        for note in notices.iter().take(3) {
            let pw = (measure_width(
                painter,
                note,
                FONT_SMALL - 1.0,
                FontFamily::Ui,
                Weight::Regular,
            ) + 18.0)
                .min(block_w);
            if nx + pw > bx + block_w {
                break;
            }
            let pill = Rect::new(nx, cy, pw, 22.0);
            let is_warn = note.contains("limit") || note.contains('%');
            let (bg, fg) = if is_warn {
                (c.warn_sari_zemin, c.warn_sari)
            } else {
                (c.bg_kuyu, c.text_soluk)
            };
            fill_rect(dl, pill, bg, R_BADGE);
            draw_text_centered(
                dl,
                painter,
                note,
                pill.x + 9.0,
                pill.y,
                pill.h,
                FONT_SMALL - 1.0,
                FontFamily::Ui,
                Weight::Regular,
                fg,
                TextAlign::Left,
                Some((pill.w - 18.0).max(20.0)),
            );
            nx += pw + 6.0;
        }
        cy += notices_h;
    }

    // 2. Calm greeting header
    cy += 12.0;
    let text_max_w = block_w;
    let title = format!("{} oturumu hazır", empty.agent_label);
    let subtitle = match empty.folder.as_deref().filter(|f| !f.trim().is_empty()) {
        Some(folder) => {
            let short = folder
                .rsplit(['\\', '/'])
                .find(|seg| !seg.is_empty())
                .unwrap_or(folder);
            format!("{short} klasöründe çalışmaya hazır. Aşağıdan ilk mesajını yaz.")
        }
        None => "Aşağıdan ilk mesajını yazarak sohbeti başlatabilirsin.".to_owned(),
    };
    let title_y = cy + 2.0;
    draw_text_centered(
        dl,
        painter,
        &title,
        bx,
        title_y,
        28.0,
        20.0,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        Some(text_max_w),
    );
    draw_text_centered(
        dl,
        painter,
        &subtitle,
        bx,
        title_y + 30.0,
        22.0,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        Some(text_max_w),
    );

    // 3. Quiet hairline-divided shortcut & capability reference panel
    let panel_y = cy + header_h + 20.0;
    let panel_rect = Rect::new(bx, panel_y, block_w, panel_h);
    fill_rect_stroked(
        dl,
        panel_rect,
        c.bg_yuzey,
        R_BUBBLE,
        with_alpha(c.line_iz, 0.78),
        1.0,
    );
    let key_col_w = 118.0_f32;
    for (idx, (keycap, desc)) in TIPS.iter().enumerate() {
        let ry = panel_rect.y + (idx as f32) * row_h;
        if idx > 0 {
            fill_rect(
                dl,
                Rect::new(panel_rect.x + 14.0, ry, panel_rect.w - 28.0, 1.0),
                with_alpha(c.line_iz, 0.45),
                0.0,
            );
        }
        let kw = (measure_width(
            painter,
            keycap,
            FONT_MONO_SMALL - 0.5,
            FontFamily::Mono,
            Weight::Bold,
        ) + 18.0)
            .clamp(30.0, key_col_w - 6.0);
        let krect = Rect::new(panel_rect.x + 14.0, ry + (row_h - 24.0) * 0.5, kw, 24.0);
        fill_rect_stroked(
            dl,
            krect,
            c.bg_blok,
            R_BADGE,
            with_alpha(c.line_iz, 0.75),
            1.0,
        );
        draw_text_centered(
            dl,
            painter,
            keycap,
            krect.x + krect.w * 0.5,
            krect.y,
            krect.h,
            FONT_MONO_SMALL - 0.5,
            FontFamily::Mono,
            Weight::Bold,
            c.text_baslik,
            TextAlign::Center,
            None,
        );
        let desc_x = panel_rect.x + 14.0 + key_col_w + 8.0;
        draw_text_centered(
            dl,
            painter,
            desc,
            desc_x,
            ry,
            row_h,
            FONT_SMALL + 0.5,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            Some((panel_rect.x + panel_rect.w - 14.0 - desc_x).max(60.0)),
        );
    }

    dl.push(Command::PopClip);
}

#[allow(clippy::too_many_arguments)]
fn draw_session_strip(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    x: f32,
    y: f32,
    w: f32,
    session_meta: Option<&str>,
    notices: &[String],
) {
    let c = &theme.colors;
    let mut cy = y;
    if let Some(meta) = session_meta.filter(|s| !s.trim().is_empty()) {
        let bar = Rect::new(x, cy, w, 26.0);
        fill_rect(dl, bar, c.bg_blok, R_SMALL_BTN);
        draw_text_centered(
            dl,
            painter,
            meta,
            bar.x + 12.0,
            bar.y,
            bar.h,
            FONT_SMALL - 0.5,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            Some((bar.w - 24.0).max(40.0)),
        );
        cy += 32.0;
    }

    if !notices.is_empty() {
        let mut cx = x;
        let mut row = 0usize;
        for note in notices {
            let pw = (measure_width(
                painter,
                note,
                FONT_SMALL - 1.0,
                FontFamily::Ui,
                Weight::Regular,
            ) + 18.0)
                .min(w);
            if cx > x && cx + pw > x + w {
                row += 1;
                if row >= 2 {
                    break;
                }
                cx = x;
                cy += 26.0;
            }
            let pill = Rect::new(cx, cy, pw, 22.0);
            let is_warn = note.contains("limit") || note.contains('%');
            let (bg, fg) = if is_warn {
                (c.warn_sari_zemin, c.warn_sari)
            } else {
                (c.bg_kuyu, c.text_soluk)
            };
            fill_rect(dl, pill, bg, R_BADGE);
            draw_text_centered(
                dl,
                painter,
                note,
                pill.x + 9.0,
                pill.y,
                pill.h,
                FONT_SMALL - 1.0,
                FontFamily::Ui,
                Weight::Regular,
                fg,
                TextAlign::Left,
                Some((pill.w - 18.0).max(20.0)),
            );
            cx += pw + 6.0;
        }
    }
}

fn draw_ministur_composer(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    in_rect: Rect,
    data: &MinisturData,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    fill_rect_stroked(
        dl,
        in_rect,
        c.bg_yuzey,
        R_BUBBLE,
        with_alpha(c.line_iz, 0.85),
        1.0,
    );

    let attach_offset = if data.attachments.is_empty() {
        0.0
    } else {
        let mut ax = in_rect.x + 12.0;
        let ay = in_rect.y + 8.0;
        for (idx, att) in data.attachments.iter().enumerate() {
            let label = if att.dims_label.is_empty() {
                att.label.clone()
            } else {
                format!("{} · {}", att.label, att.dims_label)
            };
            let lw = measure_width(painter, &label, FONT_SMALL - 1.0, FontFamily::Ui, Weight::Regular);
            let chip_w = (26.0 + lw + 26.0).min((in_rect.w - 24.0).max(96.0));
            if ax + chip_w > in_rect.x + in_rect.w - 12.0 {
                break;
            }
            let chip_rect = Rect::new(ax, ay, chip_w, 26.0);
            fill_rect_stroked(
                dl,
                chip_rect,
                c.bg_blok,
                R_SMALL_BTN,
                with_alpha(c.line_iz, 0.8),
                1.0,
            );
            // Compact square miniature image/file preview tile (theme tokens only)
            let thumb = Rect::new(chip_rect.x + 4.0, chip_rect.y + 4.0, 18.0, 18.0);
            fill_rect(dl, thumb, c.accent_nane_zemin, 3.0);
            if att.is_image {
                fill_rect(dl, Rect::new(thumb.x + 4.0, thumb.y + 4.0, 3.0, 3.0), c.accent_nane, 1.0);
                fill_rect(dl, Rect::new(thumb.x + 3.0, thumb.y + 11.0, 12.0, 4.0), c.accent_nane, 1.0);
                fill_rect(dl, Rect::new(thumb.x + 6.0, thumb.y + 8.0, 6.0, 3.0), c.accent_nane, 1.0);
            } else {
                fill_rect(dl, Rect::new(thumb.x + 4.0, thumb.y + 5.0, 10.0, 2.0), c.text_soluk, 0.5);
                fill_rect(dl, Rect::new(thumb.x + 4.0, thumb.y + 9.0, 8.0, 2.0), c.text_soluk, 0.5);
                fill_rect(dl, Rect::new(thumb.x + 4.0, thumb.y + 13.0, 6.0, 2.0), c.text_soluk, 0.5);
            }
            draw_text_centered(
                dl,
                painter,
                &label,
                chip_rect.x + 26.0,
                chip_rect.y,
                chip_rect.h,
                FONT_SMALL - 1.0,
                FontFamily::Ui,
                Weight::Regular,
                c.text_govde,
                TextAlign::Left,
                Some((chip_w - 50.0).max(24.0)),
            );
            let rm_rect = Rect::new(chip_rect.x + chip_rect.w - 22.0, chip_rect.y + 3.0, 20.0, 20.0);
            let rm_im = motion
                .map(|m| m.interaction(&HitTarget::MinisturAttachmentRemove(idx)))
                .unwrap_or(InteractiveMotion::REST);
            if rm_im.hover > 0.02 || rm_im.press > 0.02 {
                fill_rect(dl, rm_rect, c.hover_yuzey, 4.0);
            }
            draw_text_centered(
                dl,
                painter,
                "×",
                rm_rect.x + rm_rect.w * 0.5,
                rm_rect.y,
                rm_rect.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Bold,
                lerp_rgba(c.text_en_soluk, c.text_baslik, rm_im.hover),
                TextAlign::Center,
                None,
            );
            ax += chip_w + 6.0;
        }
        MINISTUR_ATTACHMENT_ROW_H
    };

    let text_w = (in_rect.w - 28.0).max(80.0);
    let max_visible_lines = ((in_rect.h - 56.0 - attach_offset) / MINISTUR_COMPOSER_LINE_H)
        .floor()
        .max(1.0) as usize;
    if let Some(typed) = data.composer_text.as_deref() {
        let lines = wrap_composer_ranges(
            painter,
            typed,
            text_w,
            FONT_MINISTUR_BODY,
            FontFamily::Ui,
            Weight::Regular,
        );
        let cursor = data.composer_cursor.unwrap_or(typed.len()).min(typed.len());
        // Caret line: the last line starting at or before the caret.
        let caret_line = lines
            .iter()
            .rposition(|(_, start)| *start <= cursor)
            .unwrap_or(0);
        // Bottom-anchored window, scrolled up when the caret sits above it.
        let mut visible_start = lines.len().saturating_sub(max_visible_lines);
        visible_start = visible_start.min(caret_line);
        let visible_end = (visible_start + max_visible_lines).min(lines.len());
        let sel = data
            .composer_selection
            .filter(|(s, e)| s < e)
            .map(|(s, e)| (s.min(typed.len()), e.min(typed.len())));
        let mut ty = in_rect.y + 10.0 + attach_offset;
        for (idx, (line, start)) in lines[visible_start..visible_end].iter().enumerate() {
            let line_idx = visible_start + idx;
            let end = start + line.len();
            if let Some((s, e)) = sel
                && s < end.max(start + 1)
                && e > *start
            {
                let lo = s.max(*start) - start;
                let hi = e.min(end) - start;
                let x0 = measure_width(painter, &line[..lo], FONT_MINISTUR_BODY, FontFamily::Ui, Weight::Regular);
                let mut x1 = measure_width(painter, &line[..hi], FONT_MINISTUR_BODY, FontFamily::Ui, Weight::Regular);
                if e > end && line_idx + 1 < lines.len() || line.is_empty() {
                    x1 += 6.0; // selected line break
                }
                fill_rect(
                    dl,
                    Rect::new(in_rect.x + 14.0 + x0, ty + 1.0, (x1 - x0).max(2.0), MINISTUR_COMPOSER_LINE_H - 2.0),
                    c.accent_nane_zemin_arti,
                    3.0,
                );
            }
            if !line.is_empty() {
                draw_text_centered(
                    dl,
                    painter,
                    line,
                    in_rect.x + 14.0,
                    ty,
                    MINISTUR_COMPOSER_LINE_H,
                    FONT_MINISTUR_BODY,
                    FontFamily::Ui,
                    Weight::Regular,
                    c.text_govde,
                    TextAlign::Left,
                    Some(text_w),
                );
            }
            if line_idx == caret_line && crate::primitives::caret_blink_on() {
                let col = cursor.saturating_sub(*start).min(line.len());
                let col = (0..=col).rev().find(|&i| line.is_char_boundary(i)).unwrap_or(0);
                let lw = if col == 0 {
                    0.0
                } else {
                    measure_width(painter, &line[..col], FONT_MINISTUR_BODY, FontFamily::Ui, Weight::Regular)
                        .min(text_w - 2.0)
                };
                fill_rect(
                    dl,
                    Rect::new(in_rect.x + 14.0 + lw + 1.0, ty + 3.0, 1.5, 16.0),
                    c.accent_nane,
                    0.5,
                );
            }
            ty += MINISTUR_COMPOSER_LINE_H;
        }
    } else {
        draw_text_centered(
            dl,
            painter,
            &data.placeholder,
            in_rect.x + 14.0,
            in_rect.y + 12.0 + attach_offset,
            MINISTUR_COMPOSER_LINE_H,
            FONT_MINISTUR_BODY,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            Some(text_w),
        );
        if crate::primitives::caret_blink_on() {
            fill_rect(
                dl,
                Rect::new(in_rect.x + 13.0, in_rect.y + 15.0 + attach_offset, 1.5, 16.0),
                c.accent_nane,
                0.5,
            );
        }
    }

    // Chip bar + "Gönder" button
    let bar_y = in_rect.y + in_rect.h - 10.0 - 32.0;
    let mut cx = in_rect.x + 14.0;
    // Model and effort sit right before the send button.
    let model_w = data.model_label.as_deref().map_or(0.0, |l| {
        measure_width(painter, l, FONT_SMALL - 0.5, FontFamily::Ui, Weight::Regular) + 14.0
    });
    // Chips never run under the model label / send button on a narrow window.
    let send_w_early =
        measure_width(painter, &data.send_label, FONT_SMALL, FontFamily::Ui, Weight::Bold) + 32.0;
    let chip_limit = in_rect.x + in_rect.w - 14.0 - send_w_early - 8.0 - if model_w > 0.0 { model_w + 8.0 } else { 0.0 };
    if data.chips.is_empty() && data.quick_replies.is_empty() {
        draw_text_centered(
            dl,
            painter,
            "Enter gönder · Shift+Enter yeni satır",
            cx,
            bar_y,
            32.0,
            FONT_SMALL - 0.5,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            Some((in_rect.w - 150.0 - model_w).max(60.0)),
        );
    } else {
        for (label, active) in &data.chips {
            let cw =
                measure_width(painter, label, FONT_SMALL, FontFamily::Ui, Weight::Regular) + 20.0;
            if cx + cw > chip_limit {
                break;
            }
            let chip_rect = Rect::new(cx, bar_y + 1.0, cw, 30.0);
            if *active {
                fill_rect(dl, chip_rect, c.bg_chip_aktif, R_SMALL_BTN);
            }
            draw_text_centered(
                dl,
                painter,
                label,
                chip_rect.x + chip_rect.w * 0.5,
                chip_rect.y,
                chip_rect.h,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                if *active { c.text_govde } else { c.text_soluk },
                TextAlign::Center,
                None,
            );
            cx += cw + 6.0;
        }
    }
    let quick_limit = (in_rect.x + in_rect.w - 14.0 - model_w - 70.0).max(cx);
    for (idx, rect) in quick_reply_rects(
        |t, f, w| measure_width(painter, t, f, FontFamily::Ui, w),
        in_rect,
        data,
        quick_limit,
    ) {
        let hover = motion.map(|m| m.interaction(&quick_target(data, idx)).hover).unwrap_or(0.0);
        fill_rect_stroked(
            dl,
            rect,
            lerp_rgba(c.bg_blok, c.bg_chip_aktif, hover),
            R_SMALL_BTN,
            with_alpha(c.line_iz, 0.9),
            1.0,
        );
        draw_text_centered(
            dl,
            painter,
            &data.quick_replies[idx],
            rect.x + rect.w * 0.5,
            rect.y,
            rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            lerp_rgba(c.text_soluk, c.text_govde, hover),
            TextAlign::Center,
            None,
        );
    }

    let send_w = measure_width(
        painter,
        &data.send_label,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
    ) + 32.0;
    let send_rect = Rect::new(in_rect.x + in_rect.w - 14.0 - send_w, bar_y, send_w, 32.0);
    if let Some(label) = data.model_label.as_deref() {
        let label_x = send_rect.x - 8.0 - (model_w - 14.0);
        // Only when it does not run into the chips on the left.
        if label_x > cx + 8.0 {
            // Clicking it opens the agent's own model picker, so it brightens on hover.
            let hover = motion
                .map(|m| m.interaction(&HitTarget::MinisturModel).hover)
                .unwrap_or(0.0);
            draw_text_centered(
                dl,
                painter,
                label,
                label_x,
                bar_y,
                32.0,
                FONT_SMALL - 0.5,
                FontFamily::Ui,
                Weight::Regular,
                lerp_rgba(c.text_soluk, c.text_govde, hover),
                TextAlign::Left,
                Some(model_w - 14.0 + 2.0),
            );
        }
    }
    let send_im = motion
        .map(|m| m.interaction(&HitTarget::MinisturSend))
        .unwrap_or(InteractiveMotion::REST);
    let send_vis = draw_interactive_surface(
        dl,
        theme,
        send_rect,
        R_MED_BTN,
        c.accent_nane_zemin,
        c.accent_nane_zemin_arti,
        lerp_rgba(c.accent_nane_zemin, c.press_yuzey, 0.35),
        c.accent_nane,
        send_im,
        1.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        &data.send_label,
        send_vis.x + send_vis.w * 0.5,
        send_vis.y,
        send_vis.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.accent_nane_acik,
        TextAlign::Center,
        None,
    );
}

#[cfg(test)]
mod zoom_tests {
    use super::*;
    use crate::sample::ministur_main;

    #[test]
    fn bigger_text_makes_the_stream_taller_and_keeps_hit_targets_on_their_blocks() {
        let content = Rect::new(300.0, 60.0, 900.0, 560.0);
        let input = Rect::new(300.0, 630.0, 900.0, 80.0);
        let mut normal = ministur_main();
        normal.zoom = 1.0;
        let mut big = ministur_main();
        big.zoom = 1.4;

        let (_, m1) = compute_ministur_scroll_metrics_approx(content, &normal, None);
        let (_, m2) = compute_ministur_scroll_metrics_approx(content, &big, None);
        assert!(m2.total > m1.total * 1.2, "{} vs {}", m2.total, m1.total);

        // The approval buttons stay inside the stream column and keep a sane size.
        let mut approx = crate::layout::ApproxMeasure;
        let rects = compute_ministur_hit_rects(&mut approx, content, input, &big, None, None);
        if let Some((allow, always, deny)) = rects.approval {
            for r in [allow, always, deny] {
                assert!(r.w > 40.0 && r.h > 30.0 && r.x >= content.x, "{r:?}");
            }
            assert!(allow.x < always.x && always.x < deny.x);
            let base = compute_ministur_hit_rects(&mut crate::layout::ApproxMeasure, content, input, &normal, None, None);
            if let Some((a1, _, _)) = base.approval {
                assert!(allow.h > a1.h * 1.2, "buttons scale with the text");
            }
        }
        // Garbage zoom values are tamed instead of breaking the layout.
        let mut weird = ministur_main();
        weird.zoom = f32::NAN;
        assert!(compute_ministur_scroll_metrics_approx(content, &weird, None).1.total.is_finite());
    }

    #[test]
    fn a_choice_card_gets_one_stacked_hit_row_per_option_at_any_zoom() {
        use crate::sample::{ChoiceCardOption, MinisturBlock};
        let content = Rect::new(300.0, 60.0, 900.0, 560.0);
        let input = Rect::new(300.0, 630.0, 900.0, 80.0);
        let opt = |l: &str, d: &str| ChoiceCardOption { label: l.into(), description: d.into(), other: false };
        for zoom in [1.0, 1.4] {
            let mut data = ministur_main();
            data.blocks = vec![MinisturBlock::ChoiceCard {
                header: "Ask".into(),
                question: "Hangi renk?".into(),
                options: vec![opt("Red", "kirmizi"), opt("Blue", ""), opt("Green", "")],
            }];
            data.zoom = zoom;
            let rects = compute_ministur_hit_rects(&mut crate::layout::ApproxMeasure, content, input, &data, None, None);
            assert_eq!(rects.choices.len(), 3, "zoom {zoom}");
            assert!(rects.choices.windows(2).all(|w| w[0].1.y + w[0].1.h <= w[1].1.y + 0.5));
            assert!(rects.choices.iter().all(|(_, r)| r.x >= content.x && r.x + r.w <= content.x + content.w));
            assert_eq!(rects.choices.iter().map(|(i, _)| *i).collect::<Vec<_>>(), [0, 1, 2]);
        }
    }

    #[test]
    fn quick_reply_pills_sit_in_the_bar_left_of_the_model_label_without_overlap() {
        let content = Rect::new(300.0, 60.0, 900.0, 560.0);
        let input = Rect::new(300.0, 630.0, 900.0, 80.0);
        let mut data = ministur_main();
        data.model_label = Some("Opus 5.6 · high".into());
        data.quick_replies = vec!["Devam et".into(), "Evet".into(), "Hayır".into(), "Tamam".into()];
        let r = compute_ministur_hit_rects(&mut crate::layout::ApproxMeasure, content, input, &data, None, None);
        assert_eq!(r.quick.len(), 4);
        let label = r.model_label.expect("label");
        assert!(r.quick.windows(2).all(|w| w[0].1.x + w[0].1.w <= w[1].1.x));
        assert!(r.quick.iter().all(|(_, q)| q.x + q.w <= label.x));
        // A narrow window drops pills instead of overlapping the label.
        let narrow = Rect::new(300.0, 630.0, 220.0, 80.0);
        let content = Rect::new(300.0, 60.0, 220.0, 560.0);
        let r = compute_ministur_hit_rects(&mut crate::layout::ApproxMeasure, content, narrow, &data, None, None);
        assert!(r.quick.len() < 4);
    }
}
