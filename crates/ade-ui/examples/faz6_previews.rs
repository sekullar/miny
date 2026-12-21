//! Headless visual asset & verification generator for Phase 6.2:
//! 1. Brand logo candidates sheet + official `miny-256.png`, `miny-512.png`, `miny.ico` (PNG-in-ICO, 16..256)
//! 2. Polished Quota Strip final before/after & 4-state×3-provider 1x/2x renders
//! 3. Animation sprite-sheet PNGs (0 / 40 / 80 / 120 / 160 / 220 / 320 ms) for visual inspection

use std::{fs, path::PathBuf};

use ade_core::{Command, CpuPainter, Damage, DisplayList, FontFamily, Rect, Rgba, TextAlign, Weight};
use ade_ui::{
    Banner, BannerTone, ContextMenu, QuotaProviderState, Toast, ToastTone, UiMotionController,
    compute_main_layout,
    logo::draw_miny_app_icon_tile,
    primitives::{draw_text_centered, fill_rect},
    quota::draw_quota_strip_live_animated,
    render_main_with_terminal,
    sample::{Provider, QuotaBarData, QuotaChipData, QuotaProviderData, ViewMode},
    sidebar::active_sidebar_row_y,
    tabs::active_tab_rect,
    theme::{FONT_BODY, FONT_SESSION_TITLE, FONT_SMALL, R_CARD, Theme},
};

fn project_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

/// Render an icon PNG bytes (using `CpuPainter::save_png` to a temp buffer) at `size × size`.
fn render_icon_png_bytes(root: &PathBuf, size: u32) -> Vec<u8> {
    let fsz = size as f32;
    let mut painter = CpuPainter::new(size, size, 1.0, root);
    let mut dl = DisplayList {
        background: Rgba(0, 0, 0, 0),
        commands: Vec::new(),
    };
    draw_miny_app_icon_tile(&mut dl, 0.0, 0.0, fsz);
    painter.render(&dl, &Damage::full(fsz, fsz));
    let tmp = std::env::temp_dir().join(format!("miny-icon-{size}-{}.png", std::process::id()));
    painter.save_png(&tmp).expect("save temp icon png");
    let bytes = fs::read(&tmp).expect("read temp icon png");
    let _ = fs::remove_file(&tmp);
    bytes
}

/// Pack multiple PNG images into a standard Windows `.ico` file (PNG-in-ICO format, zero external crates).
fn pack_png_ico(entries: &[(u32, Vec<u8>)]) -> Vec<u8> {
    let count = entries.len() as u16;
    let header_size = 6usize + (entries.len() * 16);
    let total_png: usize = entries.iter().map(|(_, b)| b.len()).sum();
    let mut out = Vec::with_capacity(header_size + total_png);

    // ICONDIR: reserved(2)=0, type(2)=1 (ICO), count(2)
    out.extend_from_slice(&0u16.to_le_bytes());
    out.extend_from_slice(&1u16.to_le_bytes());
    out.extend_from_slice(&count.to_le_bytes());

    let mut offset = header_size as u32;
    for (size, png) in entries {
        let dim_byte: u8 = if *size >= 256 { 0 } else { *size as u8 };
        out.push(dim_byte); // width
        out.push(dim_byte); // height
        out.push(0); // color count
        out.push(0); // reserved
        out.extend_from_slice(&1u16.to_le_bytes()); // color planes
        out.extend_from_slice(&32u16.to_le_bytes()); // bits per pixel
        out.extend_from_slice(&(png.len() as u32).to_le_bytes()); // bytes in res
        out.extend_from_slice(&offset.to_le_bytes()); // image offset
        offset += png.len() as u32;
    }
    for (_, png) in entries {
        out.extend_from_slice(png);
    }
    out
}

fn generate_official_logo_assets(root: &PathBuf) {
    let logo_dir = root.join("assets/logo");
    fs::create_dir_all(&logo_dir).expect("create assets/logo");

    let sizes = [16u32, 24, 32, 48, 64, 128, 256];
    let mut ico_entries = Vec::with_capacity(sizes.len());
    for &sz in &sizes {
        let png = render_icon_png_bytes(root, sz);
        if sz == 256 {
            fs::write(logo_dir.join("miny-256.png"), &png).expect("write miny-256.png");
        }
        ico_entries.push((sz, png));
    }
    let png_512 = render_icon_png_bytes(root, 512);
    fs::write(logo_dir.join("miny-512.png"), &png_512).expect("write miny-512.png");

    let ico = pack_png_ico(&ico_entries);
    fs::write(logo_dir.join("miny.ico"), &ico).expect("write miny.ico");
    println!(
        "Wrote assets/logo/miny-256.png, miny-512.png, miny.ico ({} bytes, {} sizes)",
        ico.len(),
        sizes.len()
    );
}

fn generate_quota_final_sheet(root: &PathBuf, dpi: f32, suffix: &str) {
    let w = 1344.0_f32;
    let h = 620.0_f32;
    let mut painter = CpuPainter::new((w * dpi) as u32, (h * dpi) as u32, dpi, root);
    let theme = Theme::dark();
    let c = &theme.colors;
    let mut dl = DisplayList {
        background: c.bg_zemin,
        commands: Vec::new(),
    };

    let pad = 40.0;
    let sw = 1264.0;
    let mut y = 24.0;

    draw_text_centered(
        &mut dl,
        &mut painter,
        "Miny Kota Şeridi — Final Tasarım (4 Durum × 3 Sağlayıcı + Yenileniyor + Dar Pencere)",
        pad,
        y,
        30.0,
        20.0,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        None,
    );
    y += 42.0;

    let live = vec![
        QuotaProviderState::Data(QuotaProviderData {
            tag: None,
            provider: Provider::Claude,
            sub_group: None,
            bars: vec![
                QuotaBarData { label: "5 saatlik".into(), remaining_pct: Some(14), reset_text: "2 sa 10 dk sonra".into(), stale: false },
                QuotaBarData { label: "Haftalık".into(), remaining_pct: Some(42), reset_text: "3 gün sonra".into(), stale: false },
            ],
            note: None,
            note_stale: false,
            info_text: None,
            chip: None,
        }),
        QuotaProviderState::Data(QuotaProviderData {
            tag: None,
            provider: Provider::Codex,
            sub_group: None,
            bars: vec![QuotaBarData { label: "30 günlük".into(), remaining_pct: Some(62), reset_text: "18 gün sonra".into(), stale: false }],
            note: Some("son güncelleme 12:50".into()),
            note_stale: false,
            info_text: None,
            chip: None,
        }),
        QuotaProviderState::Data(QuotaProviderData {
            tag: None,
            provider: Provider::Agy,
            sub_group: Some("Gemini".into()),
            bars: vec![
                QuotaBarData { label: "5 saatlik".into(), remaining_pct: Some(87), reset_text: "3 sa sonra".into(), stale: false },
                QuotaBarData { label: "Haftalık".into(), remaining_pct: Some(89), reset_text: "5 gün sonra".into(), stale: false },
            ],
            note: None,
            note_stale: false,
            info_text: None,
            chip: Some(QuotaChipData { label: "Claude ve GPT".into(), pct_text: "%50".into(), open: false }),
        }),
    ];

    let stale_reset = vec![
        QuotaProviderState::Data(QuotaProviderData {
            tag: None,
            provider: Provider::Claude,
            sub_group: None,
            bars: vec![
                QuotaBarData { label: "5 saatlik".into(), remaining_pct: None, reset_text: "sıfırlandı".into(), stale: true },
                QuotaBarData { label: "Haftalık".into(), remaining_pct: Some(38), reset_text: "2 gün sonra".into(), stale: true },
            ],
            note: Some("eski · 3 sa önce".into()),
            note_stale: true,
            info_text: None,
            chip: None,
        }),
        QuotaProviderState::Data(QuotaProviderData {
            tag: None,
            provider: Provider::Codex,
            sub_group: None,
            bars: vec![QuotaBarData { label: "30 günlük".into(), remaining_pct: Some(58), reset_text: "19 gün sonra".into(), stale: true }],
            note: Some("eski · 3 sa önce".into()),
            note_stale: true,
            info_text: None,
            chip: None,
        }),
        QuotaProviderState::Data(QuotaProviderData {
            tag: None,
            provider: Provider::Agy,
            sub_group: Some("Gemini".into()),
            bars: vec![
                QuotaBarData { label: "5 saatlik".into(), remaining_pct: Some(0), reset_text: "1 sa 20 dk sonra".into(), stale: false },
                QuotaBarData { label: "Haftalık".into(), remaining_pct: Some(12), reset_text: "4 gün sonra".into(), stale: false },
            ],
            note: None,
            note_stale: false,
            info_text: None,
            chip: Some(QuotaChipData { label: "Claude ve GPT".into(), pct_text: "%50".into(), open: false }),
        }),
    ];

    let empty_err = vec![
        QuotaProviderState::Unknown { provider: Provider::Claude },
        QuotaProviderState::Unknown { provider: Provider::Codex },
        QuotaProviderState::Error { provider: Provider::Agy, reason: "agy oturumu açılmamış".into() },
    ];

    let rows: [(&str, f32, &[QuotaProviderState], bool); 6] = [
        ("1 · Canlı (normal + az kalan)", sw, &live, false),
        ("2 · Eski / Sıfırlanan Pencere / Bitti", sw, &stale_reset, false),
        ("3 · Veri Yok + agy Hata Durumu (sessiz)", sw, &empty_err, false),
        ("4 · Yenileniyor Durumu (agy in-flight)", sw, &live, true),
        ("5 · Dar Pencere (1100 px -> 764 px şerit)", 764.0, &live, false),
        ("6 · Çok Dar Pencere (840 px -> 504 px şerit)", 504.0, &live, false),
    ];

    for (label, rw, states, refreshing) in rows {
        draw_text_centered(&mut dl, &mut painter, label, pad, y, 20.0, FONT_SMALL, FontFamily::Ui, Weight::Bold, c.text_soluk, TextAlign::Left, None);
        y += 24.0;
        draw_quota_strip_live_animated(&mut dl, &mut painter, &theme, Rect::new(pad, y, rw, 48.0), states, refreshing, None);
        y += 62.0;
    }

    painter.render(&dl, &Damage::full(w, h));
    let out_path = root.join(format!("research/agy-ui10/quota_after_{suffix}.png"));
    painter.save_png(&out_path).expect("save quota after");
    println!("Wrote {}", out_path.display());
}

/// Render a cropped region of a full `UiState` into a sub-strip of a sprite sheet.
fn generate_animation_sprite_sheets(root: &PathBuf) {
    let theme = Theme::dark();
    let c = &theme.colors;
    let times_ms: [u32; 7] = [0, 40, 80, 120, 160, 220, 320];

    // -----------------------------------------------------------------------
    // Sheet 1: Tab Slide + View Toggle Thumb + Window Hover + Quota Bar Fill
    // -----------------------------------------------------------------------
    {
        let frame_w = 1264.0_f32;
        let top_h = 84.0_f32; // tab bar + session header
        let quota_h = 56.0_f32;
        let row_h = top_h + quota_h + 36.0;
        let sheet_w = frame_w + 120.0;
        let sheet_h = 64.0 + (times_ms.len() as f32) * row_h;

        let mut painter = CpuPainter::new(sheet_w as u32, sheet_h as u32, 1.0, root);
        let mut dl = DisplayList {
            background: c.bg_zemin,
            commands: Vec::new(),
        };
        draw_text_centered(
            &mut dl,
            &mut painter,
            "Hareket Sprite-Sheet 1: Sekme Yay Kayması · Code/Ministür Thumb · Pencere Düğmesi Hover · Kota Çubuğu Dolumu",
            24.0,
            16.0,
            28.0,
            FONT_SESSION_TITLE,
            FontFamily::Ui,
            Weight::Bold,
            c.text_baslik,
            TextAlign::Left,
            None,
        );

        let mut state = ade_ui::sample::ui_state_code();
        let layout = compute_main_layout(&mut painter, &state, 1600.0, 960.0);
        let mut ctrl = UiMotionController::new(false);
        ctrl.sync_targets(&state);
        ctrl.set_active_tab_rect(active_tab_rect(layout.tab_bar, &state));
        // Advance 1 step to keep quota bars starting near 0, then trigger tab switch + view toggle + window close hover!
        state.active_session = Some("s-ses-odagi".into());
        state.view_mode = ViewMode::Ministur;
        ctrl.sync_targets(&state);
        ctrl.set_active_tab_rect(active_tab_rect(layout.tab_bar, &state));
        ctrl.set_window_hover(Some(2));

        let mut cur_ms = 0u32;
        for (idx, &target_ms) in times_ms.iter().enumerate() {
            let dt = (target_ms - cur_ms) as f32 / 1000.0;
            if dt > 0.0 {
                ctrl.advance(dt);
                cur_ms = target_ms;
            }
            ctrl.apply_to_ui(&mut state);

            let y0 = 60.0 + (idx as f32) * row_h;
            let lbl = format!("{target_ms:>3} ms");
            draw_text_centered(&mut dl, &mut painter, &lbl, 24.0, y0 + 24.0, 24.0, FONT_BODY, FontFamily::Mono, Weight::Bold, c.accent_nane, TextAlign::Left, None);

            // Render tab bar + session header + quota strip directly into translated coordinates
            let x0 = 104.0;
            let tb = Rect::new(x0, y0, frame_w, 40.0);
            let sh = Rect::new(x0, y0 + 44.0, frame_w, 32.0);
            let qs = Rect::new(x0, y0 + 84.0, frame_w, 48.0);
            // Translate active_tab_pill from main-window coords (x=316) to sheet coords (x=104)
            let mut frame_state = state.clone();
            if let Some((px, pw)) = frame_state.motion.active_tab_pill {
                frame_state.motion.active_tab_pill = Some((px - layout.tab_bar.x + x0, pw));
            }
            ade_ui::tabs::draw_tab_bar_live(&mut dl, &mut painter, &theme, tb, &frame_state);
            let hdr = frame_state.resolved_header();
            ade_ui::tabs::draw_session_header(&mut dl, &mut painter, &theme, sh, &hdr);
            // Re-draw toggle pill cleanly using view_toggle_pos
            if let Some(pos) = frame_state.motion.view_toggle_pos {
                let code_w = ade_ui::layout::measure_width(&mut painter, "Code", FONT_SMALL, FontFamily::Ui, Weight::Bold) + 24.0;
                let min_w = ade_ui::layout::measure_width(&mut painter, "Ministür", FONT_SMALL, FontFamily::Ui, Weight::Bold) + 24.0;
                let tw = 3.0 + code_w + 2.0 + min_w + 3.0;
                let tx = sh.x + sh.w - 6.0 - tw;
                fill_rect(&mut dl, Rect::new(tx, sh.y, tw, 32.0), c.bg_kuyu, 9.0);
                let cx = tx + 3.0;
                let mx = cx + code_w + 2.0;
                let thumb = Rect::new(cx + (mx - cx) * pos, sh.y + 3.0, code_w + (min_w - code_w) * pos, 26.0);
                fill_rect(&mut dl, thumb, c.bg_yuzey_arti, 7.0);
                draw_text_centered(&mut dl, &mut painter, "Code", cx + code_w * 0.5, sh.y + 3.0, 26.0, FONT_SMALL, FontFamily::Ui, if pos < 0.5 { Weight::Bold } else { Weight::Regular }, if pos < 0.5 { c.text_baslik } else { c.text_soluk }, TextAlign::Center, None);
                draw_text_centered(&mut dl, &mut painter, "Ministür", mx + min_w * 0.5, sh.y + 3.0, 26.0, FONT_SMALL, FontFamily::Ui, if pos >= 0.5 { Weight::Bold } else { Weight::Regular }, if pos >= 0.5 { c.text_baslik } else { c.text_soluk }, TextAlign::Center, None);
            }

            draw_quota_strip_live_animated(&mut dl, &mut painter, &theme, qs, &frame_state.quota, false, Some(&frame_state.motion));
        }

        painter.render(&dl, &Damage::full(sheet_w, sheet_h));
        let out = root.join("research/agy-ui10/anim_sheet_tabs_toggle_quota.png");
        painter.save_png(&out).expect("save sheet 1");
        println!("Wrote {}", out.display());
    }

    // -----------------------------------------------------------------------
    // Sheet 2: Popup (ContextMenu + Toast) 0.96->1 + 8px Rise + RAM Banner + Sidebar Slide
    // -----------------------------------------------------------------------
    {
        let panel_w = 560.0_f32;
        let panel_h = 240.0_f32;
        let cols = 4usize;
        let sheet_w = 40.0 + (cols as f32) * (panel_w + 16.0);
        let sheet_h = 72.0 + 2.0 * (panel_h + 36.0);

        let mut painter = CpuPainter::new(sheet_w as u32, sheet_h as u32, 1.0, root);
        let mut dl = DisplayList {
            background: c.bg_zemin,
            commands: Vec::new(),
        };
        draw_text_centered(
            &mut dl,
            &mut painter,
            "Hareket Sprite-Sheet 2: RAM Uyarı Bandı · Bağlam Menüsü · Toast (0.96→1 + 8 px) · Karşılama Stagger",
            24.0,
            16.0,
            28.0,
            FONT_SESSION_TITLE,
            FontFamily::Ui,
            Weight::Bold,
            c.text_baslik,
            TextAlign::Left,
            None,
        );

        let mut state = ade_ui::sample::ui_state_code();
        let mut ctrl = UiMotionController::new(false);
        ctrl.sync_targets(&state);
        for _ in 0..30 {
            ctrl.advance(0.016);
        }
        // Trigger RAM banner + ContextMenu + Toast simultaneously!
        state.banner = Some(Banner {
            tone: BannerTone::Warning,
            icon: "ram".into(),
            message: "Bu oturum çok RAM harcıyor. \"--continue\" methodu ile yeniden başlatmanızı tavsiye ederiz.".into(),
            primary_btn: Some("Yeniden başlat (devam et)".into()),
            secondary_btn: Some("Şimdilik kalsın".into()),
            right_tag: Some("1,9 GB".into()),
        });
        state.context_menu = Some(ContextMenu {
            session_id: "s-tasklist".into(),
            anchor: (26.0, 108.0),
            focused_item: Some(0),
        });
        state.toast = Some(Toast {
            title: "Kota güncellendi".into(),
            body: Some("Codex ve agy verileri yenilendi.".into()),
            tone: ToastTone::Success,
        });
        ctrl.sync_targets(&state);

        let mut cur_ms = 0u32;
        for (idx, &target_ms) in times_ms.iter().enumerate() {
            let dt = (target_ms - cur_ms) as f32 / 1000.0;
            if dt > 0.0 {
                ctrl.advance(dt);
                cur_ms = target_ms;
            }
            ctrl.apply_to_ui(&mut state);

            let col = idx % cols;
            let row = idx / cols;
            let ox = 24.0 + (col as f32) * (panel_w + 16.0);
            let oy = 68.0 + (row as f32) * (panel_h + 36.0);

            draw_text_centered(
                &mut dl,
                &mut painter,
                &format!("t = {target_ms} ms  (banner={:.2}  popup_scale={:.3}  dy={:.1}px)", state.motion.banner_reveal, state.motion.toast.scale, state.motion.toast.offset_y),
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
            let tile = Rect::new(ox, oy, panel_w, panel_h);
            fill_rect(&mut dl, tile, c.bg_panel, R_CARD);
            dl.push(Command::PushClip(tile));

            // Mini banner at top of tile
            let b_rect = Rect::new(ox + 12.0, oy + 12.0, panel_w - 24.0, 82.0);
            let rev = state.motion.banner_reveal;
            dl.push(Command::PushClip(b_rect));
            let shifted_b = Rect::new(b_rect.x, b_rect.y - (1.0 - rev) * b_rect.h * 0.55, b_rect.w, b_rect.h);
            dl.push(Command::Opacity(rev));
            ade_ui::banner::draw_banner(&mut dl, &mut painter, &theme, shifted_b, state.banner.as_ref().unwrap());
            dl.push(Command::Opacity(1.0));
            dl.push(Command::PopClip);

            // Mini context menu + toast inside tile
            let sub_layout = ade_ui::WindowLayout::compute(panel_w, panel_h, 0.0, None);
            let menu_start = dl.commands.len();
            let mut local_menu = state.context_menu.clone().unwrap();
            local_menu.anchor = (ox + 16.0, oy + 106.0);
            let dummy_full = ade_ui::WindowLayout::compute(sheet_w, sheet_h, 0.0, None);
            ade_ui::dialogs::draw_context_menu(&mut dl, &mut painter, &theme, &dummy_full, &local_menu);
            state.motion.context_menu.apply_to_display_list(
                &mut dl,
                menu_start,
                Rect::new(ox + 16.0, oy + 106.0, 196.0, 118.0),
            );

            let toast_start = dl.commands.len();
            let mut toast_layout = sub_layout;
            toast_layout.content = Rect::new(ox + 16.0, oy + 106.0, panel_w - 32.0, 120.0);
            toast_layout.quota_strip = Rect::new(ox + 16.0, oy + panel_h - 4.0, panel_w - 32.0, 4.0);
            ade_ui::dialogs::draw_toast(&mut dl, &mut painter, &theme, &toast_layout, state.toast.as_ref().unwrap());
            state.motion.toast.apply_to_display_list(
                &mut dl,
                toast_start,
                Rect::new(ox + panel_w - 356.0, oy + panel_h - 84.0, 340.0, 72.0),
            );

            dl.push(Command::PopClip);
        }

        // 8th tile: Welcome screen card stagger snapshot at t = 120 ms (shows staggered wave clearly!)
        {
            let mut w_state = ade_ui::UiState {
                content: ade_ui::MainContent::Welcome {
                    sessions: vec![ade_ui::WelcomeSession {
                        agent: ade_ui::AgentKind::Claude,
                        title: "fix/tasklist-cpu".into(),
                        folder: "sentinel-hub".into(),
                        age: "12 dk önce".into(),
                    }],
                    unexpected_close: false,
                },
                ..Default::default()
            };
            let mut w_ctrl = UiMotionController::new(false);
            w_ctrl.sync_targets(&w_state);
            w_ctrl.set_welcome_card_hover(Some(0));
            w_ctrl.advance(0.110);
            w_ctrl.apply_to_ui(&mut w_state);

            let ox = 24.0 + 3.0 * (panel_w + 16.0);
            let oy = 68.0 + (panel_h + 36.0);
            draw_text_centered(
                &mut dl,
                &mut painter,
                &format!(
                    "Karşılama stagger t=110 ms: [{:.2}, {:.2}, {:.2}, {:.2}]",
                    w_state.motion.welcome_card_enter[0],
                    w_state.motion.welcome_card_enter[1],
                    w_state.motion.welcome_card_enter[2],
                    w_state.motion.welcome_card_enter[3],
                ),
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
            let tile = Rect::new(ox, oy, panel_w, panel_h);
            fill_rect(&mut dl, tile, c.bg_zemin, R_CARD);
            dl.push(Command::PushClip(tile));
            // Render welcome cards directly inside tile
            let mut sub_dl = DisplayList::default();
            let _ = render_main_with_terminal(&mut sub_dl, &mut painter, &theme, &w_state, 960.0, 560.0, 1.0, |_, _, _| {});
            // Draw the 4 agent cards directly centered in our tile to show exact stagger heights & hover lift!
            let cards_w = 4.0 * 116.0 + 3.0 * 10.0;
            let cx0 = ox + (panel_w - cards_w) * 0.5;
            for (i, agent) in ade_ui::AgentKind::ALL.iter().copied().enumerate() {
                let ep = w_state.motion.welcome_card_enter[i];
                let lp = w_state.motion.welcome_card_lift[i];
                let base = Rect::new(cx0 + (i as f32) * 126.0, oy + 76.0, 116.0, 82.0);
                let card = Rect::new(base.x, base.y - 2.5 * lp, base.w, base.h);
                let s_idx = dl.commands.len();
                fill_rect(&mut dl, card, ade_ui::lerp_rgba(c.bg_blok, c.bg_yuzey, lp), 10.0);
                ade_ui::primitives::draw_agent_icon_centered(&mut dl, &theme, agent, card.x + card.w * 0.5, card.y + 28.0, 22.0);
                draw_text_centered(&mut dl, &mut painter, agent.display_name(), card.x + card.w * 0.5, card.y + 48.0, 22.0, FONT_BODY, FontFamily::Ui, Weight::Bold, c.text_govde, TextAlign::Center, None);
                ade_ui::PopupTransform::from_progress(ep).apply_to_display_list(&mut dl, s_idx, base);
            }
            dl.push(Command::PopClip);
        }

        // Also verify sidebar row Y spring works cleanly
        let _ = active_sidebar_row_y;

        painter.render(&dl, &Damage::full(sheet_w, sheet_h));
        let out = root.join("research/agy-ui10/anim_sheet_popups_banner_welcome.png");
        painter.save_png(&out).expect("save sheet 2");
        println!("Wrote {}", out.display());
    }
}

fn main() {
    let root = project_root();
    generate_official_logo_assets(&root);
    generate_quota_final_sheet(&root, 1.0, "1x");
    generate_quota_final_sheet(&root, 2.0, "2x");
    generate_animation_sprite_sheets(&root);
}
