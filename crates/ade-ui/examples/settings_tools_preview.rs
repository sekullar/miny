//! Headless render of the Settings panel (Araçlar row). Usage: `settings_tools_preview <out.png>`.
use std::path::PathBuf;

use ade_core::{CpuPainter, Damage, DisplayList};
use ade_ui::sample::ViewMode;
use ade_ui::{ColorTheme, QuotaDisplayMode, SettingsPanelData, Theme};

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("output png path"));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (w, h) = (1280.0_f32, 720.0_f32);
    let mut state = ade_ui::sample::ui_state_code();
    state.features = vec![ade_ui::FeatureEntry { label: "Uzaktan yönetme".into(), status: "Bağlı".into(), active: true }];
    state.settings_panel = None;
    let _settings = Some(SettingsPanelData {
        view_mode: ViewMode::Code,
        color_theme: ColorTheme::Nane,
        ram_threshold_label: "1,5 GB".into(),
        can_decrease_ram: true,
        can_increase_ram: true,
        restore_sessions: true,
        font_scale_pct: 100,
        can_decrease_font: true,
        can_increase_font: true,
        claude_status_enabled: true,
        claude_probe_without_message: true,
        agy_auto_refresh: true,
        quota_display_mode: QuotaDisplayMode::Used,
        ministur_mascots: false,
        scroll_speed_label: "1×".into(),
        can_decrease_scroll_speed: true,
        can_increase_scroll_speed: true,
        tools_installed: [true, false, false],
        finish_sound: true,
        remote_enabled: true,
        remote_status: "Kod: ABCD-EFGH-IJKL-MNOP-QRST-UVWX-YZ23".into(),
        remote_action: "İptal".into(),
    });
    let theme = Theme::for_color_theme(ColorTheme::Nane);
    let mut painter = CpuPainter::new(w as u32, h as u32, 1.0, &root);
    painter.warm_up();
    let mut dl = DisplayList::default();
    let _ = ade_ui::render_main_with_terminal(&mut dl, &mut painter, &theme, &state, w, h, 1.0, |_, _, _| {});
    painter.render(&dl, &Damage::full(w, h));
    painter.save_png(&out).expect("save png");
    println!("{}", out.display());
}
