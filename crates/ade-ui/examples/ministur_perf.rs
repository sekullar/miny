//! Headless timing of one Ministür frame with a long stream (no window is opened).
//!
//! Run: `cargo run --release -p ade-ui --example ministur_perf`

use std::path::PathBuf;
use std::time::Instant;

use ade_core::{CpuPainter, Damage, DisplayList};
use ade_ui::sample::{
    MinisturBlock, MinisturToolRow, SpanKind, StyledSpan, ToolIconKind, ViewMode,
};
use ade_ui::{MainContent, Theme};

const W: f32 = 1440.0;
const H: f32 = 900.0;

fn long_text(i: usize) -> String {
    format!(
        "Madde {i}: bu uzun bir cevap paragrafıdır, birden fazla satıra sarılır ve satır içi \
         `kod` parçaları, dosya yolları gibi src/ade-app/src/model.rs ögeleri ile gerçek bir \
         Claude cevabının uzunluğunu taklit eder. Ölçüm için yeterince kelime var."
    )
}

fn data(n: usize, typed: Option<&str>) -> ade_ui::sample::MinisturData {
    let mut d = ade_ui::sample::ministur_main();
    d.blocks.clear();
    for i in 0..n {
        match i % 5 {
            0 => d.blocks.push(MinisturBlock::UserBubble(long_text(i))),
            1 | 2 => d.blocks.push(MinisturBlock::Paragraph(vec![StyledSpan {
                text: long_text(i),
                kind: SpanKind::Normal,
            }])),
            3 => d.blocks.push(MinisturBlock::ToolGroup(vec![MinisturToolRow {
                id: i,
                icon: ToolIconKind::FileRead,
                verb: "Dosya okudu".into(),
                target: "src/a.rs".into(),
                summary: "40 satır okundu".into(),
                detail: Some("a\nb\nc".into()),
                expanded: false,
            }])),
            _ => d.blocks.push(MinisturBlock::CodeBlock {
                language: Some("rust".into()),
                lines: (0..12).map(|k| format!("let x{k} = {k};")).collect(),
            }),
        }
    }
    d.composer_text = typed.map(str::to_owned);
    d
}

fn time<T>(label: &str, reps: u32, mut f: impl FnMut() -> T) {
    let _ = f();
    let t = Instant::now();
    for _ in 0..reps {
        let _ = f();
    }
    let ms = t.elapsed().as_secs_f64() * 1000.0 / f64::from(reps);
    println!("{label:<48} {ms:8.2} ms");
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let theme = Theme::for_color_theme(ade_ui::ColorTheme::Nane);
    let mut painter = CpuPainter::new(W as u32, H as u32, 1.0, &root);
    painter.warm_up();
    let content_rect = ade_core::Rect::new(270.0, 60.0, W - 270.0, H - 60.0 - 40.0);

    for n in [20usize, 400] {
        println!("--- {n} blocks ---");
        let d = data(n, Some("merhaba dünya yazıyorum "));
        time("scroll metrics (approx measure)", 20, || {
            ade_ui::ministur::compute_ministur_scroll_metrics_approx(content_rect, &d, None)
        });
        time("scroll metrics (real painter measure)", 20, || {
            ade_ui::ministur::compute_ministur_scroll_metrics(&mut painter, content_rect, &d, None)
        });
        let mut state = ade_ui::sample::ui_state_code();
        state.view_mode = ViewMode::Ministur;
        state.content = MainContent::Ministur(d);
        time("full frame build + paint", 10, || {
            let mut dl = DisplayList::default();
            let _ = ade_ui::render_main_with_terminal(
                &mut dl,
                &mut painter,
                &theme,
                &state,
                W,
                H,
                1.0,
                |_, _, _| {},
            );
            painter.render(&dl, &Damage::full(W, H));
        });
    }
}
