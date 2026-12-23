//! Headless render of the remote-management pop-up in every state.
//! Usage: `remote_panel_preview <out-dir>` writes `remote-<stage>.png` files.
use std::path::PathBuf;

use ade_core::{CpuPainter, Damage, DisplayList};
use ade_ui::{ColorTheme, FeatureEntry, RemotePanelData, RemoteStage, Theme};

fn data(stage: RemoteStage, status: &str, note: &str, action: &str) -> RemotePanelData {
    RemotePanelData { stage, status: status.into(), link_note: note.into(), action: action.into(), app_qr: false }
}

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("output directory"));
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (w, h) = (1280.0_f32, 720.0_f32);
    let theme = Theme::for_color_theme(ColorTheme::Nane);
    let cases = [
        ("off", data(RemoteStage::Off, "Kapalı", "", ""), "Kapalı", false),
        ("ready", data(RemoteStage::Ready, "Eşleşmiş telefon yok", "Phoneix bağlı (Tailscale)", "Eşleştir"), "Eşleşme yok", false),
        ("code", data(RemoteStage::Code("AAAQ-EAYE-DEMB-QGAZ-DSNB-VGM4-B4".into()), "Telefondan kod bekleniyor", "Phoneix bağlı (Tailscale)", "İptal"), "Kod bekliyor", false),
        ("approval", data(RemoteStage::Approval("Galaxy A36".into()), "Onay bekliyor", "Phoneix bağlı", ""), "Onay bekliyor", false),
        ("paired", data(RemoteStage::Paired { name: "Galaxy A36".into(), online: true }, "Bağlı (Tailscale)", "Phoneix bağlı (Tailscale)", "Kaldır"), "Bağlı", true),
        ("qr", RemotePanelData { app_qr: true, ..data(RemoteStage::Ready, "Eşleşmiş telefon yok", "Phoneix bağlı", "Eşleştir") }, "Eşleşme yok", false),
        ("problem", data(RemoteStage::Problem("Eşleşme kaydı okunamadı.".into()), "Kayıt dosyası okunamadı", "Phoneix çalışmıyor; telefonla bağlantı için açık olması gerekir.", ""), "Hata", false),
    ];
    for (name, panel, status, active) in cases {
        let mut state = ade_ui::sample::ui_state_code();
        state.features = vec![FeatureEntry { icon: "phone".into(), label: "Uzaktan yönetme".into(), status: status.into(), active }];
        state.remote_panel = Some(panel);
        let mut painter = CpuPainter::new(w as u32, h as u32, 1.0, &root);
        painter.warm_up();
        let mut dl = DisplayList::default();
        let _ = ade_ui::render_main_with_terminal(&mut dl, &mut painter, &theme, &state, w, h, 1.0, |_, _, _| {});
        painter.render(&dl, &Damage::full(w, h));
        let path = out.join(format!("remote-{name}.png"));
        painter.save_png(&path).expect("save png");
        println!("{}", path.display());
    }
}
