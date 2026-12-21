//! Thin theme-tokenized scrollbar geometry, dragging math, and shared "En alta dön ↓" pill
//! for both Code terminal history and Ministür stream views.

use ade_core::{CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::motion::{InteractiveMotion, UiMotionState, lerp_f32, lerp_rgba};
use crate::primitives::{
    draw_interactive_surface, draw_text_centered, fill_rect, fill_rect_stroked,
};
use crate::theme::{TRANSPARENT, Theme, with_alpha};

/// Width of the invisible pointer hit lane along the right edge of a scrollable viewport.
pub const SCROLLBAR_HIT_W: f32 = 12.0;
const SCROLLBAR_PAD_Y: f32 = 6.0;
const SCROLLBAR_MIN_THUMB_H: f32 = 28.0;
const SCROLLBAR_REST_W: f32 = 4.0;
const SCROLLBAR_HOVER_W: f32 = 7.0;
const SCROLLBAR_RIGHT_INSET: f32 = 3.0;

/// Scrollable range metrics measured from the live bottom (`offset_from_bottom == 0.0`).
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct ScrollMetrics {
    /// Total scrollable extent (lines in Code terminal, logical pixels in Ministür).
    pub total: f32,
    /// Visible viewport extent (screen lines in Code terminal, logical pixels in Ministür).
    pub visible: f32,
    /// Offset measured upward from the live bottom (`0.0` = pinned at bottom).
    pub offset_from_bottom: f32,
}

impl ScrollMetrics {
    pub fn max_offset(self) -> f32 {
        (self.total - self.visible).max(0.0)
    }

    pub fn is_scrollable(self) -> bool {
        self.max_offset() > 0.5 && self.visible > 0.0
    }

    pub fn clamped_offset(self) -> f32 {
        self.offset_from_bottom.clamp(0.0, self.max_offset())
    }
}

/// Computed logical rectangles for the scrollbar hit track and draggable thumb.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct ScrollbarGeometry {
    pub track: Rect,
    pub thumb: Rect,
}

/// Compute scrollbar track and thumb rectangles inside `viewport`.
/// Returns `None` when the content fits inside `viewport` (nothing to scroll).
pub fn compute_scrollbar_geometry(
    viewport: Rect,
    metrics: ScrollMetrics,
) -> Option<ScrollbarGeometry> {
    if !metrics.is_scrollable() || viewport.w < 24.0 || viewport.h < SCROLLBAR_MIN_THUMB_H + 12.0 {
        return None;
    }
    let track_h = (viewport.h - SCROLLBAR_PAD_Y * 2.0).max(SCROLLBAR_MIN_THUMB_H);
    let track = Rect::new(
        viewport.x + viewport.w - SCROLLBAR_HIT_W,
        viewport.y + SCROLLBAR_PAD_Y,
        SCROLLBAR_HIT_W,
        track_h,
    );
    let ratio = (metrics.visible / metrics.total.max(metrics.visible)).clamp(0.02, 1.0);
    let thumb_h = (track_h * ratio).clamp(SCROLLBAR_MIN_THUMB_H, track_h);
    let travel = (track_h - thumb_h).max(0.0);
    let max_off = metrics.max_offset();
    // offset == 0 (live bottom) -> thumb sits at bottom (`progress_from_top == 1.0`).
    // offset == max_off (top of history) -> thumb sits at top (`progress_from_top == 0.0`).
    let progress_from_top = if max_off > 0.0 {
        1.0 - (metrics.clamped_offset() / max_off).clamp(0.0, 1.0)
    } else {
        1.0
    };
    let thumb_y = track.y + travel * progress_from_top;
    let thumb = Rect::new(track.x, thumb_y, track.w, thumb_h);
    Some(ScrollbarGeometry { track, thumb })
}

/// Map a logical pointer Y coordinate (with `grab_offset_y` inside the thumb) back to
/// `offset_from_bottom` in `0.0..=metrics.max_offset()`.
pub fn scrollbar_offset_from_pointer(
    geom: ScrollbarGeometry,
    metrics: ScrollMetrics,
    pointer_y: f32,
    grab_offset_y: f32,
) -> f32 {
    let max_off = metrics.max_offset();
    if max_off <= 0.0 {
        return 0.0;
    }
    let travel = (geom.track.h - geom.thumb.h).max(0.0);
    if travel <= 0.0 {
        return 0.0;
    }
    let desired_thumb_y = (pointer_y - grab_offset_y).clamp(geom.track.y, geom.track.y + travel);
    let progress_from_top = ((desired_thumb_y - geom.track.y) / travel).clamp(0.0, 1.0);
    ((1.0 - progress_from_top) * max_off).clamp(0.0, max_off)
}

/// Draw the thin, hover-expanding scrollbar using pure theme tokens.
pub fn draw_scrollbar(
    dl: &mut DisplayList,
    theme: &Theme,
    geom: ScrollbarGeometry,
    hover_amount: f32,
    dragging: bool,
) {
    let c = &theme.colors;
    let emphasis = if dragging {
        1.0_f32
    } else {
        hover_amount.clamp(0.0, 1.0)
    };
    let visual_w = lerp_f32(SCROLLBAR_REST_W, SCROLLBAR_HOVER_W, emphasis);
    let right_edge = geom.track.x + geom.track.w - SCROLLBAR_RIGHT_INSET;

    if emphasis > 0.02 {
        let track_pill = Rect::new(
            right_edge - visual_w,
            geom.track.y,
            visual_w,
            geom.track.h,
        );
        fill_rect(
            dl,
            track_pill,
            with_alpha(c.bg_blok, 0.42 * emphasis),
            visual_w * 0.5,
        );
    }

    let thumb_pill = Rect::new(
        right_edge - visual_w,
        geom.thumb.y,
        visual_w,
        geom.thumb.h,
    );
    let rest_color = with_alpha(c.text_en_soluk, 0.46);
    let hover_color = lerp_rgba(c.text_soluk, c.accent_nane, 0.35);
    let drag_color = c.accent_nane;
    let thumb_color = if dragging {
        drag_color
    } else {
        lerp_rgba(rest_color, hover_color, emphasis)
    };
    fill_rect(dl, thumb_pill, thumb_color, visual_w * 0.5);
}

/// Compute the `"En alta dön ↓"` return pill anchored in the bottom-right corner of `viewport`
/// with clean clearance from the right scrollbar lane.
pub fn compute_scroll_bottom_pill_rect(viewport: Rect) -> Rect {
    let w = 130.0_f32.min((viewport.w - 32.0).max(96.0));
    let h = 28.0;
    let x = (viewport.x + viewport.w - w - 20.0).max(viewport.x + 8.0);
    let y = (viewport.y + viewport.h - h - 14.0).max(viewport.y + 8.0);
    Rect::new(x, y, w, h)
}

/// Draw the floating `"En alta dön ↓"` pill (shared by Code terminal and Ministür stream).
pub fn draw_scroll_to_bottom_pill(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    pill: Rect,
    motion: Option<&UiMotionState>,
) {
    let im = motion
        .map(|m| m.interaction(&HitTarget::TerminalScrollBottom))
        .unwrap_or(InteractiveMotion::REST);
    let vis = draw_interactive_surface(
        dl,
        theme,
        pill,
        14.0,
        theme.colors.bg_yuzey,
        theme.colors.hover_yuzey,
        theme.colors.press_yuzey,
        theme.colors.hover_border,
        im,
        1.0,
        true,
    );
    fill_rect_stroked(
        dl,
        vis,
        TRANSPARENT,
        14.0,
        lerp_rgba(
            theme.colors.line_iz,
            theme.colors.accent_nane,
            0.35 + 0.4 * im.hover,
        ),
        1.0,
    );
    draw_text_centered(
        dl,
        painter,
        "En alta dön ↓",
        vis.x + vis.w * 0.5,
        vis.y,
        vis.h,
        12.0,
        FontFamily::Ui,
        Weight::Bold,
        lerp_rgba(
            theme.colors.accent_nane,
            theme.colors.text_baslik,
            im.hover * 0.35,
        ),
        TextAlign::Center,
        Some((vis.w - 14.0).max(40.0)),
    );
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn scrollbar_geometry_tracks_bottom_mid_and_top_and_inverts_drag_cleanly() {
        let vp = Rect::new(280.0, 100.0, 900.0, 600.0);
        // Fits inside viewport -> hidden
        let flat = ScrollMetrics {
            total: 40.0,
            visible: 40.0,
            offset_from_bottom: 0.0,
        };
        assert!(compute_scrollbar_geometry(vp, flat).is_none());

        // 10k lines history, 40 visible -> minimum thumb height enforced, pinned at bottom
        let at_bottom = ScrollMetrics {
            total: 10_040.0,
            visible: 40.0,
            offset_from_bottom: 0.0,
        };
        let g_bot = compute_scrollbar_geometry(vp, at_bottom).expect("scrollable");
        assert!((g_bot.thumb.h - SCROLLBAR_MIN_THUMB_H).abs() < 0.01);
        assert!(
            ((g_bot.thumb.y + g_bot.thumb.h) - (g_bot.track.y + g_bot.track.h)).abs() < 0.1,
            "offset=0 must place thumb at track bottom"
        );

        // Top of history -> thumb sits at track top
        let at_top = ScrollMetrics {
            offset_from_bottom: 10_000.0,
            ..at_bottom
        };
        let g_top = compute_scrollbar_geometry(vp, at_top).expect("scrollable");
        assert!((g_top.thumb.y - g_top.track.y).abs() < 0.1);

        // Round-trip pointer drag back to mid offset
        let mid = ScrollMetrics {
            offset_from_bottom: 5_000.0,
            ..at_bottom
        };
        let g_mid = compute_scrollbar_geometry(vp, mid).expect("scrollable");
        let recovered = scrollbar_offset_from_pointer(g_mid, mid, g_mid.thumb.y + 10.0, 10.0);
        assert!(
            (recovered - 5_000.0).abs() < 1.0,
            "expected ~5000, got {recovered}"
        );
    }
}
