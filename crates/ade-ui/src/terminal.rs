use ade_core::{
    Cell, Command, CpuPainter, Cursor, DisplayList, FontFamily, Rect, TextAlign, Weight,
};

use crate::layout::{measure_width, wrap_text};
use crate::primitives::{draw_text_centered, fill_rect};
use crate::sample::{CodeTerminalData, SpanKind, TermLineBg, span_color};
use crate::theme::{
    FONT_SMALL, FONT_TERMINAL, R_CARD, R_SMALL_BTN, TERMINAL_CELL_WIDTH, TERMINAL_LINE_HEIGHT,
    Theme,
};

pub const CODE_INPUT_HEIGHT: f32 = 67.0;

/// Metadata for the bottom Code-mode input bar (`Main.dc.html:196-201`).
#[derive(Debug, Clone)]
pub struct CodeInputBarData {
    pub input_placeholder: String,
    pub model_label: String,
    pub permission_label: String,
    pub mode_hint: String,
    pub right_hint: String,
}

/// Draw only the bottom Code-mode input bar inside `input_rect`.
pub fn draw_code_input_bar(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    input_rect: Rect,
    data: &CodeInputBarData,
) {
    let c = &theme.colors;
    fill_rect(dl, input_rect, c.bg_blok, R_CARD);
    let row1_y = input_rect.y + 12.0;
    draw_text_centered(
        dl,
        painter,
        "›",
        input_rect.x + 16.0,
        row1_y,
        TERMINAL_LINE_HEIGHT,
        FONT_TERMINAL,
        FontFamily::Mono,
        Weight::Regular,
        c.accent_nane,
        TextAlign::Left,
        None,
    );
    let prompt_sym_w = measure_width(
        painter,
        "›",
        FONT_TERMINAL,
        FontFamily::Mono,
        Weight::Regular,
    );
    draw_text_centered(
        dl,
        painter,
        &data.input_placeholder,
        input_rect.x + 16.0 + prompt_sym_w + 8.0,
        row1_y,
        TERMINAL_LINE_HEIGHT,
        FONT_TERMINAL,
        FontFamily::Mono,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Left,
        Some(input_rect.w - 48.0),
    );

    // Bottom metadata line (Figtree 13, #7C878C, gap 18)
    let row2_y = row1_y + TERMINAL_LINE_HEIGHT + 6.0;
    let mut mx = input_rect.x + 16.0;
    for part in [&data.model_label, &data.permission_label, &data.mode_hint] {
        draw_text_centered(
            dl,
            painter,
            part,
            mx,
            row2_y,
            16.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            None,
        );
        mx += measure_width(painter, part, FONT_SMALL, FontFamily::Ui, Weight::Regular) + 18.0;
    }
    draw_text_centered(
        dl,
        painter,
        &data.right_hint,
        input_rect.x + input_rect.w - 16.0,
        row2_y,
        16.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Right,
        None,
    );
}

/// Draw the Code theme terminal area (bottom-aligned prompt box + `Command::TermGrid`)
/// and the Code input box underneath (`Main.dc.html:170-201`).
pub fn draw_code_terminal(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    content_rect: Rect,
    input_rect: Rect,
    data: &CodeTerminalData,
) {
    let c = &theme.colors;
    let inner_x = content_rect.x + 10.0;
    let inner_w = (content_rect.w - 20.0).max(80.0);

    // Build TermGrid rows using exact cell width (8.1px) and line height (21.0px = 13.5 * 1.556)
    let cols = ((inner_w / TERMINAL_CELL_WIDTH).floor() as usize).max(16);
    let mut grid_rows: Vec<Vec<Cell>> = Vec::new();

    for spec in &data.rows {
        let row_bg = match spec.bg {
            TermLineBg::None => None,
            TermLineBg::DiffAdd => Some(c.diff_ekle_zemin),
            TermLineBg::DiffDel => Some(c.err_gul_zemin),
        };
        let mut cells: Vec<Cell> = Vec::with_capacity(cols);
        for _ in 0..spec.indent_cols {
            cells.push(Cell {
                ch: ' ',
                fg: c.text_govde,
                bg: row_bg,
                bold: false,
                italic: false,
                underline: false,
                inverse: false,
            });
        }
        for span in &spec.spans {
            let fg = span_color(theme, span.kind);
            let bold = span.kind == SpanKind::Heading;
            for ch in span.text.chars() {
                if cells.len() >= cols {
                    break;
                }
                cells.push(Cell {
                    ch,
                    fg,
                    bg: row_bg,
                    bold,
                    italic: false,
                    underline: false,
                    inverse: false,
                });
            }
        }
        // Extend diff highlight background cleanly across the full terminal width
        if row_bg.is_some() {
            while cells.len() < cols {
                cells.push(Cell {
                    ch: ' ',
                    fg: c.text_govde,
                    bg: row_bg,
                    bold: false,
                    italic: false,
                    underline: false,
                    inverse: false,
                });
            }
        }
        grid_rows.push(cells);

        for _ in 0..spec.gap_after_rows {
            grid_rows.push(Vec::new());
        }
    }

    // Measure wrapped user prompt card height (`padding: 6 12`, `margin-bottom: 12`, `bg: #171D20`, `r = 8`)
    let prompt_text_max_w = (inner_w - 24.0 - 16.0).max(80.0);
    let prompt_lines = wrap_text(
        painter,
        &data.user_prompt,
        prompt_text_max_w,
        FONT_TERMINAL,
        FontFamily::Mono,
        Weight::Regular,
    );
    let prompt_h = 12.0 + (prompt_lines.len().max(1) as f32) * TERMINAL_LINE_HEIGHT;
    let grid_h = (grid_rows.len() as f32) * TERMINAL_LINE_HEIGHT;
    let total_h = prompt_h + 12.0 + grid_h;

    // Bottom-aligned inside `content_rect` (clipped cleanly if content exceeds height)
    dl.push(Command::PushClip(content_rect));
    let start_y = (content_rect.y + content_rect.h - total_h).max(content_rect.y);

    // User prompt rounded block
    let prompt_rect = Rect::new(inner_x, start_y, inner_w, prompt_h);
    fill_rect(dl, prompt_rect, c.bg_blok, R_SMALL_BTN);

    let mut py = prompt_rect.y + 6.0;
    for (idx, line) in prompt_lines.iter().enumerate() {
        if idx == 0 {
            draw_text_centered(
                dl,
                painter,
                "› ",
                prompt_rect.x + 12.0,
                py,
                TERMINAL_LINE_HEIGHT,
                FONT_TERMINAL,
                FontFamily::Mono,
                Weight::Regular,
                c.accent_nane,
                TextAlign::Left,
                None,
            );
            let prefix_w = measure_width(
                painter,
                "› ",
                FONT_TERMINAL,
                FontFamily::Mono,
                Weight::Regular,
            );
            draw_text_centered(
                dl,
                painter,
                line,
                prompt_rect.x + 12.0 + prefix_w,
                py,
                TERMINAL_LINE_HEIGHT,
                FONT_TERMINAL,
                FontFamily::Mono,
                Weight::Regular,
                c.text_govde,
                TextAlign::Left,
                Some(inner_w - 24.0 - prefix_w),
            );
        } else {
            draw_text_centered(
                dl,
                painter,
                line,
                prompt_rect.x + 12.0,
                py,
                TERMINAL_LINE_HEIGHT,
                FONT_TERMINAL,
                FontFamily::Mono,
                Weight::Regular,
                c.text_govde,
                TextAlign::Left,
                Some(inner_w - 24.0),
            );
        }
        py += TERMINAL_LINE_HEIGHT;
    }

    // Terminal grid via `Command::TermGrid`
    let grid_y = prompt_rect.y + prompt_rect.h + 12.0;
    let cursor = data.cursor_row_from_bottom.and_then(|from_bottom| {
        if grid_rows.len() > from_bottom {
            let row_idx = grid_rows.len() - 1 - from_bottom;
            let row_len = grid_rows[row_idx].len();
            let col = data.cursor_col.max(row_len + 1).min(cols.saturating_sub(1));
            Some(Cursor {
                row: row_idx,
                col,
                color: c.accent_nane,
            })
        } else {
            None
        }
    });
    dl.push(Command::TermGrid {
        x: inner_x,
        y: grid_y,
        cell_w: TERMINAL_CELL_WIDTH,
        cell_h: TERMINAL_LINE_HEIGHT,
        rows: grid_rows,
        cursor,
    });
    dl.push(Command::PopClip);

    // Bottom Code input box (`padding: 12 16`, `r = 12`, `bg: #171D20`)
    let bar = CodeInputBarData {
        input_placeholder: data.input_placeholder.clone(),
        model_label: data.model_label.clone(),
        permission_label: data.permission_label.clone(),
        mode_hint: data.mode_hint.clone(),
        right_hint: data.right_hint.clone(),
    };
    draw_code_input_bar(dl, painter, theme, input_rect, &bar);
}
