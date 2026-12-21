//! Miny brand mark renderer and pure-Rust app icon rasterizer.
//!
//! Single source of truth: `assets/logo/miny-mark.svg` (Phase 6.3 "İkiz Kemer" humanist `m`)
//! embedded via `include_str!`. Zero external dependencies; renders both into
//! `ade_core::DisplayList` (sidebar/welcome) and into straight-RGBA buffers for
//! `winit::window::Icon::from_rgba` and PNG/ICO asset generation, with dedicated optical
//! weight/spacing tuning for 16 px and 24 px icons.

use ade_core::{Command, DisplayList, Rect, Rgba};

use crate::theme::uniform_radii;

/// Embedded official Miny brand mark SVG (`assets/logo/miny-mark.svg`).
pub const MINY_MARK_SVG: &str = include_str!("../../../assets/logo/miny-mark.svg");

#[derive(Debug, Clone, Copy)]
enum MarkPrimitive {
    Line {
        x1: f32,
        y1: f32,
        x2: f32,
        y2: f32,
        stroke_width: f32,
        is_accent: bool,
    },
    Arc {
        cx: f32,
        cy: f32,
        r: f32,
        start_deg: f32,
        sweep_deg: f32,
        stroke_width: f32,
        is_accent: bool,
    },
}

/// Optical weight/spacing tuning for small display sizes (16 px and 24 px).
#[derive(Debug, Clone, Copy)]
struct OpticalTuning {
    tile_pad_ratio: f32,
    stroke_scale: f32,
    accent_arc_trim_deg: f32,
    border_width: f32,
}

fn icon_tile_optical_tuning(size: f32) -> OpticalTuning {
    if size <= 18.0 {
        OpticalTuning {
            tile_pad_ratio: 0.085,
            stroke_scale: 1.18,
            accent_arc_trim_deg: 12.0,
            border_width: 0.65,
        }
    } else if size <= 26.0 {
        OpticalTuning {
            tile_pad_ratio: 0.105,
            stroke_scale: 1.10,
            accent_arc_trim_deg: 4.0,
            border_width: 0.9,
        }
    } else {
        OpticalTuning {
            tile_pad_ratio: 0.13,
            stroke_scale: 1.0,
            accent_arc_trim_deg: 0.0,
            border_width: (size / 48.0).clamp(1.0, 4.0),
        }
    }
}

fn mark_optical_tuning(size: f32) -> (f32, f32) {
    if size <= 18.0 {
        (1.14, 9.0)
    } else if size <= 24.0 {
        (1.06, 2.5)
    } else {
        (1.0, 0.0)
    }
}

fn parse_mark_primitives(svg: &str) -> Vec<MarkPrimitive> {
    let mut out = Vec::with_capacity(8);
    let mut rest = svg;
    while let Some(start) = rest.find("<path ") {
        rest = &rest[start + 6..];
        let Some(end) = rest.find('>') else {
            break;
        };
        let attrs = &rest[..end];
        if let Some(d) = attr_str(attrs, "d") {
            let stroke_width = attr_f32(attrs, "stroke-width").unwrap_or(8.0);
            let is_accent = attr_str(attrs, "stroke")
                .is_some_and(|s| s.eq_ignore_ascii_case("#79BDB1"));
            parse_path_d(d, stroke_width, is_accent, &mut out);
        }
        rest = &rest[end + 1..];
    }
    out
}

fn parse_path_d(d: &str, stroke_width: f32, is_accent: bool, out: &mut Vec<MarkPrimitive>) {
    let bytes = d.as_bytes();
    let mut i = 0;
    let mut cmd = b'M';
    let (mut cx, mut cy) = (0.0_f32, 0.0_f32);

    while i < bytes.len() {
        skip_sep(bytes, &mut i);
        if i >= bytes.len() {
            break;
        }
        if bytes[i].is_ascii_alphabetic() {
            cmd = bytes[i];
            i += 1;
        }
        let rel = cmd.is_ascii_lowercase();
        match cmd.to_ascii_uppercase() {
            b'M' => {
                let (Some(nx), Some(ny)) = (next_num(bytes, &mut i), next_num(bytes, &mut i))
                else {
                    break;
                };
                cx = if rel { cx + nx } else { nx };
                cy = if rel { cy + ny } else { ny };
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                let (Some(nx), Some(ny)) = (next_num(bytes, &mut i), next_num(bytes, &mut i))
                else {
                    break;
                };
                let tx = if rel { cx + nx } else { nx };
                let ty = if rel { cy + ny } else { ny };
                out.push(MarkPrimitive::Line {
                    x1: cx,
                    y1: cy,
                    x2: tx,
                    y2: ty,
                    stroke_width,
                    is_accent,
                });
                cx = tx;
                cy = ty;
            }
            b'H' => {
                let Some(nx) = next_num(bytes, &mut i) else {
                    break;
                };
                let tx = if rel { cx + nx } else { nx };
                out.push(MarkPrimitive::Line {
                    x1: cx,
                    y1: cy,
                    x2: tx,
                    y2: cy,
                    stroke_width,
                    is_accent,
                });
                cx = tx;
            }
            b'V' => {
                let Some(ny) = next_num(bytes, &mut i) else {
                    break;
                };
                let ty = if rel { cy + ny } else { ny };
                out.push(MarkPrimitive::Line {
                    x1: cx,
                    y1: cy,
                    x2: cx,
                    y2: ty,
                    stroke_width,
                    is_accent,
                });
                cy = ty;
            }
            b'A' => {
                let (
                    Some(rx),
                    Some(ry),
                    Some(_rot),
                    Some(large_arc),
                    Some(sweep),
                    Some(nx),
                    Some(ny),
                ) = (
                    next_num(bytes, &mut i),
                    next_num(bytes, &mut i),
                    next_num(bytes, &mut i),
                    next_num(bytes, &mut i),
                    next_num(bytes, &mut i),
                    next_num(bytes, &mut i),
                    next_num(bytes, &mut i),
                )
                else {
                    break;
                };
                let tx = if rel { cx + nx } else { nx };
                let ty = if rel { cy + ny } else { ny };
                let r = rx.abs().max(ry.abs());
                if let Some((acx, acy, ar, start_deg, sweep_deg)) =
                    circular_arc_endpoint_to_center(
                        cx,
                        cy,
                        tx,
                        ty,
                        r,
                        large_arc > 0.5,
                        sweep > 0.5,
                    )
                {
                    out.push(MarkPrimitive::Arc {
                        cx: acx,
                        cy: acy,
                        r: ar,
                        start_deg,
                        sweep_deg,
                        stroke_width,
                        is_accent,
                    });
                }
                cx = tx;
                cy = ty;
            }
            _ => break,
        }
    }
}

/// W3C SVG 1.1 F.6.5 endpoint-to-center conversion for circular arcs (`rx == ry`).
fn circular_arc_endpoint_to_center(
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    radius: f32,
    large_arc: bool,
    sweep: bool,
) -> Option<(f32, f32, f32, f32, f32)> {
    if radius <= 0.0 || ((x1 - x2).abs() < 1e-6 && (y1 - y2).abs() < 1e-6) {
        return None;
    }
    let dx2 = (x1 - x2) * 0.5;
    let dy2 = (y1 - y2) * 0.5;
    let d2 = dx2 * dx2 + dy2 * dy2;
    let r = radius.max(d2.sqrt());
    let r2 = r * r;
    let mut coef = ((r2 - d2).max(0.0) / d2).sqrt();
    if large_arc == sweep {
        coef = -coef;
    }
    let cx = coef * dy2 + (x1 + x2) * 0.5;
    let cy = -coef * dx2 + (y1 + y2) * 0.5;
    let start_deg = (y1 - cy).atan2(x1 - cx).to_degrees();
    let end_deg = (y2 - cy).atan2(x2 - cx).to_degrees();
    let mut sweep_deg = (end_deg - start_deg).rem_euclid(360.0);
    if !sweep && sweep_deg > 0.0 {
        sweep_deg -= 360.0;
    } else if sweep && sweep_deg <= 0.0 {
        sweep_deg += 360.0;
    }
    Some((cx, cy, r, start_deg, sweep_deg))
}

fn attr_str<'a>(attrs: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!("{key}=\"");
    let idx = attrs.find(&needle)? + needle.len();
    let end = attrs[idx..].find('"')?;
    Some(&attrs[idx..idx + end])
}

fn attr_f32(attrs: &str, key: &str) -> Option<f32> {
    attr_str(attrs, key)?.parse::<f32>().ok()
}

fn skip_sep(bytes: &[u8], i: &mut usize) {
    while *i < bytes.len() && (bytes[*i].is_ascii_whitespace() || bytes[*i] == b',') {
        *i += 1;
    }
}

fn next_num(bytes: &[u8], i: &mut usize) -> Option<f32> {
    skip_sep(bytes, i);
    let start = *i;
    if *i < bytes.len() && (bytes[*i] == b'-' || bytes[*i] == b'+') {
        *i += 1;
    }
    while *i < bytes.len() && bytes[*i].is_ascii_digit() {
        *i += 1;
    }
    if *i < bytes.len() && bytes[*i] == b'.' {
        *i += 1;
        while *i < bytes.len() && bytes[*i].is_ascii_digit() {
            *i += 1;
        }
    }
    if *i == start {
        return None;
    }
    std::str::from_utf8(&bytes[start..*i]).ok()?.parse().ok()
}

/// Draw the Miny brand mark into `dl` at logical `(x, y)` with square `size`.
pub fn draw_miny_mark(
    dl: &mut DisplayList,
    x: f32,
    y: f32,
    size: f32,
    primary: Rgba,
    accent: Rgba,
) {
    let (stroke_scale, trim_deg) = mark_optical_tuning(size);
    draw_miny_mark_with_tuning(dl, x, y, size, primary, accent, stroke_scale, trim_deg);
}

#[allow(clippy::too_many_arguments)]
fn draw_miny_mark_with_tuning(
    dl: &mut DisplayList,
    x: f32,
    y: f32,
    size: f32,
    primary: Rgba,
    accent: Rgba,
    stroke_scale: f32,
    accent_arc_trim_deg: f32,
) {
    let s = size / 64.0;
    let primitives = parse_mark_primitives(MINY_MARK_SVG);
    for prim in primitives {
        match prim {
            MarkPrimitive::Line {
                x1,
                y1,
                x2,
                y2,
                stroke_width,
                is_accent,
            } => {
                dl.push(Command::Line {
                    x1: x + x1 * s,
                    y1: y + y1 * s,
                    x2: x + x2 * s,
                    y2: y + y2 * s,
                    width: stroke_width * stroke_scale * s,
                    color: if is_accent { accent } else { primary },
                });
            }
            MarkPrimitive::Arc {
                cx,
                cy,
                r,
                start_deg,
                sweep_deg,
                stroke_width,
                is_accent,
            } => {
                let (sd, sw) = if is_accent && accent_arc_trim_deg > 0.0 && sweep_deg > 0.0 {
                    (
                        start_deg + accent_arc_trim_deg,
                        (sweep_deg - accent_arc_trim_deg).max(15.0),
                    )
                } else {
                    (start_deg, sweep_deg)
                };
                dl.push(Command::Ring {
                    cx: x + cx * s,
                    cy: y + cy * s,
                    r: r * s,
                    width: stroke_width * stroke_scale * s,
                    start: sd,
                    sweep: sw,
                    color: if is_accent { accent } else { primary },
                    round_cap: true,
                });
            }
        }
    }
}

/// Draw the Miny app icon tile (dark slate rounded square + centered Miny brand mark) into `dl`.
pub fn draw_miny_app_icon_tile(dl: &mut DisplayList, x: f32, y: f32, size: f32) {
    let bg = Rgba::rgb(0x14, 0x1A, 0x1E);
    let border = Rgba::rgb(0x26, 0x30, 0x36);
    let primary = Rgba::rgb(0xCF, 0xD6, 0xD8);
    let accent = Rgba::rgb(0x79, 0xBD, 0xB1);
    let tuning = icon_tile_optical_tuning(size);
    let radius = size * 0.22;
    dl.push(Command::Rect {
        rect: Rect::new(x, y, size, size),
        color: bg,
        radii: uniform_radii(radius),
        stroke: Some(ade_core::StrokeStyle {
            color: border,
            width: tuning.border_width,
        }),
        shadow: None,
    });
    let pad = size * tuning.tile_pad_ratio;
    draw_miny_mark_with_tuning(
        dl,
        x + pad,
        y + pad,
        size - pad * 2.0,
        primary,
        accent,
        tuning.stroke_scale,
        tuning.accent_arc_trim_deg,
    );
}

/// Render a crisp 4×4 supersampled straight-RGBA buffer (`size × size × 4` bytes) of the Miny
/// application icon for `winit::window::Icon::from_rgba` (zero external dependencies).
pub fn render_app_icon_rgba(size: u32) -> Vec<u8> {
    render_app_icon_rgba_supersampled(size, 4)
}

/// Render a high-quality `subs × subs` supersampled straight-RGBA buffer (`size × size × 4` bytes)
/// of the Miny application icon using exact capsule + circular-arc signed distance fields.
pub fn render_app_icon_rgba_supersampled(size: u32, subs: u32) -> Vec<u8> {
    let sz = size.max(1);
    let subs = subs.clamp(1, 16);
    let fsz = sz as f32;
    let mut out = vec![0u8; (sz as usize) * (sz as usize) * 4];
    let primitives = parse_mark_primitives(MINY_MARK_SVG);
    let tuning = icon_tile_optical_tuning(fsz);

    let bg = [0x14 as f32, 0x1A as f32, 0x1E as f32];
    let border = [0x26 as f32, 0x30 as f32, 0x36 as f32];
    let primary = [0xCF as f32, 0xD6 as f32, 0xD8 as f32];
    let accent = [0x79 as f32, 0xBD as f32, 0xB1 as f32];

    let tile_r = fsz * 0.22;
    let pad = fsz * tuning.tile_pad_ratio;
    let mark_scale = (fsz - pad * 2.0) / 64.0;
    let half_tile = fsz * 0.5;

    let inv_subs = 1.0 / (subs as f32);
    let inv_total = 1.0 / ((subs * subs) as f32);

    for py in 0..sz {
        for px in 0..sz {
            let mut acc_r = 0.0_f32;
            let mut acc_g = 0.0_f32;
            let mut acc_b = 0.0_f32;
            let mut acc_a = 0.0_f32;

            for sy in 0..subs {
                for sx in 0..subs {
                    let fx = (px as f32) + ((sx as f32) + 0.5) * inv_subs;
                    let fy = (py as f32) + ((sy as f32) + 0.5) * inv_subs;
                    let tile_sd =
                        sd_rounded_rect(fx - half_tile, fy - half_tile, half_tile, half_tile, tile_r);
                    if tile_sd > 0.0 {
                        continue;
                    }
                    let mut col = if tile_sd >= -tuning.border_width {
                        border
                    } else {
                        bg
                    };

                    // Map sample into 64×64 SVG mark space.
                    let mx = (fx - pad) / mark_scale;
                    let my = (fy - pad) / mark_scale;
                    let mut best_dist = 0.0_f32;
                    let mut hit_accent = None;

                    for &prim in &primitives {
                        let (dist, is_accent) = match prim {
                            MarkPrimitive::Line {
                                x1,
                                y1,
                                x2,
                                y2,
                                stroke_width,
                                is_accent,
                            } => {
                                let hw = stroke_width * tuning.stroke_scale * 0.5;
                                (dist_to_segment(mx, my, x1, y1, x2, y2) - hw, is_accent)
                            }
                            MarkPrimitive::Arc {
                                cx,
                                cy,
                                r,
                                start_deg,
                                sweep_deg,
                                stroke_width,
                                is_accent,
                            } => {
                                let hw = stroke_width * tuning.stroke_scale * 0.5;
                                let (sd, sw) = if is_accent
                                    && tuning.accent_arc_trim_deg > 0.0
                                    && sweep_deg > 0.0
                                {
                                    (
                                        start_deg + tuning.accent_arc_trim_deg,
                                        (sweep_deg - tuning.accent_arc_trim_deg).max(15.0),
                                    )
                                } else {
                                    (start_deg, sweep_deg)
                                };
                                (dist_to_arc(mx, my, cx, cy, r, sd, sw) - hw, is_accent)
                            }
                        };
                        if dist <= 0.0 && (hit_accent.is_none() || dist < best_dist) {
                            best_dist = dist;
                            hit_accent = Some(is_accent);
                        }
                    }

                    if let Some(is_accent) = hit_accent {
                        col = if is_accent { accent } else { primary };
                    }
                    acc_r += col[0];
                    acc_g += col[1];
                    acc_b += col[2];
                    acc_a += 1.0;
                }
            }

            let idx = ((py as usize) * (sz as usize) + (px as usize)) * 4;
            if acc_a > 0.0 {
                out[idx] = (acc_r / acc_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 1] = (acc_g / acc_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 2] = (acc_b / acc_a).round().clamp(0.0, 255.0) as u8;
                out[idx + 3] = ((acc_a * inv_total) * 255.0).round().clamp(0.0, 255.0) as u8;
            }
        }
    }
    out
}

#[inline]
fn sd_rounded_rect(px: f32, py: f32, half_w: f32, half_h: f32, r: f32) -> f32 {
    let rr = r.min(half_w).min(half_h);
    let qx = px.abs() - (half_w - rr);
    let qy = py.abs() - (half_h - rr);
    let ox = qx.max(0.0);
    let oy = qy.max(0.0);
    (ox * ox + oy * oy).sqrt() + qx.max(qy).min(0.0) - rr
}

#[inline]
fn dist_to_segment(px: f32, py: f32, x1: f32, y1: f32, x2: f32, y2: f32) -> f32 {
    let dx = x2 - x1;
    let dy = y2 - y1;
    let len2 = dx * dx + dy * dy;
    if len2 <= 1e-8 {
        return (px - x1).hypot(py - y1);
    }
    let t = (((px - x1) * dx + (py - y1) * dy) / len2).clamp(0.0, 1.0);
    let cx = x1 + t * dx;
    let cy = y1 + t * dy;
    (px - cx).hypot(py - cy)
}

#[inline]
fn dist_to_arc(
    px: f32,
    py: f32,
    cx: f32,
    cy: f32,
    r: f32,
    start_deg: f32,
    sweep_deg: f32,
) -> f32 {
    let vx = px - cx;
    let vy = py - cy;
    let ang = vy.atan2(vx).to_degrees();
    let on_arc = if sweep_deg >= 0.0 {
        (ang - start_deg).rem_euclid(360.0) <= sweep_deg
    } else {
        (start_deg - ang).rem_euclid(360.0) <= -sweep_deg
    };
    if on_arc {
        return (vx.hypot(vy) - r).abs();
    }
    let s_rad = start_deg.to_radians();
    let e_rad = (start_deg + sweep_deg).to_radians();
    let sx = cx + r * s_rad.cos();
    let sy = cy + r * s_rad.sin();
    let ex = cx + r * e_rad.cos();
    let ey = cy + r * e_rad.sin();
    (px - sx).hypot(py - sy).min((px - ex).hypot(py - ey))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn embedded_miny_mark_parses_twin_arches_and_renders_nonempty_rgba_icon() {
        let prims = parse_mark_primitives(MINY_MARK_SVG);
        assert_eq!(prims.len(), 5, "expected 3 stems + 2 arches in twin-arch mark");
        let accent_count = prims
            .iter()
            .filter(|p| matches!(p, MarkPrimitive::Line { is_accent: true, .. } | MarkPrimitive::Arc { is_accent: true, .. }))
            .count();
        assert_eq!(accent_count, 2, "expected mint right wing (1 arc + 1 stem)");

        let rgba = render_app_icon_rgba(32);
        assert_eq!(rgba.len(), 32 * 32 * 4);
        // Right mint stem center in 32px tile: pad = 4.16, scale = 0.37, x = 4.16 + 52*0.37 = 23.4, y = 4.16 + 38*0.37 = 18.2
        let mint_idx = (18 * 32 + 23) * 4;
        assert_eq!(rgba[mint_idx + 3], 255);
        assert!(
            rgba[mint_idx + 1] > rgba[mint_idx],
            "expected mint right wing stem at (23, 18), got {:?}",
            &rgba[mint_idx..mint_idx + 4]
        );
        // Left neutral stem center: x = 4.16 + 12*0.37 = 8.6 -> px 9, y = 18
        let left_idx = (18 * 32 + 9) * 4;
        assert_eq!(rgba[left_idx + 3], 255);
        assert!(
            rgba[left_idx] > 180 && rgba[left_idx + 1] > 180,
            "expected neutral light-grey left stem at (9, 18), got {:?}",
            &rgba[left_idx..left_idx + 4]
        );
        // Corner pixel (0, 0) outside rounded tile must be transparent.
        assert_eq!(rgba[3], 0);
    }

    #[test]
    fn optical_tuning_activates_for_small_icons() {
        let t16 = icon_tile_optical_tuning(16.0);
        let t24 = icon_tile_optical_tuning(24.0);
        let t64 = icon_tile_optical_tuning(64.0);
        assert!(t16.stroke_scale > t24.stroke_scale);
        assert!(t24.stroke_scale > t64.stroke_scale);
        assert!(t16.tile_pad_ratio < t24.tile_pad_ratio);
        assert!(t24.tile_pad_ratio < t64.tile_pad_ratio);
        assert!(t16.accent_arc_trim_deg > t24.accent_arc_trim_deg);

        // 16px and 24px icons must still have clear mint pixels and transparent corners.
        for sz in [16u32, 24u32] {
            let rgba = render_app_icon_rgba(sz);
            assert_eq!(rgba.len(), (sz * sz * 4) as usize);
            assert_eq!(rgba[3], 0);
            let mint_pixels = rgba
                .as_chunks::<4>()
                .0
                .iter()
                .filter(|px| px[3] > 200 && px[1] > px[0] + 25 && px[2] > px[0] + 15)
                .count();
            assert!(mint_pixels >= 4, "expected clear mint wing at {sz}px, got {mint_pixels}");
        }
    }
}
