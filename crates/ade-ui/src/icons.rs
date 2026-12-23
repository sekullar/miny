//! Embedded SVG icons owned by `ade-ui` (`crates/ade-ui/assets/icons/`).
//!
//! `ade-core`'s `Command::Icon` only loads icons from `<project_root>/assets/icons/`,
//! which is read-only for `ade-ui`. To keep the SVG files as the single source of truth
//! (zero hardcoded vector geometry in Rust) while rendering crisply through `ade-core`,
//! these icons are embedded with `include_str!` and translated directly from their SVG
//! `<circle>` and `<path>` elements into `ade_core::Command` primitives.

use ade_core::{Command, DisplayList, Rgba};

pub const CLOCK_SVG: &str = include_str!("../assets/icons/clock.svg");
pub const CHEVRON_DOWN_SVG: &str = include_str!("../assets/icons/chevron-down.svg");
pub const CHEVRON_UP_SVG: &str = include_str!("../assets/icons/chevron-up.svg");
pub const TERMINAL_SVG: &str = include_str!("../assets/icons/terminal.svg");
pub const PHONE_SVG: &str = include_str!("../assets/icons/phone.svg");
pub const CHECK_SVG: &str = include_str!("../assets/icons/check.svg");

/// Render an embedded stroke-based SVG icon into `dl` at logical `(x, y)` with square `size`.
pub fn draw_embedded_svg(dl: &mut DisplayList, svg: &str, x: f32, y: f32, size: f32, color: Rgba) {
    if !x.is_finite() || !y.is_finite() || !size.is_finite() || size <= 0.0 {
        return;
    }
    let root_tag = svg
        .find("<svg")
        .and_then(|start| svg[start..].find('>').map(|end| &svg[start..start + end]))
        .unwrap_or(svg);
    let (vb_x, vb_y, vb_w, vb_h) = parse_viewbox(root_tag).unwrap_or((0.0, 0.0, 16.0, 16.0));
    let scale = size / vb_w.max(vb_h).max(1.0);
    let root_stroke_w = parse_attr_f32(root_tag, "stroke-width").unwrap_or(1.5);
    let round_cap = parse_attr(root_tag, "stroke-linecap") == Some("round");

    let mut remaining = svg;
    while let Some(start) = remaining.find('<') {
        remaining = &remaining[start + 1..];
        let Some(end) = remaining.find('>') else {
            break;
        };
        let elem = &remaining[..end];
        let tag = elem.split_whitespace().next().unwrap_or("");
        let sw = parse_attr_f32(elem, "stroke-width").unwrap_or(root_stroke_w) * scale;
        match tag {
            "circle" => {
                if let (Some(cx), Some(cy), Some(r)) = (
                    parse_attr_f32(elem, "cx"),
                    parse_attr_f32(elem, "cy"),
                    parse_attr_f32(elem, "r"),
                ) {
                    dl.push(Command::Ring {
                        cx: x + (cx - vb_x) * scale,
                        cy: y + (cy - vb_y) * scale,
                        r: r * scale,
                        width: sw,
                        start: 0.0,
                        sweep: 360.0,
                        color,
                        round_cap,
                    });
                }
            }
            "path" => {
                if let Some(d) = parse_attr(elem, "d") {
                    emit_path_segments(dl, d, x, y, vb_x, vb_y, scale, sw, color);
                }
            }
            _ => {}
        }
        remaining = &remaining[end + 1..];
    }
}

fn parse_attr<'a>(element: &'a str, key: &str) -> Option<&'a str> {
    let needle = format!(" {key}=\"");
    let start = element.find(&needle)? + needle.len();
    let end = element[start..].find('"')?;
    Some(&element[start..start + end])
}

fn parse_attr_f32(element: &str, key: &str) -> Option<f32> {
    parse_attr(element, key)?.parse::<f32>().ok()
}

fn parse_viewbox(root: &str) -> Option<(f32, f32, f32, f32)> {
    let vb = parse_attr(root, "viewBox")?;
    let mut parts = vb.split_whitespace().filter_map(|s| s.parse::<f32>().ok());
    Some((parts.next()?, parts.next()?, parts.next()?, parts.next()?))
}

#[allow(clippy::too_many_arguments)]
fn emit_path_segments(
    dl: &mut DisplayList,
    d: &str,
    ox: f32,
    oy: f32,
    vb_x: f32,
    vb_y: f32,
    scale: f32,
    width: f32,
    color: Rgba,
) {
    let bytes = d.as_bytes();
    let mut i = 0;
    let mut cmd = b'M';
    let (mut cx, mut cy) = (0.0_f32, 0.0_f32);
    let (mut sx, mut sy) = (0.0_f32, 0.0_f32);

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
        let upper = cmd.to_ascii_uppercase();
        match upper {
            b'M' => {
                let (Some(nx), Some(ny)) = (next_num(bytes, &mut i), next_num(bytes, &mut i))
                else {
                    break;
                };
                cx = if rel { cx + nx } else { nx };
                cy = if rel { cy + ny } else { ny };
                sx = cx;
                sy = cy;
                // Subsequent coordinate pairs after M/m are implicit L/l commands per SVG spec.
                cmd = if rel { b'l' } else { b'L' };
            }
            b'L' => {
                let (Some(nx), Some(ny)) = (next_num(bytes, &mut i), next_num(bytes, &mut i))
                else {
                    break;
                };
                let tx = if rel { cx + nx } else { nx };
                let ty = if rel { cy + ny } else { ny };
                push_scaled_line(dl, cx, cy, tx, ty, ox, oy, vb_x, vb_y, scale, width, color);
                cx = tx;
                cy = ty;
            }
            b'H' => {
                let Some(nx) = next_num(bytes, &mut i) else {
                    break;
                };
                let tx = if rel { cx + nx } else { nx };
                push_scaled_line(dl, cx, cy, tx, cy, ox, oy, vb_x, vb_y, scale, width, color);
                cx = tx;
            }
            b'V' => {
                let Some(ny) = next_num(bytes, &mut i) else {
                    break;
                };
                let ty = if rel { cy + ny } else { ny };
                push_scaled_line(dl, cx, cy, cx, ty, ox, oy, vb_x, vb_y, scale, width, color);
                cy = ty;
            }
            b'Z' => {
                push_scaled_line(dl, cx, cy, sx, sy, ox, oy, vb_x, vb_y, scale, width, color);
                cx = sx;
                cy = sy;
            }
            _ => break,
        }
    }
}

#[allow(clippy::too_many_arguments)]
fn push_scaled_line(
    dl: &mut DisplayList,
    x1: f32,
    y1: f32,
    x2: f32,
    y2: f32,
    ox: f32,
    oy: f32,
    vb_x: f32,
    vb_y: f32,
    scale: f32,
    width: f32,
    color: Rgba,
) {
    dl.push(Command::Line {
        x1: ox + (x1 - vb_x) * scale,
        y1: oy + (y1 - vb_y) * scale,
        x2: ox + (x2 - vb_x) * scale,
        y2: oy + (y2 - vb_y) * scale,
        width,
        color,
    });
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
