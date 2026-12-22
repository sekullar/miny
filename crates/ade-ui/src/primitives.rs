use ade_core::{
    Command, CpuPainter, DisplayList, FontFamily, Rect, Rgba, StrokeStyle, TextAlign, Weight,
};

use crate::layout::{baseline_centered, truncate_ellipsis};
use crate::motion::{InteractiveMotion, lerp_rgba};
use crate::sample::{ContextRing, Provider};
use crate::state::AgentKind;
use crate::theme::{TRANSPARENT, Theme, circle_radii, uniform_radii, with_alpha};

pub fn fill_rect(dl: &mut DisplayList, rect: Rect, color: Rgba, radius: f32) {
    dl.push(Command::Rect {
        rect,
        color,
        radii: uniform_radii(radius),
        stroke: None,
        shadow: None,
    });
}

pub fn fill_rect_shadow(
    dl: &mut DisplayList,
    rect: Rect,
    color: Rgba,
    radius: f32,
    shadow: (f32, f32, f32, Rgba),
) {
    dl.push(Command::Rect {
        rect,
        color,
        radii: uniform_radii(radius),
        stroke: None,
        shadow: Some(shadow),
    });
}

pub fn fill_rect_stroked(
    dl: &mut DisplayList,
    rect: Rect,
    color: Rgba,
    radius: f32,
    stroke_color: Rgba,
    stroke_width: f32,
) {
    dl.push(Command::Rect {
        rect,
        color,
        radii: uniform_radii(radius),
        stroke: Some(StrokeStyle {
            color: stroke_color,
            width: stroke_width,
        }),
        shadow: None,
    });
}

pub fn fill_circle(dl: &mut DisplayList, cx: f32, cy: f32, diameter: f32, color: Rgba) {
    let r = diameter * 0.5;
    dl.push(Command::Rect {
        rect: Rect::new(cx - r, cy - r, diameter, diameter),
        color,
        radii: circle_radii(diameter),
        stroke: None,
        shadow: None,
    });
}

/// Circle with a solid background-colored cutout ring around it (matches CSS `box-shadow: 0 0 0 2px <cut>`).
pub fn fill_circle_cutout(
    dl: &mut DisplayList,
    cx: f32,
    cy: f32,
    diameter: f32,
    color: Rgba,
    cut_color: Rgba,
    cut_width: f32,
) {
    fill_circle(dl, cx, cy, diameter + cut_width * 2.0, cut_color);
    fill_circle(dl, cx, cy, diameter, color);
}

pub fn draw_icon(
    dl: &mut DisplayList,
    name: &str,
    x: f32,
    y: f32,
    size: f32,
    override_color: Option<Rgba>,
) {
    dl.push(Command::Icon {
        name: name.to_string(),
        x,
        y,
        size,
        override_color,
    });
}

/// Draw a real AI brand icon centered inside `(cx, cy)`.
///
/// Brand colors for Claude (`#D97757`) and agy (gradient) never change across themes;
/// Codex (monochrome OpenAI mark) adapts via `theme.colors.brand_codex` so it stays crisp
/// on both dark and light (`Beyaz`) backgrounds.
pub fn draw_ai_icon_centered(
    dl: &mut DisplayList,
    theme: &Theme,
    provider: Provider,
    cx: f32,
    cy: f32,
    size: f32,
) {
    let override_color = match provider {
        Provider::Codex => Some(theme.colors.brand_codex),
        Provider::Claude | Provider::Agy => None,
    };
    draw_icon(
        dl,
        provider.icon_name(),
        cx - size * 0.5,
        cy - size * 0.5,
        size,
        override_color,
    );
}

/// Draw an `AgentKind` icon centered at `(cx, cy)` (brand icons for Claude/Codex/agy, embedded
/// terminal SVG for `AgentKind::Shell`).
pub fn draw_agent_icon_centered(
    dl: &mut DisplayList,
    theme: &Theme,
    agent: AgentKind,
    cx: f32,
    cy: f32,
    size: f32,
) {
    match agent.to_provider() {
        Some(provider) => draw_ai_icon_centered(dl, theme, provider, cx, cy, size),
        None => crate::icons::draw_embedded_svg(
            dl,
            crate::icons::TERMINAL_SVG,
            cx - size * 0.5,
            cy - size * 0.5,
            size,
            theme.colors.text_govde,
        ),
    }
}

/// Scale a rectangle symmetrically around its geometric center.
#[inline]
pub fn scale_rect_center(rect: Rect, scale: f32) -> Rect {
    if (scale - 1.0).abs() < 0.0005 {
        return rect;
    }
    let nw = rect.w * scale;
    let nh = rect.h * scale;
    Rect::new(
        rect.x + (rect.w - nw) * 0.5,
        rect.y + (rect.h - nh) * 0.5,
        nw,
        nh,
    )
}

/// Compute visual control rectangle for hover lift (<= 1.5 px, never shifting hit target)
/// and mouse-down tactile press shrink (~2.5% around center, spring-rebounded).
#[inline]
pub fn interactive_rect(base: Rect, interaction: InteractiveMotion, lift_px: f32) -> Rect {
    let press_scale = 1.0 - 0.025 * interaction.press.clamp(-0.08, 1.05);
    let lift_y = -lift_px.clamp(0.0, 2.0) * interaction.hover.clamp(0.0, 1.0)
        * (1.0 - interaction.press.clamp(0.0, 1.0));
    let lifted = Rect::new(base.x, base.y + lift_y, base.w, base.h);
    scale_rect_center(lifted, press_scale)
}

/// Blend base -> hover -> press fill color smoothly.
#[inline]
pub fn interactive_fill_color(
    base: Rgba,
    hover_bg: Rgba,
    press_bg: Rgba,
    interaction: InteractiveMotion,
) -> Rgba {
    let hovered = lerp_rgba(base, hover_bg, interaction.hover.clamp(0.0, 1.0));
    lerp_rgba(hovered, press_bg, interaction.press.clamp(0.0, 1.0))
}

/// Draw a consistent interactive button/card/row surface with smooth hover tint, subtle hover
/// border, mouse-down press darkening & ~2.5% scale, and optional calm keyboard focus ring.
/// Returns the visual `Rect` so inner text/icons track the press/lift subtly.
#[allow(clippy::too_many_arguments)]
pub fn draw_interactive_surface(
    dl: &mut DisplayList,
    theme: &Theme,
    base_rect: Rect,
    radius: f32,
    base_bg: Rgba,
    hover_bg: Rgba,
    press_bg: Rgba,
    border_color: Rgba,
    interaction: InteractiveMotion,
    lift_px: f32,
    focused: bool,
) -> Rect {
    let vis = interactive_rect(base_rect, interaction, lift_px);
    let fill = interactive_fill_color(base_bg, hover_bg, press_bg, interaction);
    let hover = interaction.hover.clamp(0.0, 1.0);
    let press = interaction.press.clamp(0.0, 1.0);
    let border_alpha = (hover * 0.72 + press * 0.28).clamp(0.0, 0.92);
    if border_alpha > 0.02 {
        fill_rect_stroked(
            dl,
            vis,
            fill,
            radius,
            with_alpha(border_color, border_alpha),
            1.0,
        );
    } else {
        fill_rect(dl, vis, fill, radius);
    }
    if focused {
        draw_focus_ring(dl, theme, base_rect, radius);
    }
    vis
}

/// Draw three horizontal dots (`⋯`) centered inside `(cx, cy)` for session row menu triggers.
pub fn draw_more_dots(dl: &mut DisplayList, cx: f32, cy: f32, color: Rgba) {
    let d = 2.4;
    let step = 4.5;
    fill_circle(dl, cx - step, cy, d, color);
    fill_circle(dl, cx, cy, d, color);
    fill_circle(dl, cx + step, cy, d, color);
}

/// Draw keyboard focus outline: `1.5px solid focus_ring`, `2px` outward offset.
pub fn draw_focus_ring(dl: &mut DisplayList, theme: &Theme, rect: Rect, radius: f32) {
    let pad = 2.0;
    let ring_rect = Rect::new(
        rect.x - pad,
        rect.y - pad,
        rect.w + pad * 2.0,
        rect.h + pad * 2.0,
    );
    dl.push(Command::Rect {
        rect: ring_rect,
        color: TRANSPARENT,
        radii: uniform_radii(radius + pad * 0.5),
        stroke: Some(StrokeStyle {
            color: theme.colors.focus_ring,
            width: 1.5,
        }),
        shadow: None,
    });
}

/// Half period of the text caret blink.
pub const CARET_BLINK_HALF_MS: u64 = 530;

static CARET_EPOCH: std::sync::OnceLock<std::time::Instant> = std::sync::OnceLock::new();
static CARET_RESET_MS: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);

fn caret_now_ms() -> u64 {
    CARET_EPOCH
        .get_or_init(std::time::Instant::now)
        .elapsed()
        .as_millis() as u64
}

/// Restart the blink so the caret is solid right after the user typed (it stays visible while typing).
pub fn caret_blink_reset() {
    CARET_RESET_MS.store(caret_now_ms(), std::sync::atomic::Ordering::Relaxed);
}

/// Whether the blinking caret is in its visible phase right now.
pub fn caret_blink_on() -> bool {
    let since = caret_now_ms().saturating_sub(CARET_RESET_MS.load(std::sync::atomic::Ordering::Relaxed));
    (since / CARET_BLINK_HALF_MS).is_multiple_of(2)
}

/// Time until the caret flips phase (used to sleep exactly until the next repaint).
pub fn caret_blink_next_change() -> std::time::Duration {
    let since = caret_now_ms().saturating_sub(CARET_RESET_MS.load(std::sync::atomic::Ordering::Relaxed));
    std::time::Duration::from_millis(CARET_BLINK_HALF_MS - since % CARET_BLINK_HALF_MS)
}

/// Draw a crisp vertical text cursor bar in mint (`#79BDB1`).
pub fn draw_caret(dl: &mut DisplayList, theme: &Theme, x: f32, top_y: f32, height: f32) {
    fill_rect(
        dl,
        Rect::new(x, top_y, 1.5, height.max(4.0)),
        theme.colors.accent_nane,
        0.75,
    );
}

/// Draw a context ring with continuous float percentage (smooth spring sweep for animations).
#[allow(clippy::too_many_arguments)]
pub fn draw_context_ring_smooth(
    dl: &mut DisplayList,
    theme: &Theme,
    cx: f32,
    cy: f32,
    radius: f32,
    stroke_w: f32,
    ring: ContextRing,
    display_pct: Option<f32>,
    opacity: f32,
    round_cap: bool,
) {
    let c = &theme.colors;
    match ring {
        ContextRing::Unknown => {
            draw_context_ring(dl, theme, cx, cy, radius, stroke_w, ring, opacity, round_cap);
        }
        ContextRing::Known {
            remaining_pct,
            stale,
        } => {
            let eff_opacity = if stale { opacity * 0.6 } else { opacity };
            let track = with_alpha(c.line_iz, eff_opacity);
            dl.push(Command::Ring {
                cx,
                cy,
                r: radius,
                width: stroke_w,
                start: -90.0,
                sweep: 360.0,
                color: track,
                round_cap: false,
            });
            let pct_f = display_pct
                .unwrap_or(f32::from(remaining_pct))
                .clamp(0.0, 100.0);
            if pct_f > 0.2 {
                let sweep = pct_f * 3.6;
                let fill = with_alpha(c.ring_color(pct_f.round() as u8), eff_opacity);
                dl.push(Command::Ring {
                    cx,
                    cy,
                    r: radius,
                    width: stroke_w,
                    start: -90.0,
                    sweep,
                    color: fill,
                    round_cap,
                });
            }
        }
    }
}

/// Draw a context ring (either known percentage arc or dashed gray "unknown" ring).
#[allow(clippy::too_many_arguments)]
pub fn draw_context_ring(
    dl: &mut DisplayList,
    theme: &Theme,
    cx: f32,
    cy: f32,
    radius: f32,
    stroke_w: f32,
    ring: ContextRing,
    opacity: f32,
    round_cap: bool,
) {
    let c = &theme.colors;
    match ring {
        ContextRing::Unknown => {
            // Dashed gray ring matching Durumlar.dc.html (`stroke="#3A454B" stroke-width="2" dash 3 3.8`).
            let segments = 12;
            let step = 360.0 / (segments as f32);
            let sweep = step * 0.44;
            let color = with_alpha(c.state_bilinmiyor, opacity);
            for i in 0..segments {
                let start = -90.0 + (i as f32) * step;
                dl.push(Command::Ring {
                    cx,
                    cy,
                    r: radius,
                    width: 2.0,
                    start,
                    sweep,
                    color,
                    round_cap: false,
                });
            }
        }
        ContextRing::Known {
            remaining_pct,
            stale,
        } => {
            let eff_opacity = if stale { opacity * 0.6 } else { opacity };
            let track = with_alpha(c.line_iz, eff_opacity);
            dl.push(Command::Ring {
                cx,
                cy,
                r: radius,
                width: stroke_w,
                start: -90.0,
                sweep: 360.0,
                color: track,
                round_cap: false,
            });
            if remaining_pct > 0 {
                let sweep = (remaining_pct.min(100) as f32) * 3.6;
                let fill = with_alpha(c.ring_color(remaining_pct), eff_opacity);
                dl.push(Command::Ring {
                    cx,
                    cy,
                    r: radius,
                    width: stroke_w,
                    start: -90.0,
                    sweep,
                    color: fill,
                    round_cap,
                });
            }
        }
    }
}

/// Clock icon rendered from embedded `crates/ade-ui/assets/icons/clock.svg` (`include_str!`).
pub fn draw_clock_icon(dl: &mut DisplayList, x: f32, y: f32, size: f32, color: Rgba) {
    crate::icons::draw_embedded_svg(dl, crate::icons::CLOCK_SVG, x, y, size, color);
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ChevronDir {
    Down,
    Up,
    Right,
}

/// Chevron icon backed by SVG assets (`chevron-right` via `ade-core` `Command::Icon`,
/// `chevron-down` and `chevron-up` via `include_str!` from `crates/ade-ui/assets/icons/`).
pub fn draw_chevron(dl: &mut DisplayList, x: f32, y: f32, size: f32, dir: ChevronDir, color: Rgba) {
    match dir {
        ChevronDir::Down => {
            crate::icons::draw_embedded_svg(dl, crate::icons::CHEVRON_DOWN_SVG, x, y, size, color);
        }
        ChevronDir::Up => {
            crate::icons::draw_embedded_svg(dl, crate::icons::CHEVRON_UP_SVG, x, y, size, color);
        }
        ChevronDir::Right => {
            draw_icon(dl, "chevron-right", x, y, size, Some(color));
        }
    }
}

/// Soft L-shaped rounded branch connector matching `Main.dc.html:95` & `Devir.dc.html:52-53`.
pub fn draw_branch_connector(
    dl: &mut DisplayList,
    x: f32,
    top_y: f32,
    mid_y: f32,
    end_x: f32,
    continue_down_to: Option<f32>,
    color: Rgba,
) {
    let sw = 1.5;
    let r = 9.0_f32
        .min((mid_y - top_y).max(0.0))
        .min((end_x - x).max(0.0));
    // Vertical segment down to corner start
    dl.push(Command::Line {
        x1: x,
        y1: top_y,
        x2: x,
        y2: mid_y - r,
        width: sw,
        color,
    });
    // Rounded bottom-left quarter arc: center at (x + r, mid_y - r), from 180 deg counter-clockwise to 90 deg.
    // Since positive sweep moves clockwise on the image surface, start = 90 deg, sweep = 90 deg traces bottom -> left!
    dl.push(Command::Ring {
        cx: x + r,
        cy: mid_y - r,
        r,
        width: sw,
        start: 90.0,
        sweep: 90.0,
        color,
        round_cap: true,
    });
    // Horizontal segment out to child ring
    dl.push(Command::Line {
        x1: x + r,
        y1: mid_y,
        x2: end_x,
        y2: mid_y,
        width: sw,
        color,
    });
    // Optional vertical continuation for sibling child rows
    if let Some(bottom_y) = continue_down_to {
        dl.push(Command::Line {
            x1: x,
            y1: mid_y - r,
            x2: x,
            y2: bottom_y,
            width: sw,
            color,
        });
    }
}

/// Draw single-line text optically vertically centered inside `[top, top + height]`.
/// When `max_width` is `Some`, truncates using `measure_text` with `…` and passes `max_width` to `Command::Text`.
#[allow(clippy::too_many_arguments)]
pub fn draw_text_centered(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    text: &str,
    x: f32,
    top: f32,
    height: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
    color: Rgba,
    align: TextAlign,
    max_width: Option<f32>,
) {
    let baseline = baseline_centered(painter, top, height, size, font, weight);
    let final_text = match max_width {
        Some(mw) => truncate_ellipsis(painter, text, mw, size, font, weight),
        None => text.to_string(),
    };
    dl.push(Command::Text {
        x,
        y: baseline,
        text: final_text,
        color,
        size,
        font,
        weight,
        align,
        max_width: max_width.map(|mw| mw + 2.0),
        ellipsis: max_width.is_some(),
    });
}

#[allow(clippy::too_many_arguments)]
pub fn draw_text_baseline(
    dl: &mut DisplayList,
    text: impl Into<String>,
    x: f32,
    baseline_y: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
    color: Rgba,
    align: TextAlign,
    max_width: Option<f32>,
) {
    dl.push(Command::Text {
        x,
        y: baseline_y,
        text: text.into(),
        color,
        size,
        font,
        weight,
        align,
        max_width,
        ellipsis: max_width.is_some(),
    });
}
