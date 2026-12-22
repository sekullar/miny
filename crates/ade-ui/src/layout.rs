use ade_core::{CpuPainter, FontFamily, Rect, Weight};

use crate::terminal::CODE_INPUT_HEIGHT;
use crate::theme::{
    MAIN_GAP, MAIN_PAD_BOTTOM, MAIN_PAD_TOP, MAIN_PAD_X, QUOTA_STRIP_H, SESSION_HEADER_H,
    SIDEBAR_W, TAB_BAR_H, TERMINAL_CELL_WIDTH, TERMINAL_LINE_HEIGHT,
};

/// Horizontal inner padding inside `WindowLayout::content` for Code `Command::TermGrid` cells.
pub const TERMINAL_PAD_X: f32 = 10.0;

/// Height of the exited/error session status + "Yeniden başlat" strip rendered below the terminal.
pub const EXIT_BAR_HEIGHT: f32 = 44.0;

/// Standard frameless window control button geometry inside the right end of `tab_bar`.
pub const WINDOW_BTN_W: f32 = 36.0;
pub const WINDOW_BTN_H: f32 = 30.0;
pub const WINDOW_BTN_GAP: f32 = 2.0;

/// Public hit-test and drawing rectangles for the frameless window controls (`–`, `▢`, `✕`)
/// inside the top tab bar.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowButtonRects {
    pub minimize: Rect,
    pub maximize: Rect,
    pub close: Rect,
    /// Bounding box spanning all three window buttons (`minimize..close`).
    pub group: Rect,
    /// Full tab-bar area to the left of the window buttons (fallback drag strip).
    pub drag_default: Rect,
}

/// Compute exact logical rectangles for the frameless window buttons from `tab_bar`.
pub fn window_button_rects(tab_bar: Rect) -> WindowButtonRects {
    let group_w = WINDOW_BTN_W * 3.0 + WINDOW_BTN_GAP * 2.0;
    let start_x = tab_bar.x + tab_bar.w - group_w;
    let y = tab_bar.y + (tab_bar.h - WINDOW_BTN_H) * 0.5;
    let minimize = Rect::new(start_x, y, WINDOW_BTN_W, WINDOW_BTN_H);
    let maximize = Rect::new(
        start_x + WINDOW_BTN_W + WINDOW_BTN_GAP,
        y,
        WINDOW_BTN_W,
        WINDOW_BTN_H,
    );
    let close = Rect::new(
        start_x + (WINDOW_BTN_W + WINDOW_BTN_GAP) * 2.0,
        y,
        WINDOW_BTN_W,
        WINDOW_BTN_H,
    );
    let group = Rect::new(start_x, y, group_w, WINDOW_BTN_H);
    let drag_default = Rect::new(
        tab_bar.x,
        tab_bar.y,
        (start_x - tab_bar.x).max(0.0),
        tab_bar.h,
    );
    WindowButtonRects {
        minimize,
        maximize,
        close,
        group,
        drag_default,
    }
}

/// Outer and inter-region logical margins of the main window area.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct WindowMargins {
    pub top: f32,
    pub right: f32,
    pub bottom: f32,
    pub left: f32,
    pub gap: f32,
}

impl WindowMargins {
    pub const fn standard() -> Self {
        Self {
            top: MAIN_PAD_TOP,
            right: MAIN_PAD_X,
            bottom: MAIN_PAD_BOTTOM,
            left: MAIN_PAD_X,
            gap: MAIN_GAP,
        }
    }
}

/// Computed logical regions for the main window (`sidebar`, `tab_bar`, `session_header`,
/// optional `banner`, `content` / terminal area, optional `exit_bar`, `input_box`,
/// `quota_strip`, `window_buttons`, `dpi`, and margins).
#[derive(Debug, Clone, Copy)]
pub struct WindowLayout {
    pub width: f32,
    pub height: f32,
    pub dpi: f32,
    pub margins: WindowMargins,
    pub sidebar: Rect,
    pub main_area: Rect,
    pub tab_bar: Rect,
    pub window_buttons: WindowButtonRects,
    pub session_header: Rect,
    pub banner: Option<Rect>,
    pub content: Rect,
    pub exit_bar: Option<Rect>,
    pub input_box: Rect,
    pub quota_strip: Rect,
}

impl WindowLayout {
    /// Compute all logical window regions for `(width, height)`.
    ///
    /// Pass `input_height = 0.0` when the external terminal (ConPTY) owns its own input line
    /// and should extend all the way down to `quota_strip` without a separate `input_box`.
    pub fn compute(width: f32, height: f32, input_height: f32, banner_height: Option<f32>) -> Self {
        Self::compute_with_exit_bar(width, height, input_height, banner_height, None)
    }

    /// Compute all logical window regions including an optional process-exit / restart bar
    /// (`EXIT_BAR_HEIGHT`) placed directly below `content`.
    pub fn compute_with_exit_bar(
        width: f32,
        height: f32,
        input_height: f32,
        banner_height: Option<f32>,
        exit_bar_height: Option<f32>,
    ) -> Self {
        let margins = WindowMargins::standard();
        let sidebar = Rect::new(0.0, 0.0, SIDEBAR_W, height);
        let main_w = (width - SIDEBAR_W).max(0.0);
        let main_area = Rect::new(SIDEBAR_W, 0.0, main_w, height);

        let inner_x = SIDEBAR_W + margins.left;
        let inner_w = (main_w - margins.left - margins.right).max(0.0);

        let tab_bar = Rect::new(inner_x, margins.top, inner_w, TAB_BAR_H);
        let window_buttons = window_button_rects(tab_bar);
        let session_header = Rect::new(
            inner_x,
            tab_bar.y + tab_bar.h + margins.gap,
            inner_w,
            SESSION_HEADER_H,
        );

        let mut content_top = session_header.y + session_header.h + margins.gap;
        let banner = banner_height.filter(|bh| *bh > 0.0).map(|bh| {
            let r = Rect::new(inner_x, content_top, inner_w, bh);
            content_top = r.y + r.h + margins.gap;
            r
        });

        let quota_y = (height - margins.bottom - QUOTA_STRIP_H).max(content_top);
        let quota_strip = Rect::new(inner_x, quota_y, inner_w, QUOTA_STRIP_H);

        let (mut bottom_limit, input_box) = if input_height > 0.0 {
            let input_y = (quota_strip.y - margins.gap - input_height).max(content_top);
            let ib = Rect::new(inner_x, input_y, inner_w, input_height);
            (ib.y, ib)
        } else {
            let ib = Rect::new(inner_x, quota_strip.y, inner_w, 0.0);
            (quota_strip.y, ib)
        };

        let exit_bar = exit_bar_height.filter(|eh| *eh > 0.0).map(|eh| {
            let ey = (bottom_limit - margins.gap - eh).max(content_top);
            bottom_limit = ey;
            Rect::new(inner_x, ey, inner_w, eh)
        });

        let content_h = (bottom_limit - margins.gap - content_top).max(0.0);
        let content = Rect::new(inner_x, content_top, inner_w, content_h);

        Self {
            width,
            height,
            dpi: 1.0,
            margins,
            sidebar,
            main_area,
            tab_bar,
            window_buttons,
            session_header,
            banner,
            content,
            exit_bar,
            input_box,
            quota_strip,
        }
    }

    /// Attach the active display scale factor so modal centering snaps cleanly to physical pixels.
    pub fn with_dpi(mut self, dpi: f32) -> Self {
        self.dpi = if dpi.is_finite() && dpi > 0.0 {
            dpi
        } else {
            1.0
        };
        self
    }

    /// Compute a geometrically centered, DPI-snapped modal rectangle inside the full window.
    pub fn center_modal(&self, desired_w: f32, desired_h: f32, margin_x: f32, margin_y: f32) -> Rect {
        center_modal_rect(
            self.width,
            self.height,
            desired_w,
            desired_h,
            margin_x,
            margin_y,
            self.dpi,
        )
    }

    /// Public frameless window control rectangles (`minimize`, `maximize`, `close`).
    pub fn window_buttons(&self) -> WindowButtonRects {
        self.window_buttons
    }

    /// Return the DPI-snapped logical terminal region (`self.content`).
    pub fn terminal_rect(&self, dpi: f32) -> Rect {
        snap_rect_to_dpi_inner(self.content, dpi)
    }

    /// Return the inner `Command::TermGrid` bounding box (inset horizontally by `TERMINAL_PAD_X`).
    pub fn terminal_grid_rect(&self, dpi: f32) -> Rect {
        snap_rect_to_dpi_inner(terminal_grid_rect(self.content), dpi)
    }
}

/// Single-source pure geometric centering for all modal/dialog cards inside the full window
/// `(window_w, window_h)` with DPI-aware physical pixel snapping and guaranteed outer margins.
///
/// Whenever the card fits within `(margin_x, margin_y)`, its physical center lies within
/// `±0.5 px` of the physical window center at any scale factor (`1.0`, `1.25`, `1.5`, `2.0`).
pub fn center_modal_rect(
    window_w: f32,
    window_h: f32,
    desired_w: f32,
    desired_h: f32,
    margin_x: f32,
    margin_y: f32,
    dpi: f32,
) -> Rect {
    let scale = if dpi.is_finite() && dpi > 0.0 {
        dpi
    } else {
        1.0
    };
    let win_w = window_w.max(0.0);
    let win_h = window_h.max(0.0);
    let mx = margin_x.max(0.0).min(win_w * 0.25);
    let my = margin_y.max(0.0).min(win_h * 0.25);

    let max_w = (win_w - mx * 2.0).max(0.0);
    let max_h = (win_h - my * 2.0).max(0.0);
    let clamped_w = desired_w.max(0.0).min(max_w);
    let clamped_h = desired_h.max(0.0).min(max_h);

    let win_phys_w = (win_w * scale).round();
    let win_phys_h = (win_h * scale).round();
    let mx_phys = (mx * scale).round();
    let my_phys = (my * scale).round();
    let max_phys_w = (win_phys_w - mx_phys * 2.0).max(0.0);
    let max_phys_h = (win_phys_h - my_phys * 2.0).max(0.0);
    let phys_w = (clamped_w * scale).round().min(max_phys_w).max(0.0);
    let phys_h = (clamped_h * scale).round().min(max_phys_h).max(0.0);

    let phys_x = ((win_phys_w - phys_w) * 0.5)
        .round()
        .clamp(mx_phys, (win_phys_w - phys_w - mx_phys).max(mx_phys));
    let phys_y = ((win_phys_h - phys_h) * 0.5)
        .round()
        .clamp(my_phys, (win_phys_h - phys_h - my_phys).max(my_phys));

    Rect::new(
        phys_x / scale,
        phys_y / scale,
        phys_w / scale,
        phys_h / scale,
    )
}

pub(crate) fn snap_rect_to_dpi_inner(rect: Rect, dpi: f32) -> Rect {
    let scale = if dpi.is_finite() && dpi > 0.0 {
        dpi
    } else {
        1.0
    };
    let x = (rect.x * scale).round() / scale;
    let y = (rect.y * scale).round() / scale;
    let right = ((rect.x + rect.w) * scale).round() / scale;
    let bottom = ((rect.y + rect.h) * scale).round() / scale;
    Rect::new(x, y, (right - x).max(0.0), (bottom - y).max(0.0))
}

/// Snap a logical `Rect` so its four edges land cleanly on physical pixel boundaries for `dpi`.
#[deprecated(
    since = "0.2.0",
    note = "ade-ui snaps terminal rects internally; use WindowLayout::terminal_rect or terminal_rect"
)]
pub fn snap_rect_to_dpi(rect: Rect, dpi: f32) -> Rect {
    snap_rect_to_dpi_inner(rect, dpi)
}

/// Compute the logical terminal region for a main window of logical size `(w, h)` and `dpi`
/// in standard Code mode (with the 67px bottom Code input bar reserved, no RAM banner).
///
/// Coordinates are logical pixels (matching `ade_core::DisplayList` and `Command::TermGrid`),
/// snapped to physical pixel boundaries for `dpi`.
pub fn terminal_rect(w: f32, h: f32, dpi: f32) -> Rect {
    let layout = WindowLayout::compute(w, h, CODE_INPUT_HEIGHT, None);
    snap_rect_to_dpi_inner(layout.content, dpi)
}

/// Compute the full-height logical terminal region when the external PTY owns its own input line
/// (`input_height = 0.0`, no separate `ade-ui` input box).
#[deprecated(
    since = "0.2.0",
    note = "use compute_main_layout or WindowLayout::compute(w, h, 0.0, None).terminal_rect(dpi)"
)]
pub fn terminal_rect_full(w: f32, h: f32, dpi: f32) -> Rect {
    let layout = WindowLayout::compute(w, h, 0.0, None);
    snap_rect_to_dpi_inner(layout.content, dpi)
}

/// Compute the logical terminal region with explicit `input_height` and optional `banner_height`.
#[deprecated(
    since = "0.2.0",
    note = "use WindowLayout::compute(w, h, input_height, banner_height).terminal_rect(dpi)"
)]
pub fn terminal_rect_with_options(
    w: f32,
    h: f32,
    dpi: f32,
    input_height: f32,
    banner_height: Option<f32>,
) -> Rect {
    let layout = WindowLayout::compute(w, h, input_height, banner_height);
    snap_rect_to_dpi_inner(layout.content, dpi)
}

/// Convenience helper for windowing layers (`ade-app`) that hold physical pixel dimensions.
pub fn terminal_rect_from_physical(phys_w: u32, phys_h: u32, dpi: f32) -> Rect {
    let scale = if dpi.is_finite() && dpi > 0.0 {
        dpi
    } else {
        1.0
    };
    terminal_rect(phys_w as f32 / scale, phys_h as f32 / scale, scale)
}

/// Return the inner cell grid rect inside `content_rect` (horizontal inset `TERMINAL_PAD_X = 10px`).
pub fn terminal_grid_rect(content_rect: Rect) -> Rect {
    let inner_w = (content_rect.w - TERMINAL_PAD_X * 2.0).max(0.0);
    Rect::new(
        content_rect.x + TERMINAL_PAD_X,
        content_rect.y,
        inner_w,
        content_rect.h.max(0.0),
    )
}

/// Compute how many `(cols, rows)` fit inside `content_rect` using Miny's fixed terminal metrics
/// (`TERMINAL_CELL_WIDTH = 8.1`, `TERMINAL_LINE_HEIGHT = 21.0`).
pub fn terminal_grid_capacity(content_rect: Rect) -> (usize, usize) {
    let grid = terminal_grid_rect(content_rect);
    let cols = (grid.w / TERMINAL_CELL_WIDTH).floor().max(1.0) as usize;
    let rows = (grid.h / TERMINAL_LINE_HEIGHT).floor().max(1.0) as usize;
    (cols, rows)
}

/// Lightweight text-width measurer abstraction shared between live rendering (`CpuPainter`)
/// and painter-free hit-testing (`hit_regions`).
pub(crate) trait TextMeasure {
    fn text_width(&mut self, text: &str, size: f32, font: FontFamily, weight: Weight) -> f32;

    /// Identifies the measuring strategy so memoised layout results are never mixed between an
    /// exact painter and the approximate estimator.
    fn cache_id(&self) -> u8;
}

impl TextMeasure for CpuPainter {
    fn cache_id(&self) -> u8 {
        1
    }

    fn text_width(&mut self, text: &str, size: f32, font: FontFamily, weight: Weight) -> f32 {
        self.measure_text(text, size, font, weight).width
    }
}

/// Fast, allocation-free Figtree / JetBrains Mono advance-width estimator used by
/// `hit_regions(&layout, &state)` when no `CpuPainter` is passed.
#[derive(Debug, Default, Clone, Copy)]
pub(crate) struct ApproxMeasure;

impl TextMeasure for ApproxMeasure {
    fn cache_id(&self) -> u8 {
        2
    }

    fn text_width(&mut self, text: &str, size: f32, font: FontFamily, weight: Weight) -> f32 {
        if matches!(font, FontFamily::Mono) {
            return (text.chars().count() as f32) * size * 0.6;
        }
        let bold_factor = if weight == Weight::Bold { 1.035 } else { 1.0 };
        let mut units = 0.0_f32;
        for ch in text.chars() {
            let adv = match ch {
                ' ' => 0.27,
                'i' | 'ı' | 'l' | 'I' | 'İ' | '!' | '|' | '.' | ',' | ':' | ';' | '\'' | '·' => {
                    0.26
                }
                'f' | 'j' | 'r' | 't' | '/' | '-' | '(' | ')' | '[' | ']' => 0.36,
                'm' | 'w' | 'M' | 'W' | '…' | '%' => 0.84,
                'A'..='Z' | 'Ç' | 'Ğ' | 'Ö' | 'Ş' | 'Ü' => 0.66,
                '0'..='9' => 0.56,
                _ => 0.54,
            };
            units += adv;
        }
        units * size * bold_factor
    }
}

/// Measure the logical width of a single line of text via `CpuPainter::measure_text`.
pub fn measure_width(
    painter: &mut CpuPainter,
    text: &str,
    size: f32,
    font: FontFamily,
    weight: Weight,
) -> f32 {
    painter.measure_text(text, size, font, weight).width
}

/// Compute a baseline Y coordinate that centers text optically inside a box `[top, top + height]`.
pub fn baseline_centered(
    painter: &mut CpuPainter,
    top: f32,
    height: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
) -> f32 {
    let m = painter.measure_text("Ag", size, font, weight);
    let text_h = if m.height > 0.0 { m.height } else { size };
    let base = if m.baseline > 0.0 {
        m.baseline
    } else {
        size * 0.78
    };
    top + (height - text_h) * 0.5 + base
}

/// Truncate `text` using `measure_text` so it fits within `max_width`, appending `…` when clipped.
pub fn truncate_ellipsis(
    painter: &mut CpuPainter,
    text: &str,
    max_width: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
) -> String {
    if max_width <= 0.0 {
        return String::new();
    }
    if measure_width(painter, text, size, font, weight) <= max_width {
        return text.to_string();
    }
    let ell = "…";
    let ell_w = measure_width(painter, ell, size, font, weight);
    if ell_w > max_width {
        return String::new();
    }

    let mut out = String::new();
    for ch in text.chars() {
        let mut candidate = out.clone();
        candidate.push(ch);
        candidate.push('…');
        if measure_width(painter, &candidate, size, font, weight) > max_width {
            break;
        }
        out.push(ch);
    }
    while out.ends_with(' ') {
        out.pop();
    }
    out.push('…');
    out
}

/// Word-wrap `text` into lines that each fit within `max_width` using `measure_text`.
pub fn wrap_text(
    painter: &mut CpuPainter,
    text: &str,
    max_width: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
) -> Vec<String> {
    if max_width <= 0.0 {
        return vec![text.to_string()];
    }
    let mut lines = Vec::new();
    for paragraph in text.split('\n') {
        let mut current = String::new();
        for word in paragraph.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_string()
            } else {
                format!("{current} {word}")
            };
            if !current.is_empty()
                && measure_width(painter, &candidate, size, font, weight) > max_width
            {
                lines.push(current);
                current = word.to_string();
            } else {
                current = candidate;
            }
        }
        lines.push(current);
    }
    if lines.is_empty() {
        lines.push(String::new());
    }
    lines
}
