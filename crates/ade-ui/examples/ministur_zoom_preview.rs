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
