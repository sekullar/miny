//! Headless render of the Ministür stream at several text zoom levels.
//! Usage: `ministur_zoom_preview <out-dir>` writes `ministur-zoom-<pct>.png`.
use std::path::PathBuf;

use ade_core::{CpuPainter, Damage, DisplayList};
use ade_ui::sample::ViewMode;
use ade_ui::{ColorTheme, MainContent, Theme};

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("output directory"));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (w, h) = (1280.0_f32, 720.0_f32);
    let theme = Theme::for_color_theme(ColorTheme::Nane);
    for pct in [85u32, 100, 140] {
        let mut state = ade_ui::sample::ui_state_code();
        state.view_mode = ViewMode::Ministur;
        let mut data = ade_ui::sample::ministur_main();
        data.zoom = pct as f32 / 100.0;
        data.model_label = Some("Opus 4.6 · high".into());
        if pct == 100 {
            data.blocks.retain(|b| !matches!(b, ade_ui::sample::MinisturBlock::ApprovalCard { .. }));
            data.blocks.push(ade_ui::sample::MinisturBlock::ChoiceCard {
                header: "Ask · Renk".into(),
                question: "Hangi rengi seviyorsun?".into(),
                options: vec![
                    ade_ui::sample::ChoiceCardOption { label: "Red".into(), description: "Kırmızı, sıcak ve canlı".into(), other: false },
                    ade_ui::sample::ChoiceCardOption { label: "Blue".into(), description: String::new(), other: false },
                    ade_ui::sample::ChoiceCardOption { label: "Type something else".into(), description: String::new(), other: true },
                ],
            });
        }
        state.content = MainContent::Ministur(data);
        let mut painter = CpuPainter::new(w as u32, h as u32, 1.0, &root);
        painter.warm_up();
        let mut dl = DisplayList::default();
        let _ = ade_ui::render_main_with_terminal(&mut dl, &mut painter, &theme, &state, w, h, 1.0, |_, _, _| {});
        painter.render(&dl, &Damage::full(w, h));
        let path = out.join(format!("ministur-zoom-{pct}.png"));
        painter.save_png(&path).expect("save png");
        println!("{}", path.display());
    }
}
