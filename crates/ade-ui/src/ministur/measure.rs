use ade_core::{FontFamily, Weight};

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

pub(super) fn measure_block_height<M: TextMeasure>(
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
    let w = measurer.text_width(token, size, font, Weight::Regular);
    if *line_w > 0.0 && *line_w + w > max_width {
        let trimmed = token.trim_start();
        let tw = measurer.text_width(trimmed, size, font, Weight::Regular);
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
        let cw = measurer.text_width(&cand, size, font, Weight::Regular);
        if !chunk.is_empty() && *line_w + cw > max_width {
            let prev_w = measurer.text_width(&chunk, size, font, Weight::Regular);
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
        let w = measurer.text_width(&chunk, size, font, Weight::Regular);
        lines.last_mut().unwrap().push(MeasuredRun {
            text: chunk,
            kind,
            width: w,
        });
        *line_w += w;
    }
}
