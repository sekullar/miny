//! Headless Phase 7 visual verification & measurement generator:
//! 1. Modal geometric centering PNGs + direct pixel-level center verification (±1 px across 1x/1.25x/2x/narrow)
//! 2. Hover + Press + Focus animation sprite-sheet PNG across diverse interactive controls
//! 3. All 6 color themes (`nane`, `mavi`, `pembe`, `kirmizi`, `siyah`, `beyaz`) 1x PNG sets + 2x PNGs
//! 4. Exact WCAG 2.1 AA contrast table printed for report verification

use std::{fs, path::{Path, PathBuf}};

use ade_core::{CpuPainter, Damage, DisplayList, FontFamily, Rect, TextAlign, Weight};
use ade_ui::{
    ColorTheme, HitTarget, MainContent, SettingsPanelData, Toast, ToastTone, UiMotionController,
    UiState, WelcomeSession, WindowLayout, compute_main_layout_with_dpi, contrast_ratio,
    dialogs::{
        compute_confirm_layout, compute_picker_layout, compute_settings_panel_layout,
        draw_picker_animated, draw_toast_animated,
    },
    primitives::{draw_text_centered, fill_rect},
    quota::draw_quota_board,
    render_main_with_terminal,
    sample::{McpPanelData, McpServerOption, ViewMode},
    sidebar::draw_sidebar_live,
    tabs::{draw_session_header, draw_tab_bar_live},
    theme::{
        FONT_SESSION_TITLE, FONT_SMALL, QUOTA_BOARD_H, QUOTA_BOARD_W, R_CARD, Theme, WINDOW_H,
        WINDOW_W,
    },
};

fn project_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn out_root(root: &Path) -> PathBuf {
    root.join("research/agy-ui12")
}

fn render_state_png(
    root: &Path,
    theme: &Theme,
    state: &UiState,
    logical_w: f32,
    logical_h: f32,
    dpi: f32,
    out_path: &Path,
) -> (CpuPainter, WindowLayout) {
    let phys_w = (logical_w * dpi).round() as u32;
    let phys_h = (logical_h * dpi).round() as u32;
    let mut painter = CpuPainter::new(phys_w, phys_h, dpi, root);
    ade_ui::warm_up_painter(&mut painter);
    let mut dl = DisplayList::default();
    let layout = render_main_with_terminal(
        &mut dl,
        &mut painter,
        theme,
        state,
        logical_w,
        logical_h,
        dpi,
        |_, _, _| {},
    );
    painter.render(&dl, &Damage::full(logical_w, logical_h));
    if let Some(parent) = out_path.parent() {
        fs::create_dir_all(parent).expect("create png parent dir");
    }
    painter.save_png(out_path).expect("save png");
    (painter, layout)
}

/// Measure actual modal card bounding box directly from rendered RGBA pixels by finding pixels
/// matching `theme.colors.bg_yuzey` (card fill) around the expected center scanlines!
fn measure_card_center_from_pixels(
    painter: &CpuPainter,
    expected_card: Rect,
    dpi: f32,
    card_bg: ade_core::Rgba,
) -> (f32, f32, u32, u32, u32, u32) {
    let pix = painter.pixels();
    let w = pix.width();
    let h = pix.height();
    let data = pix.data();
    let is_card = |x: u32, y: u32| -> bool {
        let i = ((y * w + x) * 4) as usize;
        let dr = (i32::from(data[i]) - i32::from(card_bg.0)).abs();
        let dg = (i32::from(data[i + 1]) - i32::from(card_bg.1)).abs();
        let db = (i32::from(data[i + 2]) - i32::from(card_bg.2)).abs();
        dr <= 2 && dg <= 2 && db <= 2
    };

    // Scan outward from inside the modal card to find the exact contiguous card edges
    // (avoiding unrelated scrim-blended chrome pixels far outside the modal).
    let probe_y = ((expected_card.y + 5.0) * dpi)
        .round()
        .clamp(0.0, (h - 1) as f32) as u32;
    let probe_x = ((expected_card.x + expected_card.w * 0.5) * dpi)
        .round()
        .clamp(0.0, (w - 1) as f32) as u32;
    let v_probe_x = ((expected_card.x + 5.0) * dpi)
        .round()
        .clamp(0.0, (w - 1) as f32) as u32;
    let mid_y = ((expected_card.y + expected_card.h * 0.5) * dpi)
        .round()
        .clamp(0.0, (h - 1) as f32) as u32;

    let mut min_x = probe_x;
    while min_x > 0 && is_card(min_x - 1, probe_y) {
        min_x -= 1;
    }
    let mut max_x = probe_x;
    while max_x + 1 < w && is_card(max_x + 1, probe_y) {
        max_x += 1;
    }

    // Walk up/down along the vertical card margin gutter (left inset 8 logical px = continuous card bg).
    let mut min_y = mid_y;
    while min_y > 0 && is_card(v_probe_x, min_y - 1) {
        min_y -= 1;
    }
    let mut max_y = mid_y;
    while max_y + 1 < h && is_card(v_probe_x, max_y + 1) {
        max_y += 1;
    }

    let cx = (min_x as f32 + max_x as f32 + 1.0) * 0.5;
    let cy = (min_y as f32 + max_y as f32 + 1.0) * 0.5;
    (cx, cy, min_x, max_x, min_y, max_y)
}

fn generate_modal_centering_proofs(root: &Path) {
    let dir = out_root(root).join("modals");
    fs::create_dir_all(&dir).expect("create modals dir");
    let theme = Theme::for_color_theme(ColorTheme::Nane);

    // 1. Exact user-reported window size 1919x1078 @ 1x with Picker + long Turkish Toast!
    let mut picker_state = ade_ui::sample::ui_state_picker_open();
    picker_state.toast = Some(Toast {
        title: "Ministür şimdilik Claude oturumlarında kullanılabilir".into(),
        body: Some("Code görünümü açık kaldı.".into()),
        tone: ToastTone::Info,
    });
    let mut confirm_state = ade_ui::sample::ui_state_confirm_dialog();
    confirm_state.toast = None;

    let mut settings_state = ade_ui::sample::ui_state_code();
    settings_state.settings_panel = Some(SettingsPanelData {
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
        quota_display_mode: ade_ui::QuotaDisplayMode::Used,
        ministur_mascots: false,
        scroll_speed_label: "1×".into(),
        can_decrease_scroll_speed: true,
        can_increase_scroll_speed: true,
        tools_installed: [true; 3],
        finish_sound: true,
        remote_enabled: false,
        remote_status: String::new(),
        remote_action: String::new(),
    });

    let mut mcp_state = ade_ui::sample::ui_state_code();
    mcp_state.mcp_panel = Some(McpPanelData {
        title: "MCP belleği".into(),
        session_name: "fix/tasklist-cpu".into(),
        subtitle: "Kaydet yalnızca bu oturumu --continue ile yeniler.".into(),
        servers: vec![
            McpServerOption {
                name: "filesystem".into(),
                detail: "stdio · npx.cmd".into(),
                ram_mb: 112,
                enabled: true,
                status: ade_ui::sample::McpServerStatus::Active,
            },
            McpServerOption {
                name: "github".into(),
                detail: "http · proje".into(),
                ram_mb: 240,
                enabled: false,
                status: ade_ui::sample::McpServerStatus::NotSelected,
            },
        ],
        save_btn: "Kaydet ve devam et".into(),
        cancel_btn: "Vazgeç".into(),
    });

    println!("=== MODAL PIXEL CENTER MEASUREMENTS ===");
    let checks: [(&str, &UiState, f32, f32, f32, &str); 7] = [
        ("picker_1919x1078_1x", &picker_state, 1919.0, 1078.0, 1.0, "picker"),
        ("picker_1280x720_1_25x", &picker_state, 1280.0, 720.0, 1.25, "picker"),
        ("picker_1440x900_1_5x", &picker_state, 1440.0, 900.0, 1.5, "picker"),
        ("picker_1600x960_2x", &picker_state, 1600.0, 960.0, 2.0, "picker"),
        ("picker_narrow_600x480_1x", &picker_state, 600.0, 480.0, 1.0, "picker"),
        ("confirm_1919x1078_1x", &confirm_state, 1919.0, 1078.0, 1.0, "confirm"),
        ("mcp_1919x1078_1x", &mcp_state, 1919.0, 1078.0, 1.0, "mcp"),
    ];
    for (name, st, w, h, dpi, kind) in checks {
        let out_p = dir.join(format!("{name}.png"));
        let (painter, layout) = render_state_png(root, &theme, st, w, h, dpi, &out_p);
        let expected_card = match kind {
            "picker" => compute_picker_layout(&layout, &st.picker).card,
            "confirm" => compute_confirm_layout(&layout, st.confirm.as_ref().unwrap()).card,
            "settings" => compute_settings_panel_layout(&layout).card,
            _ => ade_ui::hit_regions(&layout, st)
                .rect_of(&HitTarget::McpPanel)
                .unwrap(),
        };
        let (mcx, mcy, x0, x1, y0, y1) =
            measure_card_center_from_pixels(&painter, expected_card, dpi, theme.colors.bg_yuzey);
        let win_cx = painter.pixels().width() as f32 * 0.5;
        let win_cy = painter.pixels().height() as f32 * 0.5;
        let dx = (mcx - win_cx).abs();
        let dy = (mcy - win_cy).abs();
        println!(
            "MODAL {name}: win=({}x{}) win_center=({win_cx:.1},{win_cy:.1}) card_px=[{x0}..{x1}, {y0}..{y1}] card_center=({mcx:.1},{mcy:.1}) delta=({dx:.2}px, {dy:.2}px)",
            painter.pixels().width(),
            painter.pixels().height()
        );
        assert!(
            dx <= 1.0 && dy <= 1.0,
            "Modal {name} pixel center exceeded ±1 px: dx={dx:.2}, dy={dy:.2}"
        );
    }

    // Also measure Settings modal @ 1919x1078 1x
    {
        let out_p = dir.join("settings_1919x1078_1x.png");
        let (painter, layout) =
            render_state_png(root, &theme, &settings_state, 1919.0, 1078.0, 1.0, &out_p);
        let expected_card = compute_settings_panel_layout(&layout).card;
        let (mcx, mcy, x0, x1, y0, y1) =
            measure_card_center_from_pixels(&painter, expected_card, 1.0, theme.colors.bg_yuzey);
        let win_cx = painter.pixels().width() as f32 * 0.5;
        let win_cy = painter.pixels().height() as f32 * 0.5;
        let dx = (mcx - win_cx).abs();
        let dy = (mcy - win_cy).abs();
        println!(
            "MODAL settings_1919x1078_1x: win=(1919x1078) win_center=({win_cx:.1},{win_cy:.1}) card_px=[{x0}..{x1}, {y0}..{y1}] card_center=({mcx:.1},{mcy:.1}) delta=({dx:.2}px, {dy:.2}px)"
        );
        assert!(dx <= 1.0 && dy <= 1.0);
    }

    // Toast readability proof (standalone wide + narrow toast)
    {
        let mut toast_state = ade_ui::sample::ui_state_code();
        toast_state.toast = Some(Toast {
            title: "Ministür şimdilik Claude oturumlarında kullanılabilir".into(),
            body: Some("Code görünümü açık kaldı.".into()),
            tone: ToastTone::Info,
        });
        let out_p = dir.join("toast_readable_1x.png");
        let _ = render_state_png(root, &theme, &toast_state, 1600.0, 960.0, 1.0, &out_p);
    }
}

fn generate_hover_press_sprite_sheet(root: &Path) {
    let theme = Theme::for_color_theme(ColorTheme::Nane);
    let c = &theme.colors;
    let stages: [(&str, &str); 6] = [
        ("1 · Dinlenme (0 ms)", "rest"),
        ("2 · Hover Giriş (48 ms)", "hover_mid"),
        ("3 · Hover Tam (160 ms)", "hover_full"),
        ("4 · Mouse-Down Basılı", "press_down"),
        ("5 · Bırakma Geri Yay (32 ms)", "press_rebound"),
        ("6 · CursorLeft Sönüm (64 ms)", "leave_fade"),
    ];

    let col_w = 540.0_f32;
    let row_h = 560.0_f32;
    let cols = 3usize;
    let rows = 2usize;
    let sheet_w = 32.0 + (cols as f32) * (col_w + 16.0) + 16.0;
    let sheet_h = 68.0 + (rows as f32) * (row_h + 36.0);

    let mut painter = CpuPainter::new(sheet_w as u32, sheet_h as u32, 1.0, root);
    ade_ui::warm_up_painter(&mut painter);
    let mut dl = DisplayList {
        background: c.bg_zemin,
        commands: Vec::new(),
    };

    draw_text_centered(
        &mut dl,
        &mut painter,
        "Faz 7 · Etkileşimli Hover / Basma / Odak Sprite-Sheet (Başlat, Ajan Kartları, Yeni Oturum, Sekme, Toast)",
        24.0,
        18.0,
        28.0,
        FONT_SESSION_TITLE,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        None,
    );

    let mut base_picker = ade_ui::sample::ui_state_picker_open();
    base_picker.toast = Some(Toast {
        title: "Ministür şimdilik Claude oturumlarında kullanılabilir".into(),
        body: Some("Code görünümü açık kaldı.".into()),
        tone: ToastTone::Info,
    });

    for (idx, (label, stage)) in stages.iter().enumerate() {
        let col = idx % cols;
        let row = idx / cols;
        let ox = 24.0 + (col as f32) * (col_w + 16.0);
        let oy = 64.0 + (row as f32) * (row_h + 36.0);

        let mut st = base_picker.clone();
        let mut ctrl = UiMotionController::new(false);
        ctrl.sync_targets(&st);
        for _ in 0..80 {
            ctrl.advance(0.016);
        }

        let dummy_r = Rect::new(0.0, 0.0, 100.0, 36.0);
        match *stage {
            "rest" => {}
            "hover_mid" => {
                ctrl.set_pointer_hover(Some(HitTarget::PickerStart), Some(dummy_r), &st);
                ctrl.advance(0.048);
                ctrl.apply_to_ui(&mut st);
                // Also animate secondary controls simultaneously for visual showcase
                let mut c2 = ctrl.clone();
                c2.set_pointer_hover(Some(HitTarget::PickerAgent(1)), Some(dummy_r), &st);
                c2.advance(0.048);
                let mut st2 = st.clone();
                c2.apply_to_ui(&mut st2);
                if let Some(v) = st2.motion.interactive.get(&HitTarget::PickerAgent(1)).copied() {
                    st.motion.interactive.insert(HitTarget::PickerAgent(1), v);
                }
            }
            "hover_full" => {
                for tgt in [
                    HitTarget::PickerStart,
                    HitTarget::PickerAgent(1),
                    HitTarget::NewSession,
                    HitTarget::TabClose(0),
                    HitTarget::Toast,
                ] {
                    let mut c_one = UiMotionController::new(false);
                    c_one.sync_targets(&st);
                    for _ in 0..60 {
                        c_one.advance(0.016);
                    }
                    c_one.set_pointer_hover(Some(tgt.clone()), Some(dummy_r), &st);
                    c_one.advance(0.160);
                    let mut tmp = st.clone();
                    c_one.apply_to_ui(&mut tmp);
                    if let Some(im) = tmp.motion.interactive.get(&tgt).copied() {
                        st.motion.interactive.insert(tgt, im);
                    }
                }
            }
            "press_down" => {
                for tgt in [
                    HitTarget::PickerStart,
                    HitTarget::PickerAgent(1),
                    HitTarget::NewSession,
                    HitTarget::TabClose(0),
                    HitTarget::Toast,
                ] {
                    let mut c_one = UiMotionController::new(false);
                    c_one.sync_targets(&st);
                    for _ in 0..60 {
                        c_one.advance(0.016);
                    }
                    c_one.set_pointer_hover(Some(tgt.clone()), Some(dummy_r), &st);
                    c_one.set_pointer_pressed(Some(tgt.clone()), Some(dummy_r), &st);
                    c_one.advance(0.160);
                    let mut tmp = st.clone();
                    c_one.apply_to_ui(&mut tmp);
                    if let Some(im) = tmp.motion.interactive.get(&tgt).copied() {
                        st.motion.interactive.insert(tgt, im);
                    }
                }
            }
            "press_rebound" => {
                for tgt in [
                    HitTarget::PickerStart,
                    HitTarget::PickerAgent(1),
                    HitTarget::NewSession,
                    HitTarget::TabClose(0),
                    HitTarget::Toast,
                ] {
                    let mut c_one = UiMotionController::new(false);
                    c_one.sync_targets(&st);
                    for _ in 0..60 {
                        c_one.advance(0.016);
                    }
                    c_one.set_pointer_hover(Some(tgt.clone()), Some(dummy_r), &st);
                    c_one.set_pointer_pressed(Some(tgt.clone()), Some(dummy_r), &st);
                    c_one.advance(0.160);
                    c_one.set_pointer_pressed(None, None, &st);
                    c_one.advance(0.032);
                    let mut tmp = st.clone();
                    c_one.apply_to_ui(&mut tmp);
                    if let Some(im) = tmp.motion.interactive.get(&tgt).copied() {
                        st.motion.interactive.insert(tgt, im);
                    }
                }
            }
            "leave_fade" => {
                for tgt in [
                    HitTarget::PickerStart,
                    HitTarget::PickerAgent(1),
                    HitTarget::NewSession,
                    HitTarget::TabClose(0),
                    HitTarget::Toast,
                ] {
                    let mut c_one = UiMotionController::new(false);
                    c_one.sync_targets(&st);
                    for _ in 0..60 {
                        c_one.advance(0.016);
                    }
                    c_one.set_pointer_hover(Some(tgt.clone()), Some(dummy_r), &st);
                    c_one.advance(0.160);
                    c_one.clear_pointer(&st);
                    c_one.advance(0.064);
                    let mut tmp = st.clone();
                    c_one.apply_to_ui(&mut tmp);
                    if let Some(im) = tmp.motion.interactive.get(&tgt).copied() {
                        st.motion.interactive.insert(tgt, im);
                    }
                }
            }
            _ => {}
        }

        let start_im = st.motion.interaction(&HitTarget::PickerStart);
        let header_lbl = format!(
            "{label}  (h={:.2}, p={:.2})",
            start_im.hover, start_im.press
        );
        draw_text_centered(
            &mut dl,
            &mut painter,
            &header_lbl,
            ox,
            oy - 22.0,
            18.0,
            FONT_SMALL,
            FontFamily::Mono,
            Weight::Bold,
            c.accent_nane,
            TextAlign::Left,
            None,
        );

        let tile = Rect::new(ox, oy, col_w, row_h);
        fill_rect(&mut dl, tile, c.bg_panel, R_CARD);
        dl.push(ade_core::Command::PushClip(tile));

        // Top strip: mini tab bar + session header inside tile
        let tb_rect = Rect::new(ox + 12.0, oy + 10.0, col_w - 24.0, 40.0);
        draw_tab_bar_live(&mut dl, &mut painter, &theme, tb_rect, &st);
        let hdr_rect = Rect::new(ox + 12.0, oy + 54.0, col_w - 24.0, 32.0);
        let hdr = st.resolved_header();
        draw_session_header(&mut dl, &mut painter, &theme, hdr_rect, &hdr);

        // Mini centered Picker inside tile (shifted into tile coords)
        let mut sub_layout = WindowLayout::compute(col_w, 390.0, 0.0, None);
        // Translate modal layout inside tile via custom WindowLayout offset workaround:
        // render picker into sub_dl then translate all commands by (ox, oy + 92)
        let mut sub_dl = DisplayList::default();
        draw_picker_animated(
            &mut sub_dl,
            &mut painter,
            &theme,
            &sub_layout,
            &st.picker,
            Some(&st.motion),
        );
        // Drop backdrop scrim at index 0 so our panel background stays clean
        for cmd in sub_dl.commands.into_iter().skip(1) {
            dl.push(translate_cmd(cmd, ox, oy + 82.0));
        }

        // Bottom toast inside tile
        sub_layout.content = Rect::new(ox + 12.0, oy + 468.0, col_w - 24.0, 82.0);
        sub_layout.quota_strip = Rect::new(ox + 12.0, oy + row_h - 4.0, col_w - 24.0, 4.0);
        draw_toast_animated(
            &mut dl,
            &mut painter,
            &theme,
            &sub_layout,
            st.toast.as_ref().unwrap(),
            Some(&st.motion),
        );

        // Also show "+ Yeni oturum" button via sidebar snippet on left if needed (unused helper check)
        let _ = draw_sidebar_live;

        dl.push(ade_core::Command::PopClip);
    }

    painter.render(&dl, &Damage::full(sheet_w, sheet_h));
    let out = out_root(root).join("anim_hover_press_sheet.png");
    painter.save_png(&out).expect("save hover/press sheet");
    println!("Wrote {}", out.display());
}

fn translate_cmd(mut cmd: ade_core::Command, dx: f32, dy: f32) -> ade_core::Command {
    use ade_core::Command;
    match &mut cmd {
        Command::Rect { rect, .. } | Command::GradientRect { rect, .. } => {
            rect.x += dx;
            rect.y += dy;
        }
        Command::Line { x1, y1, x2, y2, .. } => {
            *x1 += dx;
            *y1 += dy;
            *x2 += dx;
            *y2 += dy;
        }
        Command::Ring { cx, cy, .. } => {
            *cx += dx;
            *cy += dy;
        }
        Command::Text { x, y, .. } | Command::Icon { x, y, .. } => {
            *x += dx;
            *y += dy;
        }
        Command::PushClip(r) => {
            r.x += dx;
            r.y += dy;
        }
        _ => {}
    }
    cmd
}

fn generate_all_theme_pngs(root: &Path) {
    let themes_dir = out_root(root).join("themes");

    for variant in ColorTheme::ALL {
        let theme = Theme::for_color_theme(variant);
        let dir = themes_dir.join(variant.slug());
        fs::create_dir_all(&dir).expect("create theme dir");

        // 1. Main Code screen
        let mut code_state = ade_ui::sample::ui_state_code();
        code_state.color_theme = variant;
        code_state.active_mcp_count = Some(2);
        render_state_png(
            root,
            &theme,
            &code_state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join("01_main_code_1x.png"),
        );

        // 2. Ministür screen
        let mut min_state = ade_ui::sample::ui_state_ministur();
        min_state.color_theme = variant;
        render_state_png(
            root,
            &theme,
            &min_state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join("02_ministur_1x.png"),
        );

        // 3. Welcome screen
        let welcome_state = UiState {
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
        };
        render_state_png(
            root,
            &theme,
            &welcome_state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join("03_welcome_1x.png"),
        );

        // 4. Centered "Yeni oturum" Picker modal + readable toast
        let mut picker_state = ade_ui::sample::ui_state_picker_open();
        picker_state.color_theme = variant;
        picker_state.toast = Some(Toast {
            title: "Ministür şimdilik Claude oturumlarında kullanılabilir".into(),
            body: Some("Code görünümü açık kaldı.".into()),
            tone: ToastTone::Info,
        });
        render_state_png(
            root,
            &theme,
            &picker_state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join("04_picker_1x.png"),
        );

        // 5. Quota states board
        {
            let mut painter = CpuPainter::new(QUOTA_BOARD_W as u32, QUOTA_BOARD_H as u32, 1.0, root);
            ade_ui::warm_up_painter(&mut painter);
            let mut dl = DisplayList {
                background: theme.colors.bg_zemin,
                ..Default::default()
            };
            draw_quota_board(
                &mut dl,
                &mut painter,
                &theme,
                QUOTA_BOARD_W,
                &ade_ui::sample::quota_all_scenarios(),
            );
            painter.render(&dl, &Damage::full(QUOTA_BOARD_W, QUOTA_BOARD_H));
            painter
                .save_png(dir.join("05_quota_states_1x.png"))
                .expect("save quota board");
        }

        // 6. Settings panel modal (showing active color theme swatch!)
        let mut settings_state = ade_ui::sample::ui_state_code();
        settings_state.color_theme = variant;
        settings_state.settings_panel = Some(SettingsPanelData {
            view_mode: ViewMode::Code,
            color_theme: variant,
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
            quota_display_mode: ade_ui::QuotaDisplayMode::Used,
            ministur_mascots: false,
            scroll_speed_label: "1×".into(),
            can_decrease_scroll_speed: true,
            can_increase_scroll_speed: true,
            tools_installed: [true; 3],
            finish_sound: true,
            remote_enabled: false,
            remote_status: String::new(),
            remote_action: String::new(),
        });
        render_state_png(
            root,
            &theme,
            &settings_state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join("06_settings_1x.png"),
        );

        // 2x HiDPI renders for Beyaz, Siyah, and Mavi (brief asks >= 2 themes at 2x)
        if matches!(variant, ColorTheme::Beyaz | ColorTheme::Siyah | ColorTheme::Mavi) {
            render_state_png(
                root,
                &theme,
                &code_state,
                WINDOW_W,
                WINDOW_H,
                2.0,
                &dir.join("01_main_code_2x.png"),
            );
            render_state_png(
                root,
                &theme,
                &settings_state,
                WINDOW_W,
                WINDOW_H,
                2.0,
                &dir.join("06_settings_2x.png"),
            );
        }

        let _ = compute_main_layout_with_dpi;
        println!("Generated theme set: {}", dir.display());
    }
}

fn print_wcag_contrast_table() {
    println!("=== WCAG 2.1 AA CONTRAST TABLE (ALL 6 THEMES) ===");
    println!(
        "| Tema | baslik/zemin | govde/zemin | soluk/yuzey | en_soluk/zemin | vurgu/zemin | vurgu_btn | hata/hata_bg | uyari/zemin | badge/vurgu | codex/zemin | term_fg/bg |"
    );
    for variant in ColorTheme::ALL {
        let c = Theme::for_color_theme(variant).colors;
        println!(
            "| {} | {:.2}:1 | {:.2}:1 | {:.2}:1 | {:.2}:1 | {:.2}:1 | {:.2}:1 | {:.2}:1 | {:.2}:1 | {:.2}:1 | {:.2}:1 | {:.2}:1 |",
            variant.label(),
            contrast_ratio(c.text_baslik, c.bg_zemin),
            contrast_ratio(c.text_govde, c.bg_zemin),
            contrast_ratio(c.text_soluk, c.bg_yuzey),
            contrast_ratio(c.text_en_soluk, c.bg_zemin),
            contrast_ratio(c.accent_nane, c.bg_zemin),
            contrast_ratio(c.accent_nane_acik, c.accent_nane_zemin),
            contrast_ratio(c.err_gul, c.err_gul_zemin),
            contrast_ratio(c.warn_kehribar, c.bg_zemin),
            contrast_ratio(c.badge_ustu, c.accent_nane),
            contrast_ratio(c.brand_codex, c.bg_zemin),
            contrast_ratio(c.terminal.fg, c.terminal.bg),
        );
    }
}

fn main() {
    let root = project_root();
    print_wcag_contrast_table();
    generate_modal_centering_proofs(&root);
    generate_hover_press_sprite_sheet(&root);
    generate_all_theme_pngs(&root);
    println!("FAZ 7 HEADLESS PREVIEWS DONE.");
}
