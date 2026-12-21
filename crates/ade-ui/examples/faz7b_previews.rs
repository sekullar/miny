//! Headless Phase 7.1 visual verification generator:
//! Generates PNG proofs in `research/agy-ui13/` across multiple themes (`nane`, `beyaz`, `mavi`):
//! - "Yeni oturum" modal with "Gözat…" button + valid green check indicator
//! - "Yeni oturum" modal with invalid path warning indicator + blocked "Başlat" + warning toast
//! - Window drag-and-drop overlay ("Klasörü bırak") over active workspace, Welcome screen, and open Picker

use std::{
    fs,
    path::{Path, PathBuf},
};

use ade_core::{CpuPainter, Damage, DisplayList, Rect};
use ade_ui::{
    ColorTheme, FolderValidation, HitTarget, MainContent, PickerFocus, Toast, ToastTone,
    UiMotionController, UiState, WelcomeSession, render_main_with_terminal,
    theme::{Theme, WINDOW_H, WINDOW_W},
};

fn project_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn out_dir(root: &Path) -> PathBuf {
    root.join("research/agy-ui13")
}

fn render_png(
    root: &Path,
    theme: &Theme,
    state: &UiState,
    w: f32,
    h: f32,
    dpi: f32,
    path: &Path,
) {
    let phys_w = (w * dpi).round() as u32;
    let phys_h = (h * dpi).round() as u32;
    let mut painter = CpuPainter::new(phys_w, phys_h, dpi, root);
    ade_ui::warm_up_painter(&mut painter);
    let mut dl = DisplayList::default();
    let _ = render_main_with_terminal(&mut dl, &mut painter, theme, state, w, h, dpi, |_, _, _| {});
    painter.render(&dl, &Damage::full(w, h));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create output dir");
    }
    painter.save_png(path).expect("save png");
    println!("Wrote {}", path.display());
}

fn main() {
    let root = project_root();
    let dir = out_dir(&root);
    fs::create_dir_all(&dir).expect("create research/agy-ui13");

    for variant in [ColorTheme::Nane, ColorTheme::Beyaz, ColorTheme::Mavi] {
        let theme = Theme::for_color_theme(variant);
        let slug = variant.slug();

        // 1. Valid folder path + "Gözat…" button (hovered on Beyaz to showcase hover state)
        let mut valid_picker = ade_ui::sample::ui_state_picker_open();
        valid_picker.color_theme = variant;
        valid_picker.picker.folder_text = r"C:\projeler\sentinel-hub".into();
        valid_picker.picker.folder_validation = FolderValidation::Valid;
        valid_picker.picker.folder_hint = None;
        valid_picker.picker.focus = PickerFocus::Folder;
        if variant == ColorTheme::Beyaz {
            let mut ctrl = UiMotionController::new(false);
            ctrl.sync_targets(&valid_picker);
            for _ in 0..80 {
                ctrl.advance(0.016);
            }
            ctrl.set_pointer_hover(
                Some(HitTarget::PickerBrowse),
                Some(Rect::new(0.0, 0.0, 96.0, 38.0)),
                &valid_picker,
            );
            ctrl.advance(0.160);
            ctrl.apply_to_ui(&mut valid_picker);
        }
        render_png(
            &root,
            &theme,
            &valid_picker,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join(format!("picker_valid_{slug}_1x.png")),
        );

        // 2. Invalid folder path warning + muted blocked "Başlat" + calm warning toast
        let mut invalid_picker = ade_ui::sample::ui_state_picker_open();
        invalid_picker.color_theme = variant;
        invalid_picker.picker.folder_text = r"C:\olmayan\proje-klasoru".into();
        invalid_picker.picker.folder_validation = FolderValidation::Invalid;
        invalid_picker.picker.folder_hint = Some("Klasör bulunamadı".into());
        invalid_picker.picker.focus = PickerFocus::Folder;
        invalid_picker.toast = Some(Toast {
            title: "Klasör bulunamadı".into(),
            body: Some(r"C:\olmayan\proje-klasoru".into()),
            tone: ToastTone::Warning,
        });
        render_png(
            &root,
            &theme,
            &invalid_picker,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join(format!("picker_invalid_{slug}_1x.png")),
        );

        // 3. Drag-and-drop cue ("Klasörü bırak") on workspace (Nane), Welcome (Beyaz), and open Picker (Mavi)
        let mut drop_state = match variant {
            ColorTheme::Beyaz => UiState {
                color_theme: variant,
                content: MainContent::Welcome {
                    sessions: vec![
                        WelcomeSession {
                            agent: ade_ui::AgentKind::Claude,
                            title: "fix/tasklist-cpu".into(),
                            folder: r"C:\work\sentinel-hub".into(),
                            age: "12 dk önce".into(),
                        },
                        WelcomeSession {
                            agent: ade_ui::AgentKind::Codex,
                            title: "ses-odağı".into(),
                            folder: r"C:\work\viola".into(),
                            age: "2 saat önce".into(),
                        },
                    ],
                    unexpected_close: false,
                },
                ..UiState::default()
            },
            ColorTheme::Mavi => {
                let mut st = ade_ui::sample::ui_state_picker_open();
                st.color_theme = variant;
                st
            }
            _ => {
                let mut st = ade_ui::sample::ui_state_code();
                st.color_theme = variant;
                st
            }
        };
        drop_state.drop_hover = true;
        render_png(
            &root,
            &theme,
            &drop_state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join(format!("drop_hint_{slug}_1x.png")),
        );
    }

    println!("FAZ 7.1 HEADLESS PREVIEWS DONE.");
}
