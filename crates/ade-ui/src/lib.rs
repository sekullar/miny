pub mod banner;
pub mod dialogs;
pub mod hit;
pub mod icons;
pub mod layout;
pub mod logo;
pub mod mascots;
pub mod ministur;
pub mod motion;
pub mod overlays;
pub mod primitives;
pub mod quota;
pub mod remote_panel;
pub mod render;
pub mod room;
pub mod sample;
pub mod screens;
pub mod scrollbar;
pub mod sidebar;
pub mod state;
pub mod tabs;
pub mod terminal;
pub mod theme;

// Re-export live main-window, layout, state, and hit-test entry points at crate root for `ade-app`.
pub use hit::{HitMap, HitRegion, HitTarget, hit_regions, hit_regions_with_painter};
pub use motion::{
    ANIMATION_FRAME_INTERVAL_MS, ClosingTabGhost, CubicBezier, DURATION_LONG, DURATION_MEDIUM,
    DURATION_SHORT, DURATION_WINDOW_HOVER, EXIT_DURATION_FACTOR, InteractiveMotion,
    MAX_STAGGER_TOTAL_SECS, MotionDamage, PopupTransform, STAGGER_STEP_SECS, SpringSpec,
    SpringState, TabAnim, Tween, UiMotionController, UiMotionState, child_row_key, lerp_f32,
    lerp_rgba, system_reduced_motion,
};
#[allow(deprecated)]
pub use layout::{
    EXIT_BAR_HEIGHT, TERMINAL_PAD_X, WINDOW_BTN_GAP, WINDOW_BTN_H, WINDOW_BTN_W, WindowButtonRects,
    WindowLayout, WindowMargins, center_modal_rect, snap_rect_to_dpi, terminal_grid_capacity,
    terminal_grid_rect, terminal_rect, terminal_rect_from_physical, terminal_rect_full,
    terminal_rect_with_options, window_button_rects,
};
#[allow(deprecated)]
pub use render::{
    MainContent, UiState, WelcomeSession, active_overlay_damage_rects, compute_main_layout,
    compute_main_layout_with_dpi, draw_main_overlays, render_main, render_main_regions,
    render_main_with_terminal, warm_up_painter,
};
pub use mascots::{
    MASCOT_ACTIVE_STEP_SECS, MASCOT_FRAME_INTERVAL_MS, MASCOT_IDLE_BLINK_SECS,
    MASCOT_IDLE_SLEEP_SECS, MASCOT_SLEEP_AFTER_SECS, MASCOT_STAGE_H, MascotBehavior, MascotMood,
    MascotPose, MascotWalker, compute_mascot_hit_rect, compute_mascot_stage_rect, draw_mascot,
    draw_mascot_corner_widget, draw_mascot_posed, draw_mascot_roaming_stage,
};
pub use sample::AgyPopoverGroup;
pub use scrollbar::{
    SCROLLBAR_HIT_W, ScrollMetrics, ScrollbarGeometry, compute_scroll_bottom_pill_rect,
    compute_scrollbar_geometry, draw_scroll_to_bottom_pill, draw_scrollbar,
    scrollbar_offset_from_pointer,
};
pub use state::{
    AgentKind, Banner, BannerTone, Confirm, ContextMenu, FeatureEntry, RemotePanelData, RemoteStage, FolderValidation, LegacyUiState,
    McpBadgeState, McpBadgeTone, Picker, PickerFocus, QuotaDisplayMode, QuotaProviderState,
    RAM_HIGH_THRESHOLD_BYTES, SessionEntry, SessionId, SessionStatus, SettingsPanelData, Toast,
    ToastTone, format_ram_bytes,
};
pub use terminal::{CODE_INPUT_HEIGHT, CodeInputBarData, draw_code_input_bar};
pub use theme::{
    ColorMode, ColorTheme, Palette, TRANSPARENT, TerminalPalette, Theme, contrast_ratio,
    relative_luminance,
};

#[cfg(test)]
mod tests {
    use std::path::Path;

    use ade_core::{CpuPainter, Damage, FontFamily, Weight};

    use crate::hit::{HitTarget, hit_regions, hit_regions_with_painter};
    use crate::layout::{WindowLayout, truncate_ellipsis, wrap_text};
    use crate::sample::ViewMode;
    use crate::screens::build_all_screens;
    use crate::state::{
        AgentKind, PickerFocus, QuotaDisplayMode, QuotaProviderState, SessionStatus,
        format_ram_bytes,
    };
    use crate::theme::{Palette, TERMINAL_LINE_HEIGHT, TERMINAL_LINE_RATIO, Theme};

    fn project_root() -> std::path::PathBuf {
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../..")
    }

    #[test]
    fn palette_thresholds_match_checkpoint4() {
        let p = Palette::dark();
        assert_eq!(p.ring_color(50), p.accent_nane);
        assert_eq!(p.ring_color(49), p.warn_kehribar);
        assert_eq!(p.ring_color(20), p.warn_kehribar);
        assert_eq!(p.ring_color(19), p.err_gul);

        assert_eq!(p.quota_fill_color(15), p.accent_nane);
        assert_eq!(p.quota_fill_color(14), p.warn_sari);
        assert_eq!(p.quota_fill_color(0), p.err_gul);

        // Phase 13 Madde 12: used-percentage thresholds (>80% warning, >=100% full/error)
        assert_eq!(p.quota_fill_color_for_used(80), p.accent_nane);
        assert_eq!(p.quota_fill_color_for_used(81), p.warn_sari);
        assert_eq!(p.quota_fill_color_for_used(99), p.warn_sari);
        assert_eq!(p.quota_fill_color_for_used(100), p.err_gul);
        assert_eq!(p.quota_pct_color_for_used(80), p.text_ikincil);
        assert_eq!(p.quota_pct_color_for_used(85), p.warn_sari);
        assert_eq!(p.quota_pct_color_for_used(100), p.err_gul);

        // QuotaDisplayMode defaults to Used and formats Turkish copy cleanly
        assert_eq!(QuotaDisplayMode::default(), QuotaDisplayMode::Used);
        assert_eq!(QuotaDisplayMode::Used.display_pct(58), 42);
        assert_eq!(QuotaDisplayMode::Remaining.display_pct(58), 58);
        assert_eq!(QuotaDisplayMode::Used.format_pct_label(58, true), "%42 kullanıldı");
        assert_eq!(QuotaDisplayMode::Remaining.format_pct_label(58, true), "%58 kalan");
        assert_eq!(QuotaDisplayMode::Used.format_pct_label(0, true), "doldu");
        assert_eq!(QuotaDisplayMode::Remaining.format_pct_label(0, true), "doldu");
    }

    #[test]
    fn terminal_line_height_matches_ratio() {
        let computed = 13.5 * TERMINAL_LINE_RATIO;
        assert!((computed - TERMINAL_LINE_HEIGHT).abs() < 0.02);
    }

    #[test]
    fn layout_regions_do_not_overlap() {
        let layout =
            WindowLayout::compute_with_exit_bar(1600.0, 960.0, 67.0, Some(90.0), Some(44.0));
        let banner = layout.banner.expect("banner rect present");
        let exit_bar = layout.exit_bar.expect("exit bar rect present");
        assert!(layout.tab_bar.y + layout.tab_bar.h <= layout.session_header.y);
        assert!(layout.session_header.y + layout.session_header.h <= banner.y);
        assert!(banner.y + banner.h <= layout.content.y);
        assert!(layout.content.y + layout.content.h <= exit_bar.y);
        assert!(exit_bar.y + exit_bar.h <= layout.input_box.y);
        assert!(layout.input_box.y + layout.input_box.h <= layout.quota_strip.y);
        assert!((layout.quota_strip.y + layout.quota_strip.h - (960.0 - 16.0)).abs() < 0.01);
    }

    #[test]
    fn truncate_and_wrap_use_measure_text() {
        let mut painter = CpuPainter::new(64, 64, 1.0, project_root());
        let clipped = truncate_ellipsis(
            &mut painter,
            "Windows performans aracı çok uzun oturum başlığı",
            90.0,
            14.0,
            FontFamily::Ui,
            Weight::Regular,
        );
        assert!(clipped.ends_with('…'));
        assert!(
            painter
                .measure_text(&clipped, 14.0, FontFamily::Ui, Weight::Regular)
                .width
                <= 92.0
        );

        let lines = wrap_text(
            &mut painter,
            "Bu oturum çok RAM harcıyor. \"--continue\" methodu ile yeniden başlatmanızı tavsiye ederiz.",
            260.0,
            14.0,
            FontFamily::Ui,
            Weight::Regular,
        );
        assert!(lines.len() >= 2);
    }

    #[test]
    fn all_screens_build_and_render_smoke() {
        let root = project_root();
        let mut measure_painter = CpuPainter::new(64, 64, 1.0, root.clone());
        crate::warm_up_painter(&mut measure_painter);
        let theme = Theme::dark();
        let screens = build_all_screens(&mut measure_painter, &theme);
        assert_eq!(screens.len(), 15);
        for sc in &screens {
            assert!(
                !sc.display_list.commands.is_empty(),
                "empty screen {}",
                sc.name
            );
            for cmd in &sc.display_list.commands {
                if let ade_core::Command::Text { weight, .. } = cmd {
                    assert_ne!(
                        *weight,
                        Weight::Medium,
                        "unexpected Weight::Medium in {}",
                        sc.name
                    );
                }
            }
            let mut p =
                CpuPainter::new(sc.logical_w as u32, sc.logical_h as u32, 1.0, root.clone());
            crate::warm_up_painter(&mut p);
            p.render(&sc.display_list, &Damage::full(sc.logical_w, sc.logical_h));
        }
    }

    #[test]
    fn quota_metrics_and_narrow_window_rules() {
        use crate::quota::{
            QUOTA_BAR_WIDTH, QUOTA_NARROW_STRIP_THRESHOLD, QUOTA_PROVIDER_GAP, QuotaDensity,
            measure_quota_strip_width, select_quota_density,
        };
        const { assert!(QUOTA_BAR_WIDTH > 0.0) };
        const { assert!(QUOTA_PROVIDER_GAP > 0.0) };

        let mut painter = CpuPainter::new(64, 64, 1.0, project_root());
        let scenarios = crate::sample::quota_all_scenarios();
        for sc in &scenarios {
            let full_w = measure_quota_strip_width(&mut painter, &sc.providers, QuotaDensity::Full);
            let tier_1600 = select_quota_density(&mut painter, 1264.0, &sc.providers);
            let used_1600 = measure_quota_strip_width(&mut painter, &sc.providers, tier_1600);
            println!(
                "Quota scenario '{}' | full={:.1}px | @1264 => {:?} ({:.1}px <= 1264)",
                sc.label, full_w, tier_1600, used_1600
            );
            assert!(
                used_1600 <= 1264.0 + 0.5,
                "scenario '{}' overflowed 1264px strip: {:.1}px ({:?})",
                sc.label,
                used_1600,
                tier_1600
            );

            let tier_narrow = select_quota_density(
                &mut painter,
                QUOTA_NARROW_STRIP_THRESHOLD - 20.0,
                &sc.providers,
            );
            assert!(
                !matches!(tier_narrow, QuotaDensity::Full | QuotaDensity::TightText),
                "expected narrow tier below 1280px window for '{}', got {:?}",
                sc.label,
                tier_narrow
            );
            let used_narrow = measure_quota_strip_width(&mut painter, &sc.providers, tier_narrow);
            assert!(
                used_narrow <= (QUOTA_NARROW_STRIP_THRESHOLD - 20.0) + 0.5,
                "narrow strip overflowed for '{}': {:.1}px ({:?})",
                sc.label,
                used_narrow,
                tier_narrow
            );
        }
    }

    #[test]
    fn embedded_svg_icons_emit_primitives_and_right_uses_core_icon() {
        use crate::primitives::{ChevronDir, draw_chevron, draw_clock_icon};
        use ade_core::{Command, DisplayList, Rgba};

        let col = Rgba::rgb(0x8F, 0x9A, 0x9F);
        let mut dl = DisplayList::default();
        draw_clock_icon(&mut dl, 10.0, 10.0, 12.0, col);
        assert!(
            dl.commands
                .iter()
                .any(|c| matches!(c, Command::Ring { .. })),
            "clock.svg should emit a Ring for <circle>"
        );
        assert!(
            dl.commands
                .iter()
                .filter(|c| matches!(c, Command::Line { .. }))
                .count()
                >= 2,
            "clock.svg should emit at least 2 Line hands"
        );

        let mut down_dl = DisplayList::default();
        draw_chevron(&mut down_dl, 0.0, 0.0, 10.0, ChevronDir::Down, col);
        assert_eq!(down_dl.commands.len(), 2);

        let mut up_dl = DisplayList::default();
        draw_chevron(&mut up_dl, 0.0, 0.0, 10.0, ChevronDir::Up, col);
        assert_eq!(up_dl.commands.len(), 2);

        let mut right_dl = DisplayList::default();
        draw_chevron(&mut right_dl, 0.0, 0.0, 10.0, ChevronDir::Right, col);
        assert!(matches!(
            right_dl.commands.as_slice(),
            [Command::Icon { name, .. }] if name == "chevron-right"
        ));
    }

    #[test]
    fn phase4_live_api_and_terminal_rect_contract() {
        use ade_core::{Command, DisplayList, Rect};

        let mut painter = CpuPainter::new(64, 64, 1.0, project_root());
        let theme = Theme::dark();

        let r1 = crate::terminal_rect(1600.0, 960.0, 1.0);
        assert_eq!(r1, Rect::new(316.0, 110.0, 1264.0, 695.0));

        let r_phys = crate::terminal_rect_from_physical(3200, 1920, 2.0);
        assert_eq!(r_phys, r1);

        let r_full = WindowLayout::compute(1600.0, 960.0, 0.0, None).terminal_rect(1.0);
        assert_eq!(r_full, Rect::new(316.0, 110.0, 1264.0, 774.0));

        let (cols, rows) = crate::terminal_grid_capacity(r1);
        assert!(cols >= 150 && rows >= 30);

        let mut state = crate::sample::ui_state_code();
        state.content = crate::MainContent::ExternalTerminal { input_bar: None };
        state.gpu_prompt = Some(crate::sample::gpu_prompt_notification());

        let mut dl = DisplayList::default();
        let mut callback_rect = None;
        let layout = crate::render_main_with_terminal(
            &mut dl,
            &mut painter,
            &theme,
            &state,
            1600.0,
            960.0,
            1.0,
            |dl, _p, rect| {
                callback_rect = Some(rect);
                dl.push(Command::TermGrid {
                    x: rect.x + crate::TERMINAL_PAD_X,
                    y: rect.y,
                    cell_w: crate::theme::TERMINAL_CELL_WIDTH,
                    cell_h: crate::theme::TERMINAL_LINE_HEIGHT,
                    rows: vec![],
                    cursor: None,
                });
            },
        );
        assert_eq!(callback_rect, Some(r_full));
        assert_eq!(layout.content, r_full);
        let term_idx = dl
            .commands
            .iter()
            .position(|c| matches!(c, Command::TermGrid { .. }))
            .expect("TermGrid pushed by callback");
        assert!(
            term_idx + 1 < dl.commands.len(),
            "quota strip & overlays must render after external terminal"
        );
    }

    #[test]
    fn hit_map_resolves_chrome_tabs_rows_picker_menu_confirm_and_restart() {
        let mut painter = CpuPainter::new(64, 64, 1.0, project_root());
        let state = crate::sample::ui_state_code();
        let layout = crate::compute_main_layout(&mut painter, &state, 1600.0, 960.0);

        let map = hit_regions(&layout, &state);
        let exact = hit_regions_with_painter(&mut painter, &layout, &state);

        // Window buttons match public WindowButtonRects
        let wb = layout.window_buttons();
        assert_eq!(
            map.at(wb.minimize.x + 10.0, wb.minimize.y + 10.0),
            Some(HitTarget::WindowMinimize)
        );
        assert_eq!(
            map.at(wb.maximize.x + 10.0, wb.maximize.y + 10.0),
            Some(HitTarget::WindowMaximize)
        );
        assert_eq!(
            map.at(wb.close.x + 10.0, wb.close.y + 10.0),
            Some(HitTarget::WindowClose)
        );

        // Sidebar core targets
        for target in [
            HitTarget::NewSession,
            HitTarget::SearchBox,
            HitTarget::AttentionStrip,
            HitTarget::Settings,
            HitTarget::SessionRow("s-tasklist".into()),
            HitTarget::SessionRowMenu("s-tasklist".into()),
            HitTarget::Tab(0),
            HitTarget::TabClose(0),
            HitTarget::NewTab,
            HitTarget::ThemeToggle(ViewMode::Code),
            HitTarget::ThemeToggle(ViewMode::Ministur),
            HitTarget::QuotaProvider(0),
            HitTarget::QuotaProvider(1),
            HitTarget::QuotaProvider(2),
            HitTarget::QuotaChip(2),
            HitTarget::Terminal,
        ] {
            let r = exact
                .rect_of(&target)
                .unwrap_or_else(|| panic!("missing exact rect for {target:?}"));
            assert_eq!(
                exact.at(r.x + r.w * 0.5, r.y + r.h * 0.5),
                Some(target.clone())
            );
            let r_approx = map
                .rect_of(&target)
                .unwrap_or_else(|| panic!("missing approx rect for {target:?}"));
            assert_eq!(
                map.at(r_approx.x + r_approx.w * 0.5, r_approx.y + r_approx.h * 0.5),
                Some(target)
            );
        }

        // SessionRowMenu wins over SessionRow at right edge
        let menu_r = map
            .rect_of(&HitTarget::SessionRowMenu("s-tasklist".into()))
            .unwrap();
        assert_eq!(
            map.at(menu_r.x + 12.0, menu_r.y + 12.0),
            Some(HitTarget::SessionRowMenu("s-tasklist".into()))
        );

        // TabClose wins over Tab
        let close_r = exact.rect_of(&HitTarget::TabClose(0)).unwrap();
        assert_eq!(
            exact.at(close_r.x + 12.0, close_r.y + 12.0),
            Some(HitTarget::TabClose(0))
        );

        // Picker modal blocks background and exposes all picker targets
        let picker_state = crate::sample::ui_state_picker_open();
        let picker_map = hit_regions(&layout, &picker_state);
        assert_eq!(picker_map.at(10.0, 10.0), Some(HitTarget::None));
        for target in [
            HitTarget::PickerAgent(0),
            HitTarget::PickerAgent(1),
            HitTarget::PickerAgent(2),
            HitTarget::PickerAgent(3),
            HitTarget::PickerFolder,
            HitTarget::PickerBrowse,
            HitTarget::PickerRecent(0),
            HitTarget::PickerRecent(4),
            HitTarget::PickerStart,
            HitTarget::PickerCancel,
        ] {
            let r = picker_map.rect_of(&target).unwrap();
            assert_eq!(
                picker_map.at(r.x + r.w * 0.5, r.y + r.h * 0.5),
                Some(target)
            );
        }
        // PickerFolder and PickerBrowse sit side-by-side without overlapping
        let folder_r = picker_map.rect_of(&HitTarget::PickerFolder).unwrap();
        let browse_r = picker_map.rect_of(&HitTarget::PickerBrowse).unwrap();
        assert!(
            folder_r.x + folder_r.w < browse_r.x,
            "PickerFolder ({folder_r:?}) and PickerBrowse ({browse_r:?}) must not overlap"
        );
        assert_eq!(folder_r.y, browse_r.y);
        assert_eq!(folder_r.h, browse_r.h);
        assert!(HitTarget::PickerBrowse.is_hoverable());
        assert!(HitTarget::PickerBrowse.is_enabled_in(&picker_state));
        let mut busy_picker = picker_state.clone();
        busy_picker.picker.browse_open = true;
        assert!(!HitTarget::PickerBrowse.is_enabled_in(&busy_picker));

        // Context menu targets
        let ctx_state = crate::sample::ui_state_context_menu();
        let ctx_map = hit_regions(&layout, &ctx_state);
        for target in [
            HitTarget::ContextMenuOpenTab("s-log-rot".into()),
            HitTarget::ContextMenuRestart("s-log-rot".into()),
            HitTarget::ContextMenuClose("s-log-rot".into()),
        ] {
            let r = ctx_map.rect_of(&target).unwrap();
            assert_eq!(ctx_map.at(r.x + r.w * 0.5, r.y + r.h * 0.5), Some(target));
        }

        // Confirm dialog targets
        let confirm_state = crate::sample::ui_state_confirm_dialog();
        let confirm_map = hit_regions(&layout, &confirm_state);
        assert_eq!(confirm_map.at(10.0, 10.0), Some(HitTarget::None));
        for target in [HitTarget::ConfirmOk, HitTarget::ConfirmCancel] {
            let r = confirm_map.rect_of(&target).unwrap();
            assert_eq!(
                confirm_map.at(r.x + r.w * 0.5, r.y + r.h * 0.5),
                Some(target)
            );
        }

        // Exited/error session exposes RestartSession target below terminal
        let err_state = crate::sample::ui_state_status_error_exited();
        let err_layout = crate::compute_main_layout(&mut painter, &err_state, 1600.0, 960.0);
        assert!(err_layout.exit_bar.is_some());
        let err_map = hit_regions(&err_layout, &err_state);
        let restart_r = err_map.rect_of(&HitTarget::RestartSession).unwrap();
        assert_eq!(
            err_map.at(
                restart_r.x + restart_r.w * 0.5,
                restart_r.y + restart_r.h * 0.5
            ),
            Some(HitTarget::RestartSession)
        );

        // Open agy 2-group popover exposes HitTarget::QuotaPopover above the quota strip
        let pop_state = crate::sample::ui_state_agy_popover();
        let pop_layout = crate::compute_main_layout(&mut painter, &pop_state, 1600.0, 960.0);
        let pop_map = hit_regions_with_painter(&mut painter, &pop_layout, &pop_state);
        let pop_r = pop_map.rect_of(&HitTarget::QuotaPopover).unwrap();
        assert!(
            pop_r.y + pop_r.h <= pop_layout.quota_strip.y,
            "agy popover should float above quota strip"
        );
        assert_eq!(
            pop_map.at(pop_r.x + pop_r.w * 0.5, pop_r.y + pop_r.h * 0.5),
            Some(HitTarget::QuotaPopover)
        );
        let chip_r = pop_map.rect_of(&HitTarget::QuotaChip(2)).unwrap();
        assert_eq!(
            pop_map.at(chip_r.x + chip_r.w * 0.5, chip_r.y + chip_r.h * 0.5),
            Some(HitTarget::QuotaChip(2))
        );
    }

    #[test]
    fn real_data_helpers_format_ram_and_context_cleanly() {
        assert_eq!(format_ram_bytes(85 * 1024 * 1024), "85 MB");
        assert_eq!(
            format_ram_bytes((1.9_f64 * 1024.0 * 1024.0 * 1024.0) as u64),
            "1,9 GB"
        );
        assert_eq!(AgentKind::from_index(3), Some(AgentKind::Shell));
        assert_eq!(AgentKind::Shell.display_name(), "Kabuk");
        assert_eq!(QuotaProviderState::all_unknown().len(), 3);
        assert!(SessionStatus::Error(1).shows_exit_bar());
        assert!(SessionStatus::Finished.shows_exit_bar());
        assert!(SessionStatus::ExitedUnknown.shows_exit_bar());
        assert!(SessionStatus::NotFound.shows_exit_bar());
        assert!(!SessionStatus::Running.shows_exit_bar());
        assert_eq!(SessionStatus::ExitedUnknown.exit_code(), None);
        assert_eq!(
            crate::dialogs::exit_bar_message(SessionStatus::ExitedUnknown),
            "Süreç bitti, çıkış kodu bilinmiyor"
        );
        assert_eq!(
            crate::dialogs::exit_bar_message(SessionStatus::Finished),
            "Süreç bitti, çıkış kodu 0"
        );
        assert_eq!(
            crate::dialogs::exit_bar_message(SessionStatus::Error(7)),
            "Süreç bitti, çıkış kodu 7"
        );
        assert_eq!(PickerFocus::default(), PickerFocus::Agent);
    }

    #[test]
    fn mcp_panel_and_settings_panel_render_and_hit_test_cleanly() {
        use crate::sample::{McpPanelData, McpServerOption};
        use crate::state::SettingsPanelData;
        use ade_core::DisplayList;

        let mut painter = CpuPainter::new(1280, 800, 1.0, project_root());
        let theme = Theme::dark();

        // 1. MCP button in Claude session header + MCP panel with unmeasured (0 MB) servers.
        let mut state = crate::sample::ui_state_code();
        state.active_mcp_count = Some(1);
        let layout = crate::compute_main_layout(&mut painter, &state, 1280.0, 800.0);
        let hdr_map = hit_regions_with_painter(&mut painter, &layout, &state);
        let mcp_btn_r = hdr_map
            .rect_of(&HitTarget::McpButton)
            .expect("McpButton rect present for Claude session");
        assert_eq!(
            hdr_map.at(
                mcp_btn_r.x + mcp_btn_r.w * 0.5,
                mcp_btn_r.y + mcp_btn_r.h * 0.5
            ),
            Some(HitTarget::McpButton)
        );

        state.mcp_panel = Some(McpPanelData {
            title: "MCP belleği".into(),
            session_name: "demo".into(),
            subtitle: "Kaydet yalnızca bu oturumu --continue ile yeniler.".into(),
            servers: vec![
                McpServerOption {
                    name: "filesystem".into(),
                    detail: "stdio · npx.cmd".into(),
                    ram_mb: 0,
                    enabled: true,
                    status: crate::sample::McpServerStatus::Active,
                },
                McpServerOption {
                    name: "docs".into(),
                    detail: "http".into(),
                    ram_mb: 0,
                    enabled: false,
                    status: crate::sample::McpServerStatus::NotSelected,
                },
            ],
            save_btn: "Kaydet ve devam et".into(),
            cancel_btn: "Vazgeç".into(),
        });
        let mut dl = DisplayList::default();
        let mcp_layout = crate::render_main_with_terminal(
            &mut dl,
            &mut painter,
            &theme,
            &state,
            1280.0,
            800.0,
            1.0,
            |_, _, _| {},
        );
        // Verify no fabricated "~0 MB" text appears in display list.
        let all_texts: Vec<&str> = dl
            .commands
            .iter()
            .filter_map(|cmd| match cmd {
                ade_core::Command::Text { text, .. } => Some(text.as_str()),
                _ => None,
            })
            .collect();
        assert!(
            all_texts.contains(&"Seçili: 1 MCP"),
            "expected exact 'Seçili: 1 MCP' summary without fake MB: {all_texts:?}"
        );
        assert!(
            !all_texts.iter().any(|t| t.contains("~0 MB")),
            "must never render fake '~0 MB': {all_texts:?}"
        );

        let mcp_map = hit_regions_with_painter(&mut painter, &mcp_layout, &state);
        for target in [
            HitTarget::McpServerToggle(0),
            HitTarget::McpServerToggle(1),
            HitTarget::McpSave,
            HitTarget::McpCancel,
        ] {
            let r = mcp_map
                .rect_of(&target)
                .unwrap_or_else(|| panic!("missing MCP hit target {target:?}"));
            assert_eq!(mcp_map.at(r.x + r.w * 0.5, r.y + r.h * 0.5), Some(target));
        }

        // 2. Settings panel renders and exposes all 7 settings + close button.
        state.mcp_panel = None;
        state.settings_panel = Some(SettingsPanelData {
            view_mode: ViewMode::Code,
            color_theme: crate::ColorTheme::Nane,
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
            tools_installed: [true; 3],
            finish_sound: true,
            remote_enabled: false,
            remote_status: String::new(),
            remote_action: String::new(),
        });
        let mut dl_set = DisplayList::default();
        let set_layout = crate::render_main_with_terminal(
            &mut dl_set,
            &mut painter,
            &theme,
            &state,
            1280.0,
            800.0,
            1.0,
            |_, _, _| {},
        );
        let set_map = hit_regions_with_painter(&mut painter, &set_layout, &state);
        for target in [
            HitTarget::SettingsViewMode(ViewMode::Code),
            HitTarget::SettingsViewMode(ViewMode::Ministur),
            HitTarget::SettingsColorTheme(crate::ColorTheme::Nane),
            HitTarget::SettingsColorTheme(crate::ColorTheme::Mavi),
            HitTarget::SettingsColorTheme(crate::ColorTheme::Pembe),
            HitTarget::SettingsColorTheme(crate::ColorTheme::Kirmizi),
            HitTarget::SettingsColorTheme(crate::ColorTheme::Siyah),
            HitTarget::SettingsColorTheme(crate::ColorTheme::Beyaz),
            HitTarget::SettingsRamStep(-1),
            HitTarget::SettingsRamStep(1),
            HitTarget::SettingsToggleRestore,
            HitTarget::SettingsToggleFinishSound,
            HitTarget::SettingsFontStep(-1),
            HitTarget::SettingsFontStep(1),
            HitTarget::SettingsScrollSpeedStep(-1),
            HitTarget::SettingsScrollSpeedStep(1),
            HitTarget::SettingsTool(0),
            HitTarget::SettingsQuotaDisplayMode(QuotaDisplayMode::Used),
            HitTarget::SettingsQuotaDisplayMode(QuotaDisplayMode::Remaining),
            HitTarget::SettingsToggleClaudeStatus,
            HitTarget::SettingsToggleClaudeProbe,
            HitTarget::SettingsToggleAgyAutoRefresh,
            HitTarget::SettingsToggleMascots,
            HitTarget::SettingsClose,
        ] {
            let r = set_map
                .rect_of(&target)
                .unwrap_or_else(|| panic!("missing Settings hit target {target:?}"));
            assert_eq!(set_map.at(r.x + r.w * 0.5, r.y + r.h * 0.5), Some(target));
        }
    }

    #[test]
    fn modal_centering_is_geometrically_exact_across_sizes_dpis_and_narrow_windows() {
        use crate::dialogs::{
            compute_confirm_layout, compute_picker_layout, compute_settings_panel_layout,
        };
        use crate::layout::{ApproxMeasure, center_modal_rect};
        use crate::overlays::compute_mcp_panel_layout;
        use crate::sample::{McpPanelData, McpServerOption};

        let picker = crate::sample::ui_state_picker_open().picker;
        let confirm = crate::sample::ui_state_confirm_dialog()
            .confirm
            .expect("confirm sample");
        let mcp = McpPanelData {
            title: "MCP belleği".into(),
            session_name: "demo".into(),
            subtitle: "Kaydet yalnızca bu oturumu yeniler.".into(),
            servers: vec![
                McpServerOption {
                    name: "filesystem".into(),
                    detail: "stdio".into(),
                    ram_mb: 120,
                    enabled: true,
                    status: crate::sample::McpServerStatus::Active,
                },
                McpServerOption {
                    name: "docs".into(),
                    detail: "http".into(),
                    ram_mb: 0,
                    enabled: false,
                    status: crate::sample::McpServerStatus::NotSelected,
                },
            ],
            save_btn: "Kaydet ve devam et".into(),
            cancel_btn: "Vazgeç".into(),
        };

        // Test user-reported size (1919x1078) + standard sizes across 1x, 1.25x, 1.5x, 2x DPI.
        let cases: [(f32, f32, f32); 6] = [
            (1919.0, 1078.0, 1.0),
            (1600.0, 960.0, 1.0),
            (1280.0, 720.0, 1.25),
            (1440.0, 900.0, 1.5),
            (1920.0, 1080.0, 2.0),
            (1024.0, 768.0, 1.25),
        ];

        let mut approx = ApproxMeasure;
        for (w, h, dpi) in cases {
            let layout = WindowLayout::compute(w, h, 0.0, None).with_dpi(dpi);
            let win_cx_phys = (w * dpi).round() * 0.5;
            let win_cy_phys = (h * dpi).round() * 0.5;

            let modals = [
                ("picker", compute_picker_layout(&layout, &picker).card),
                ("confirm", compute_confirm_layout(&layout, &confirm).card),
                ("settings", compute_settings_panel_layout(&layout).card),
                ("mcp", compute_mcp_panel_layout(&mut approx, &layout, &mcp).card),
            ];
            for (name, card) in modals {
                let cx_phys = (card.x + card.w * 0.5) * dpi;
                let cy_phys = (card.y + card.h * 0.5) * dpi;
                let dx = (cx_phys - win_cx_phys).abs();
                let dy = (cy_phys - win_cy_phys).abs();
                assert!(
                    dx <= 0.55 && dy <= 0.55,
                    "{name} at {w}x{h}@{dpi}x off-center: dx={dx:.2}px dy={dy:.2}px (card={card:?})"
                );
                // Opening scale transform (0.96 -> 1.0) must keep horizontal center invariant!
                let anim_rect = crate::PopupTransform::from_progress(0.35).apply_rect(card);
                let anim_cx_phys = (anim_rect.x + anim_rect.w * 0.5) * dpi;
                assert!(
                    (anim_cx_phys - cx_phys).abs() < 0.05,
                    "{name} scale animation drifted horizontally"
                );
            }
        }

        // Narrow & short windows: card must never overflow and must preserve outer margins.
        for (w, h, dpi) in [(520.0, 460.0, 1.0), (420.0, 380.0, 1.25), (360.0, 320.0, 1.5)] {
            let layout = WindowLayout::compute(w, h, 0.0, None).with_dpi(dpi);
            for card in [
                center_modal_rect(w, h, 480.0, 520.0, 16.0, 16.0, dpi),
                compute_picker_layout(&layout, &picker).card,
                compute_confirm_layout(&layout, &confirm).card,
                compute_settings_panel_layout(&layout).card,
                compute_mcp_panel_layout(&mut approx, &layout, &mcp).card,
            ] {
                assert!(card.x >= 15.0, "overflow left at {w}x{h}: {card:?}");
                assert!(card.y >= 15.0, "overflow top at {w}x{h}: {card:?}");
                assert!(
                    card.x + card.w <= w - 15.0,
                    "overflow right at {w}x{h}: {card:?}"
                );
                assert!(
                    card.y + card.h <= h - 15.0,
                    "overflow bottom at {w}x{h}: {card:?}"
                );
            }
        }
    }

    #[test]
    fn toast_wraps_long_turkish_title_without_premature_ellipsis() {
        let mut painter = CpuPainter::new(64, 64, 1.0, project_root());
        let toast = crate::Toast {
            title: "Ministür şimdilik Claude oturumlarında kullanılabilir".into(),
            body: Some("Code görünümü açık kaldı.".into()),
            tone: crate::ToastTone::Info,
        };
        for (w, h) in [(1919.0, 1078.0), (1280.0, 720.0), (760.0, 600.0)] {
            let layout = WindowLayout::compute(w, h, 0.0, None);
            let tl = crate::dialogs::compute_toast_layout(&mut painter, &layout, &toast);
            let joined_title = tl.title_lines.join(" ");
            assert_eq!(
                joined_title, toast.title,
                "toast title must not be truncated at {w}x{h}: got {:?}",
                tl.title_lines
            );
            assert!(tl.title_lines.len() <= 2);
            assert!(tl.card.x + tl.card.w <= w);
            assert!(tl.card.y + tl.card.h <= layout.quota_strip.y);
        }
    }

    #[test]
    fn all_six_color_themes_meet_wcag_aa_contrast_and_distinct_semantics() {
        use crate::theme::{ColorMode, ColorTheme, contrast_ratio};

        for variant in ColorTheme::ALL {
            let t = Theme::for_color_theme(variant);
            let c = &t.colors;
            let name = variant.label();

            // 1. Text hierarchy >= 4.5:1 on primary canvas, sidebar, block, well, surface
            for (fg_name, fg) in [
                ("text_baslik", c.text_baslik),
                ("text_govde", c.text_govde),
                ("text_ikincil", c.text_ikincil),
                ("text_soluk", c.text_soluk),
            ] {
                for (bg_name, bg) in [
                    ("bg_zemin", c.bg_zemin),
                    ("bg_panel", c.bg_panel),
                    ("bg_blok", c.bg_blok),
                    ("bg_kuyu", c.bg_kuyu),
                    ("bg_yuzey", c.bg_yuzey),
                ] {
                    let cr = contrast_ratio(fg, bg);
                    assert!(
                        cr >= 4.5,
                        "[{name}] {fg_name} on {bg_name} failed WCAG AA 4.5:1: {cr:.2}:1"
                    );
                }
            }
            // Muted helper text >= 4.5:1 on main background and block background
            assert!(
                contrast_ratio(c.text_en_soluk, c.bg_zemin) >= 4.5,
                "[{name}] text_en_soluk on bg_zemin = {:.2}",
                contrast_ratio(c.text_en_soluk, c.bg_zemin)
            );

            // 2. Theme accent, buttons, error, warning, diff, badges >= 4.5:1
            let pairs = [
                ("accent_nane / bg_zemin", c.accent_nane, c.bg_zemin, 4.5),
                ("accent_nane / bg_blok", c.accent_nane, c.bg_blok, 4.5),
                ("accent_nane_acik / accent_nane_zemin", c.accent_nane_acik, c.accent_nane_zemin, 4.5),
                ("warn_kehribar / bg_zemin", c.warn_kehribar, c.bg_zemin, 4.5),
                ("warn_kehribar_acik / warn_kehribar_dugme", c.warn_kehribar_acik, c.warn_kehribar_dugme, 4.5),
                ("warn_sari / warn_sari_zemin", c.warn_sari, c.warn_sari_zemin, 4.5),
                ("err_gul / err_gul_zemin", c.err_gul, c.err_gul_zemin, 4.5),
                ("diff_ekle / diff_ekle_zemin", c.diff_ekle, c.diff_ekle_zemin, 4.5),
                ("badge_ustu / accent_nane", c.badge_ustu, c.accent_nane, 4.5),
                ("badge_ustu / warn_kehribar", c.badge_ustu, c.warn_kehribar, 4.5),
                ("badge_ustu / err_gul", c.badge_ustu, c.err_gul, 4.5),
                ("terminal.fg / terminal.bg", c.terminal.fg, c.terminal.bg, 4.5),
                // Non-text UI controls & brand marks >= 3.0:1
                ("state_bilinmiyor / bg_panel", c.state_bilinmiyor, c.bg_panel, 3.0),
                ("brand_codex / bg_zemin", c.brand_codex, c.bg_zemin, 3.0),
                ("brand_codex / bg_panel", c.brand_codex, c.bg_panel, 3.0),
                ("brand_claude / bg_zemin", c.brand_claude, c.bg_zemin, 3.0),
            ];
            for (label, fg, bg, min_cr) in pairs {
                let cr = contrast_ratio(fg, bg);
                assert!(
                    cr >= min_cr,
                    "[{name}] {label} failed WCAG AA {min_cr}:1 (got {cr:.2}:1)"
                );
            }

            // 3. ANSI 1..=6 terminal readability (>= 4.5:1 on terminal.bg)
            for idx in 1..=6 {
                let cr = contrast_ratio(c.terminal.ansi[idx], c.terminal.bg);
                assert!(
                    cr >= 4.5,
                    "[{name}] terminal.ansi[{idx}] on terminal.bg failed 4.5:1: {cr:.2}:1"
                );
            }
        }

        // Theme-specific invariants
        let siyah = Theme::for_color_theme(ColorTheme::Siyah);
        assert_eq!(siyah.colors.bg_zemin, ade_core::Rgba::rgb(0, 0, 0));
        assert_eq!(siyah.colors.terminal.bg, ade_core::Rgba::rgb(0, 0, 0));

        let beyaz = Theme::for_color_theme(ColorTheme::Beyaz);
        assert_eq!(beyaz.mode, ColorMode::Light);
        assert!(crate::relative_luminance(beyaz.colors.bg_zemin) > 0.85);
        assert!(crate::relative_luminance(beyaz.colors.terminal.bg) > 0.85);
        assert!(crate::relative_luminance(beyaz.colors.brand_codex) < 0.05);

        // Kirmizi theme: error must be visually distinct from red accent
        let kirmizi = Theme::for_color_theme(ColorTheme::Kirmizi);
        let accent = kirmizi.colors.accent_nane;
        let err = kirmizi.colors.err_gul;
        let dr = (i32::from(accent.0) - i32::from(err.0)).abs();
        let dg = (i32::from(accent.1) - i32::from(err.1)).abs();
        let db = (i32::from(accent.2) - i32::from(err.2)).abs();
        assert!(
            dr + dg + db >= 60,
            "Kirmizi error ({err:?}) must be clearly distinct from accent ({accent:?})"
        );
    }

    #[test]
    fn no_hardcoded_rgba_colors_in_ui_components() {
        let src_dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("src");
        let mut stack = vec![src_dir];
        let mut violations = Vec::new();
        while let Some(dir) = stack.pop() {
            for entry in std::fs::read_dir(&dir).expect("read src dir").flatten() {
                let path = entry.path();
                if path.is_dir() {
                    stack.push(path);
                    continue;
                }
                if path.extension().and_then(|e| e.to_str()) != Some("rs") {
                    continue;
                }
                let fname = path.file_name().and_then(|n| n.to_str()).unwrap_or("");
                // Single-source palette (`theme.rs`), color math helper (`motion.rs`),
                // brand icon rasterizer (`logo.rs`), and crate test module (`lib.rs`) are excluded.
                if matches!(fname, "theme.rs" | "motion.rs" | "logo.rs" | "lib.rs") {
                    continue;
                }
                let content = std::fs::read_to_string(&path).expect("read rs file");
                let code_part = content.split("#[cfg(test)]").next().unwrap_or(&content);
                for (line_idx, line) in code_part.lines().enumerate() {
                    let trimmed = line.trim();
                    if trimmed.starts_with("//") {
                        continue;
                    }
                    if trimmed.contains("Rgba(") || trimmed.contains("Rgba::rgb(") {
                        violations.push(format!("{}:{}: {}", path.display(), line_idx + 1, trimmed));
                    }
                }
            }
        }
        assert!(
            violations.is_empty(),
            "Hardcoded Rgba colors found outside theme.rs:\n{}",
            violations.join("\n")
        );
    }
}
