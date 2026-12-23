use ade_core::{FontFamily, Rect, Weight};

use crate::layout::TextMeasure;
use crate::sample::{MinisturBlock, SpanKind, StyledSpan};
use crate::theme::{FONT_BODY, FONT_MINISTUR_BODY, FONT_MONO_SMALL, FONT_SMALL};

pub(super) struct MeasuredRun {
    pub text: String,
    pub kind: SpanKind,
    pub width: f32,
}

/// Word-wrap `text` using any [`TextMeasure`], respecting explicit `\n` breaks and hard-wrapping
/// unbroken tokens longer than `max_width` so text never overflows.
pub(super) fn wrap_lines_measured<M: TextMeasure>(
    measurer: &mut M,
    text: &str,
    max_width: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
) -> Vec<String> {
    if max_width <= 8.0 {
        return vec![text.to_owned()];
    }
    let mut out = Vec::new();
    for para in text.split('\n') {
        if para.is_empty() {
            out.push(String::new());
            continue;
        }
        let mut current = String::new();
        for word in para.split_whitespace() {
            let candidate = if current.is_empty() {
                word.to_owned()
            } else {
                format!("{current} {word}")
            };
            if measurer.text_width(&candidate, size, font, weight) <= max_width {
                current = candidate;
            } else {
                if !current.is_empty() {
                    out.push(current);
                }
                if measurer.text_width(word, size, font, weight) <= max_width {
                    current = word.to_owned();
                } else {
                    // Hard-wrap ultra-long unbroken token (URLs, paths, hashes)
                    let mut chunk = String::new();
                    for ch in word.chars() {
                        let mut next = chunk.clone();
                        next.push(ch);
                        if !chunk.is_empty()
                            && measurer.text_width(&next, size, font, weight) > max_width
                        {
                            out.push(chunk);
                            chunk = ch.to_string();
                        } else {
                            chunk.push(ch);
                        }
                    }
                    current = chunk;
                }
            }
        }
        if !current.is_empty() {
            out.push(current);
        } else {
            out.push(String::new());
        }
    }
    if out.is_empty() {
        out.push(String::new());
    }
    out
}

pub(super) fn measure_tool_row_height<M: TextMeasure>(
    measurer: &mut M,
    col_w: f32,
    detail: Option<&str>,
    expanded: bool,
) -> f32 {
    let base = 28.0;
    if expanded
        && let Some(det) = detail
        && !det.trim().is_empty()
    {
        let inner_w = (col_w - 40.0).max(80.0);
        let lines = wrap_lines_measured(
            measurer,
            det,
            inner_w,
            FONT_MONO_SMALL - 0.5,
            FontFamily::Mono,
            Weight::Regular,
        );
        let visible = lines.len().clamp(1, 14) as f32;
        base + 6.0 + 14.0 + visible * 18.0
    } else {
        base
    }
}

/// Wrap composer text while keeping every space the user typed (including trailing ones), so the
/// caret advances on Space and double spaces stay visible. Trailing spaces may hang past the edge.
/// Each line is returned with its UTF-8 byte offset inside `text`, so the caret and the selection
/// can be placed exactly.
pub(super) fn wrap_composer_ranges<M: TextMeasure>(
    measurer: &mut M,
    text: &str,
    max_width: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut para_start = 0usize;
    for para in text.split('\n') {
        let mut local = 0usize;
        for line in wrap_composer_paragraph(measurer, para, max_width, size, font, weight) {
            let len = line.len();
            out.push((line, para_start + local));
            local += len;
        }
        para_start += para.len() + 1;
    }
    if out.is_empty() {
        out.push((String::new(), 0));
    }
    out
}

/// Line texts only (see [`wrap_composer_ranges`]).
#[cfg(test)]
pub(super) fn wrap_composer_lines<M: TextMeasure>(
    measurer: &mut M,
    text: &str,
    max_width: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
) -> Vec<String> {
    wrap_composer_ranges(measurer, text, max_width, size, font, weight)
        .into_iter()
        .map(|(l, _)| l)
        .collect()
}

fn wrap_composer_paragraph<M: TextMeasure>(
    measurer: &mut M,
    para: &str,
    max_width: f32,
    size: f32,
    font: FontFamily,
    weight: Weight,
) -> Vec<String> {
    let mut out = Vec::new();
    let mut current = String::new();
    for token in para.split_inclusive(' ') {
        let core = token.trim_end_matches(' ');
        let fits = |m: &mut M, s: &str| {
            m.text_width(s.trim_end_matches(' '), size, font, weight) <= max_width
        };
        let candidate = format!("{current}{token}");
        if fits(measurer, &candidate) {
            current = candidate;
            continue;
        }
        if !current.is_empty() {
            out.push(std::mem::take(&mut current));
        }
        if fits(measurer, token) {
            current = token.to_owned();
        } else {
            // Hard-wrap an unbroken token longer than the line.
            let mut chunk = String::new();
            for ch in core.chars() {
                let mut next = chunk.clone();
                next.push(ch);
                if !chunk.is_empty() && measurer.text_width(&next, size, font, weight) > max_width {
                    out.push(std::mem::take(&mut chunk));
                }
                chunk.push(ch);
            }
            chunk.push_str(&token[core.len()..]);
            current = chunk;
        }
    }
    out.push(current);
    out
}

thread_local! {
    /// Block height memo: layout is re-run on every frame and keystroke, but a block's height only
    /// depends on its text, the column width and which measurer is used.
    static HEIGHT_CACHE: std::cell::RefCell<std::collections::HashMap<u64, f32>> =
        std::cell::RefCell::new(std::collections::HashMap::new());
}

const HEIGHT_CACHE_MAX: usize = 4096;

/// Hash exactly the fields of `block` that influence its measured height.
fn height_key(measurer_id: u8, col_w: f32, block: &MinisturBlock) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut h = std::collections::hash_map::DefaultHasher::new();
    measurer_id.hash(&mut h);
    col_w.to_bits().hash(&mut h);
    std::mem::discriminant(block).hash(&mut h);
    match block {
        MinisturBlock::UserBubble(text) => text.hash(&mut h),
        MinisturBlock::Table { header, rows } => {
            header.hash(&mut h);
            rows.hash(&mut h);
        }
        MinisturBlock::ToolGroup(rows) => {
            for row in rows {
                row.detail.hash(&mut h);
                row.expanded.hash(&mut h);
            }
        }
        MinisturBlock::Paragraph(spans) => {
            for s in spans {
                s.text.hash(&mut h);
                std::mem::discriminant(&s.kind).hash(&mut h);
            }
        }
        MinisturBlock::CodeBlock { language, lines } => {
            language.as_deref().is_some_and(|l| !l.is_empty()).hash(&mut h);
            for l in lines.iter().take(40) {
                l.hash(&mut h);
            }
        }
        MinisturBlock::EditWithDiff {
            lines, more_label, ..
        } => {
            lines.len().hash(&mut h);
            more_label.is_empty().hash(&mut h);
        }
        MinisturBlock::ApprovalCard { description, .. } => description.hash(&mut h),
        MinisturBlock::ChoiceCard { header, question, options } => {
            header.hash(&mut h);
            question.hash(&mut h);
            for o in options {
                o.label.hash(&mut h);
                o.description.hash(&mut h);
            }
        }
        MinisturBlock::Thinking(_)
        | MinisturBlock::DelegationSent { .. }
        | MinisturBlock::DelegationReturned { .. }
        | MinisturBlock::DelegationError { .. } => {}
    }
    h.finish()
}

pub(super) const TABLE_PAD_X: f32 = 10.0;
pub(super) const TABLE_PAD_Y: f32 = 7.0;
pub(super) const TABLE_LINE_H: f32 = 20.0;
pub(super) const TABLE_FONT: f32 = 14.0;
const TABLE_MIN_COL_W: f32 = 56.0;

/// Resolved geometry of a Markdown table: column widths and wrapped cell lines per row
/// (row `0` is the header).
pub(super) struct TableLayout {
    pub col_w: Vec<f32>,
    pub row_h: Vec<f32>,
    pub cells: Vec<Vec<Vec<String>>>,
}

impl TableLayout {
    pub fn total_h(&self) -> f32 {
        self.row_h.iter().sum()
    }
}

pub(super) fn table_layout<M: TextMeasure>(
    measurer: &mut M,
    width: f32,
    header: &[String],
    rows: &[Vec<String>],
) -> TableLayout {
    let n = rows
        .iter()
        .map(Vec::len)
        .chain(std::iter::once(header.len()))
        .max()
        .unwrap_or(1)
        .max(1);
    let all: Vec<&[String]> = std::iter::once(header)
        .chain(rows.iter().map(Vec::as_slice))
        .collect();
    let cell = |r: usize, c: usize| all[r].get(c).map_or("", String::as_str);
    let weight = |r: usize| if r == 0 { Weight::Bold } else { Weight::Regular };
    let mut natural = vec![TABLE_MIN_COL_W; n];
    for r in 0..all.len() {
        for (c, nat) in natural.iter_mut().enumerate() {
            let w = measurer.text_width(cell(r, c), TABLE_FONT, FontFamily::Ui, weight(r))
                + 2.0 * TABLE_PAD_X
                + 2.0;
            *nat = nat.max(w);
        }
    }
    let total_nat: f32 = natural.iter().sum();
    let col_w: Vec<f32> = if total_nat <= width {
        // Everything fits on one line: stretch evenly so the table spans the column.
        let extra = (width - total_nat) / n as f32;
        natural.iter().map(|w| w + extra).collect()
    } else {
        // Water-filling: narrow columns keep their natural width, wide ones share the rest.
        let mut w = natural.clone();
        let mut fixed = vec![false; n];
        loop {
            let used: f32 = (0..n).filter(|&i| fixed[i]).map(|i| w[i]).sum();
            let free: Vec<usize> = (0..n).filter(|&i| !fixed[i]).collect();
            if free.is_empty() {
                break;
            }
            let share = ((width - used) / free.len() as f32).max(TABLE_MIN_COL_W);
            if let Some(&i) = free.iter().find(|&&i| natural[i] <= share) {
                fixed[i] = true;
                w[i] = natural[i];
            } else {
                for &i in &free {
                    w[i] = share;
                }
                break;
            }
        }
        w
    };
    let mut cells = Vec::with_capacity(all.len());
    let mut row_h = Vec::with_capacity(all.len());
    for r in 0..all.len() {
        let mut row_cells = Vec::with_capacity(n);
        let mut max_lines = 1usize;
        for (c, cw) in col_w.iter().enumerate() {
            let lines = wrap_lines_measured(
                measurer,
                cell(r, c),
                (cw - 2.0 * TABLE_PAD_X).max(24.0),
                TABLE_FONT,
                FontFamily::Ui,
                weight(r),
            );
            max_lines = max_lines.max(lines.len());
            row_cells.push(lines);
        }
        row_h.push(max_lines as f32 * TABLE_LINE_H + 2.0 * TABLE_PAD_Y);
        cells.push(row_cells);
    }
    TableLayout { col_w, row_h, cells }
}

pub(super) fn measure_block_height<M: TextMeasure>(
    measurer: &mut M,
    col_w: f32,
    block: &MinisturBlock,
) -> f32 {
    // Cheap blocks are not worth hashing.
    if matches!(
        block,
        MinisturBlock::Thinking(_)
            | MinisturBlock::DelegationSent { .. }
            | MinisturBlock::DelegationReturned { .. }
            | MinisturBlock::DelegationError { .. }
            | MinisturBlock::EditWithDiff { .. }
    ) {
        return measure_block_height_uncached(measurer, col_w, block);
    }
    let key = height_key(measurer.cache_id(), col_w, block);
    if let Some(h) = HEIGHT_CACHE.with(|c| c.borrow().get(&key).copied()) {
        return h;
    }
    let h = measure_block_height_uncached(measurer, col_w, block);
    HEIGHT_CACHE.with(|c| {
        let mut c = c.borrow_mut();
        if c.len() >= HEIGHT_CACHE_MAX {
            c.clear();
        }
        c.insert(key, h);
    });
    h
}

fn measure_block_height_uncached<M: TextMeasure>(
    measurer: &mut M,
    col_w: f32,
    block: &MinisturBlock,
) -> f32 {
    match block {
        MinisturBlock::UserBubble(text) => {
            let max_bubble_w = col_w.min(620.0);
            let lines = wrap_lines_measured(
                measurer,
                text,
                (max_bubble_w - 32.0).max(60.0),
                FONT_MINISTUR_BODY,
                FontFamily::Ui,
                Weight::Regular,
            );
            22.0 + (lines.len().max(1) as f32) * 23.0
        }
        MinisturBlock::Thinking(_) => 24.0,
        MinisturBlock::Table { header, rows } => {
            table_layout(measurer, col_w, header, rows).total_h()
        }
        MinisturBlock::ToolGroup(rows) => {
            if rows.is_empty() {
                0.0
            } else {
                let mut sum = 0.0;
                for (idx, row) in rows.iter().enumerate() {
                    if idx > 0 {
                        sum += 4.0;
                    }
                    sum += measure_tool_row_height(
                        measurer,
                        col_w,
                        row.detail.as_deref(),
                        row.expanded,
                    );
                }
                sum
            }
        }
        MinisturBlock::Paragraph(spans) => {
            let lines = layout_inline_spans(measurer, spans, col_w);
            (lines.len().max(1) as f32) * 24.0
        }
        MinisturBlock::CodeBlock { language, lines } => {
            let header_h = if language.as_deref().is_some_and(|l| !l.is_empty()) {
                22.0
            } else {
                0.0
            };
            let inner_w = (col_w - 28.0).max(80.0);
            let mut visual_lines = 0usize;
            for line in lines.iter().take(40) {
                let wrapped = wrap_lines_measured(
                    measurer,
                    line,
                    inner_w,
                    FONT_MONO_SMALL,
                    FontFamily::Mono,
                    Weight::Regular,
                );
                visual_lines += wrapped.len().max(1);
            }
            let shown = visual_lines.clamp(1, 40) as f32;
            header_h + 16.0 + shown * 19.0
        }
        MinisturBlock::EditWithDiff {
            lines, more_label, ..
        } => {
            let extra = if more_label.is_empty() { 0 } else { 1 };
            24.0 + 8.0 + 16.0 + ((lines.len() + extra).max(1) as f32) * 20.0
        }
        MinisturBlock::DelegationSent { .. }
        | MinisturBlock::DelegationReturned { .. }
        | MinisturBlock::DelegationError { .. } => 44.0,
        MinisturBlock::ChoiceCard { header, question, options } => {
            super::cards::choice_card_layout(measurer, Rect::new(0.0, 0.0, col_w, 0.0), header, question, options).0
        }
        MinisturBlock::ApprovalCard { description, .. } => {
            let lines = wrap_lines_measured(
                measurer,
                description,
                (col_w - 28.0).max(80.0),
                FONT_BODY,
                FontFamily::Ui,
                Weight::Regular,
            );
            12.0 + 20.0 + 10.0 + (lines.len().max(1) as f32) * 21.0 + 10.0 + 32.0 + 12.0
        }
    }
}

/// Measure header strip + notice pills height at top of Ministür stream.
pub(super) fn measure_session_strip_height<M: TextMeasure>(
    measurer: &mut M,
    col_w: f32,
    session_meta: Option<&str>,
    notices: &[String],
) -> f32 {
    let has_meta = session_meta.is_some_and(|s| !s.trim().is_empty());
    let has_notices = !notices.is_empty();
    if !has_meta && !has_notices {
        return 0.0;
    }
    let mut h = 0.0;
    if has_meta {
        h += 28.0;
    }
    if has_notices {
        let mut cx = 0.0;
        let mut rows = 1usize;
        for note in notices {
            let pw = (measurer.text_width(note, FONT_SMALL - 1.0, FontFamily::Ui, Weight::Regular)
                + 18.0)
                .min(col_w);
            if cx > 0.0 && cx + pw > col_w {
                rows += 1;
                cx = pw + 6.0;
            } else {
                cx += pw + 6.0;
            }
        }
        if has_meta {
            h += 6.0;
        }
        h += (rows.min(2) as f32) * 24.0 + ((rows.min(2).saturating_sub(1)) as f32) * 4.0;
    }
    h + 10.0
}

/// Word-wrap mixed UI + inline-code spans accurately, respecting `\n` and hard-wrapping
/// unbroken tokens longer than `max_width`.
/// Font weight of an inline span (`Heading` and `Bold` are bold, everything else regular).
pub(super) fn weight_for(kind: SpanKind) -> Weight {
    match kind {
        SpanKind::Heading | SpanKind::Bold => Weight::Bold,
        _ => Weight::Regular,
    }
}

pub(super) fn layout_inline_spans<M: TextMeasure>(
    measurer: &mut M,
    spans: &[StyledSpan],
    max_width: f32,
) -> Vec<Vec<MeasuredRun>> {
    let max_w = max_width.max(40.0);
    let mut lines: Vec<Vec<MeasuredRun>> = vec![Vec::new()];
    let mut line_w = 0.0;

    for span in spans {
        let (font, size) = match span.kind {
            SpanKind::InlineCode | SpanKind::InlineCodeAmber => (FontFamily::Mono, 13.5),
            _ => (FontFamily::Ui, FONT_MINISTUR_BODY),
        };
        if matches!(span.kind, SpanKind::InlineCode | SpanKind::InlineCodeAmber) {
            for (seg_idx, seg) in span.text.split('\n').enumerate() {
                if seg_idx > 0 {
                    lines.push(Vec::new());
                    line_w = 0.0;
                }
                if seg.is_empty() {
                    continue;
                }
                let w = measurer.text_width(seg, size, font, Weight::Regular);
                if line_w > 0.0 && line_w + w > max_w {
                    lines.push(Vec::new());
                    line_w = 0.0;
                }
                if w > max_w {
                    push_hard_wrapped(
                        measurer,
                        &mut lines,
                        &mut line_w,
                        seg,
                        span.kind,
                        size,
                        font,
                        max_w,
                    );
                } else {
                    lines.last_mut().unwrap().push(MeasuredRun {
                        text: seg.to_owned(),
                        kind: span.kind,
                        width: w,
                    });
                    line_w += w;
                }
            }
        } else {
            for (seg_idx, seg) in span.text.split('\n').enumerate() {
                if seg_idx > 0 {
                    lines.push(Vec::new());
                    line_w = 0.0;
                }
                let mut token = String::new();
                for ch in seg.chars() {
                    token.push(ch);
                    if ch == ' ' {
                        push_token(
                            measurer,
                            &mut lines,
                            &mut line_w,
                            &token,
                            span.kind,
                            size,
                            font,
                            max_w,
                        );
                        token.clear();
                    }
                }
                if !token.is_empty() {
                    push_token(
                        measurer,
                        &mut lines,
                        &mut line_w,
                        &token,
                        span.kind,
                        size,
                        font,
                        max_w,
                    );
                }
            }
        }
    }

    lines
}

#[allow(clippy::too_many_arguments)]
fn push_token<M: TextMeasure>(
    measurer: &mut M,
    lines: &mut Vec<Vec<MeasuredRun>>,
    line_w: &mut f32,
    token: &str,
    kind: SpanKind,
    size: f32,
    font: FontFamily,
    max_width: f32,
) {
    let w = measurer.text_width(token, size, font, weight_for(kind));
    if *line_w > 0.0 && *line_w + w > max_width {
        let trimmed = token.trim_start();
        let tw = measurer.text_width(trimmed, size, font, weight_for(kind));
        lines.push(Vec::new());
        *line_w = 0.0;
        if tw > max_width {
            push_hard_wrapped(
                measurer, lines, line_w, trimmed, kind, size, font, max_width,
            );
        } else {
            lines.last_mut().unwrap().push(MeasuredRun {
                text: trimmed.to_string(),
                kind,
                width: tw,
            });
            *line_w = tw;
        }
    } else if w > max_width {
        push_hard_wrapped(measurer, lines, line_w, token, kind, size, font, max_width);
    } else {
        if let Some(last_line) = lines.last_mut()
            && let Some(last_run) = last_line.last_mut()
            && last_run.kind == kind
        {
            last_run.text.push_str(token);
            last_run.width += w;
            *line_w += w;
            return;
        }
        lines.last_mut().unwrap().push(MeasuredRun {
            text: token.to_string(),
            kind,
            width: w,
        });
        *line_w += w;
    }
}

#[allow(clippy::too_many_arguments)]
fn push_hard_wrapped<M: TextMeasure>(
    measurer: &mut M,
    lines: &mut Vec<Vec<MeasuredRun>>,
    line_w: &mut f32,
    token: &str,
    kind: SpanKind,
    size: f32,
    font: FontFamily,
    max_width: f32,
) {
    let mut chunk = String::new();
    for ch in token.chars() {
        let mut cand = chunk.clone();
        cand.push(ch);
        let cw = measurer.text_width(&cand, size, font, weight_for(kind));
        if !chunk.is_empty() && *line_w + cw > max_width {
            let prev_w = measurer.text_width(&chunk, size, font, weight_for(kind));
            lines.last_mut().unwrap().push(MeasuredRun {
                text: chunk,
                kind,
                width: prev_w,
            });
            lines.push(Vec::new());
            *line_w = 0.0;
            chunk = ch.to_string();
        } else {
            chunk.push(ch);
        }
    }
    if !chunk.is_empty() {
        let w = measurer.text_width(&chunk, size, font, weight_for(kind));
        lines.last_mut().unwrap().push(MeasuredRun {
            text: chunk,
            kind,
            width: w,
        });
        *line_w += w;
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::layout::ApproxMeasure;

    #[test]
    fn composer_wrap_keeps_trailing_and_double_spaces() {
        let mut m = ApproxMeasure;
        let lines = wrap_composer_lines(&mut m, "merhaba  dunya ", 600.0, 15.0, FontFamily::Ui, Weight::Regular);
        assert_eq!(lines, vec!["merhaba  dunya ".to_owned()]);
        let lines = wrap_composer_lines(&mut m, "a \n\nb", 600.0, 15.0, FontFamily::Ui, Weight::Regular);
        assert_eq!(lines, vec!["a ".to_owned(), String::new(), "b".to_owned()]);
    }

    #[test]
    fn composer_wrap_breaks_long_text_without_losing_characters() {
        let mut m = ApproxMeasure;
        let text = "kelime ".repeat(40);
        let lines = wrap_composer_lines(&mut m, &text, 120.0, 15.0, FontFamily::Ui, Weight::Regular);
        assert!(lines.len() > 1);
        assert_eq!(lines.concat(), text);
    }

    #[test]
    fn block_height_cache_matches_uncached() {
        let mut m = ApproxMeasure;
        let block = MinisturBlock::UserBubble("uzun ".repeat(60));
        let a = measure_block_height(&mut m, 700.0, &block);
        let b = measure_block_height(&mut m, 700.0, &block);
        assert_eq!(a, b);
        assert_eq!(a, measure_block_height_uncached(&mut m, 700.0, &block));
    }
}
