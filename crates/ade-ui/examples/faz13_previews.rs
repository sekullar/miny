use std::path::{Path, PathBuf};

use ade_core::{Cell, Command, CpuPainter, Damage, DisplayList};
use ade_ui::sample::{
    AgyPopoverGroup, MinisturBlock, Provider, QuotaBarData, QuotaChipData, QuotaProviderData,
    SpanKind, StyledSpan, ViewMode,
};
use ade_ui::theme::{TERMINAL_CELL_WIDTH, TERMINAL_LINE_HEIGHT};
use ade_ui::{
    ColorTheme, HitTarget, InteractiveMotion, MainContent, QuotaDisplayMode, QuotaProviderState,
    Theme, UiState, terminal_grid_rect,
};

const WINDOW_W: f32 = 1440.0;
const WINDOW_H: f32 = 900.0;

fn render_state_png(
    root: &Path,
    theme: &Theme,
    state: &UiState,
    w: f32,
    h: f32,
    dpi: f32,
    out_path: &Path,
) {
    let pw = (w * dpi).round() as u32;
    let ph = (h * dpi).round() as u32;
    let mut painter = CpuPainter::new(pw, ph, dpi, root);
    painter.warm_up();
    let mut dl = DisplayList::default();
    let _ = ade_ui::render_main_with_terminal(
        &mut dl,
        &mut painter,
        theme,
        state,
        w,
        h,
        dpi,
        |dl, _, r| {
            let grid_r = terminal_grid_rect(r);
            let cols = (grid_r.w / TERMINAL_CELL_WIDTH).floor().max(20.0) as usize;
            let rows = (grid_r.h / TERMINAL_LINE_HEIGHT).floor().max(10.0) as usize;
            let mut grid = Vec::with_capacity(rows);
            for y in 0..rows {
                let line = format!(
                    "  {:04} | fn scroll_line_{:04}(offset: usize) -> bool {{ offset > 0 }}  // 10k geçmiş satırı",
                    4820 + y,
                    4820 + y
                );
                let mut cells = Vec::with_capacity(cols);
                for ch in line.chars().take(cols) {
                    cells.push(Cell {
                        ch,
                        fg: if ch.is_ascii_digit() {
                            theme.colors.accent_nane
                        } else {
                            theme.colors.text_govde
                        },
                        bg: None,
                        bold: false,
                        italic: false,
                        underline: false,
                        inverse: false,
                    });
                }
                grid.push(cells);
            }
            dl.push(Command::PushClip(r));
            dl.push(Command::TermGrid {
                x: grid_r.x,
                y: grid_r.y,
                cell_w: TERMINAL_CELL_WIDTH,
                cell_h: TERMINAL_LINE_HEIGHT,
                rows: grid,
                cursor: None,
            });
            dl.push(Command::PopClip);
        },
    );
    painter.render(&dl, &Damage::full(w, h));
    painter.save_png(out_path).expect("save png");
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out_dir = root.join("research/agy-ui19");
    std::fs::create_dir_all(&out_dir).expect("create out_dir");

    // Madde 10: Code view scrolled up with visible thin scrollbar (hovered) + "En alta dön ↓" pill
    for (slug, theme_variant) in [("nane", ColorTheme::Nane), ("beyaz", ColorTheme::Beyaz)] {
        let mut state = ade_ui::sample::ui_state_code();
        state.color_theme = theme_variant;
        state.content = MainContent::ExternalTerminal { input_bar: None };
        state.terminal_scroll_history = 10_000;
        state.terminal_scroll_visible = 34;
        state.terminal_scroll_offset = 4_820;
        state.motion.interactive.insert(
            HitTarget::ScrollThumb,
            InteractiveMotion {
                hover: 0.85,
                press: 0.0,
            },
        );
        render_state_png(
            &root,
            &Theme::for_color_theme(theme_variant),
            &state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &out_dir.join(format!("scroll_code_{slug}_1x.png")),
        );
    }

    // Madde 10: Ministür view scrolled up with scrollbar + "En alta dön ↓" pill
    let mut min_state = ade_ui::sample::ui_state_ministur();
    min_state.color_theme = ColorTheme::Nane;
    min_state.view_mode = ViewMode::Ministur;
    if let MainContent::Ministur(ref mut data) = min_state.content {
        for i in 0..8 {
            data.blocks.push(MinisturBlock::UserBubble(format!(
                "Önceki görev adımını #{i} inceleyebilir misin?"
            )));
            data.blocks.push(MinisturBlock::Paragraph(vec![StyledSpan {
                text: format!(
                    "Adım #{i} tamamlandı: sanallaştırılmış liste yalnızca görünür blokları çizer ve yukarı kaydırıldığında yeni mesajlarda sıçrama yapmaz."
                ),
                kind: SpanKind::Normal,
            }]));
        }
        data.scroll_offset = 420.0;
    }
    min_state.motion.interactive.insert(
        HitTarget::ScrollThumb,
        InteractiveMotion {
            hover: 0.65,
            press: 0.0,
        },
    );
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Nane),
        &min_state,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &out_dir.join("scroll_ministur_nane_1x.png"),
    );

    // Madde 12: Quota strip in Used (default) & Remaining modes across themes + popover
    let make_quota_state = |theme_variant: ColorTheme, mode: QuotaDisplayMode, with_popover: bool| {
        let mut st = ade_ui::sample::ui_state_code();
        st.color_theme = theme_variant;
        st.quota_display_mode = mode;
        st.quota = vec![
            QuotaProviderState::Data(QuotaProviderData {
                tag: None,
                provider: Provider::Claude,
                sub_group: None,
                bars: vec![
                    QuotaBarData {
                        label: "5 saatlik".into(),
                        remaining_pct: Some(14), // 86% used (>80% warning)
                        reset_text: "2 sa 10 dk sonra".into(),
                        stale: false,
                    },
                    QuotaBarData {
                        label: "Haftalık".into(),
                        remaining_pct: Some(58), // 42% used
                        reset_text: "3 gün sonra".into(),
                        stale: false,
                    },
                ],
                note: None,
                note_stale: false,
                info_text: None,
                chip: Some(QuotaChipData {
                    label: String::new(),
                    pct_text: String::new(),
                    open: false,
                }),
            }),
            QuotaProviderState::Data(QuotaProviderData {
                tag: None,
                provider: Provider::Codex,
                sub_group: None,
                bars: vec![QuotaBarData {
                    label: "5 saatlik".into(),
                    remaining_pct: Some(58), // 42% used
                    reset_text: String::new(),
                    stale: false,
                }],
                note: Some("son güncelleme 12:50".into()),
                note_stale: false,
                info_text: None,
                chip: None,
            }),
            QuotaProviderState::Data(QuotaProviderData {
                tag: None,
                provider: Provider::Agy,
                sub_group: None,
                bars: vec![QuotaBarData {
                    label: "5 saatlik".into(),
                    remaining_pct: Some(0), // 100% used -> "doldu"
                    reset_text: "1 sa 24 dk sonra".into(),
                    stale: false,
                }],
                note: None,
                note_stale: false,
                info_text: None,
                chip: Some(QuotaChipData {
                    label: String::new(),
                    pct_text: String::new(),
                    open: with_popover,
                }),
            }),
        ];
        if with_popover {
            st.agy_popover = Some(vec![
                AgyPopoverGroup {
                    name: "Gemini".into(),
                    hint: "şu an kullanılan".into(),
                    active: true,
                    bars: vec![
                        QuotaBarData {
                            label: "5 saatlik".into(),
                            remaining_pct: Some(0),
                            reset_text: "1 sa 24 dk sonra".into(),
                            stale: false,
                        },
                        QuotaBarData {
                            label: "Haftalık".into(),
                            remaining_pct: Some(62),
                            reset_text: "4 gün sonra".into(),
                            stale: false,
                        },
                    ],
                },
                AgyPopoverGroup {
                    name: "Claude ve GPT".into(),
                    hint: "Claude ve GPT modelleri".into(),
                    active: false,
                    bars: vec![
                        QuotaBarData {
                            label: "5 saatlik".into(),
                            remaining_pct: Some(15),
                            reset_text: "2 sa 5 dk sonra".into(),
                            stale: false,
                        },
                        QuotaBarData {
                            label: "Haftalık".into(),
                            remaining_pct: Some(50),
                            reset_text: "5 gün sonra".into(),
                            stale: false,
                        },
                    ],
                },
            ]);
        }
        st
    };

    for (slug, theme_variant) in [
        ("nane", ColorTheme::Nane),
        ("beyaz", ColorTheme::Beyaz),
        ("mavi", ColorTheme::Mavi),
    ] {
        let st = make_quota_state(theme_variant, QuotaDisplayMode::Used, false);
        render_state_png(
            &root,
            &Theme::for_color_theme(theme_variant),
            &st,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &out_dir.join(format!("quota_used_{slug}_1x.png")),
        );
    }
    let st_rem = make_quota_state(ColorTheme::Nane, QuotaDisplayMode::Remaining, false);
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Nane),
        &st_rem,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &out_dir.join("quota_remaining_nane_1x.png"),
    );
    let st_pop = make_quota_state(ColorTheme::Nane, QuotaDisplayMode::Used, true);
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Nane),
        &st_pop,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &out_dir.join("quota_used_popover_nane_1x.png"),
    );

    // Madde 13: Redesigned Claude capsule (3 themes 1x, 2x HiDPI, narrow 960x720, Claude popover, probing/stale/empty states)
    for (slug, theme_variant) in [
        ("nane", ColorTheme::Nane),
        ("beyaz", ColorTheme::Beyaz),
        ("mavi", ColorTheme::Mavi),
    ] {
        let st = make_quota_state(theme_variant, QuotaDisplayMode::Used, false);
        render_state_png(
            &root,
            &Theme::for_color_theme(theme_variant),
            &st,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &out_dir.join(format!("claude_quota_after_{slug}_1x.png")),
        );
    }
    let st_2x = make_quota_state(ColorTheme::Nane, QuotaDisplayMode::Used, false);
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Nane),
        &st_2x,
        WINDOW_W,
        WINDOW_H,
        2.0,
        &out_dir.join("claude_quota_after_nane_2x.png"),
    );
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Nane),
        &st_2x,
        960.0,
        720.0,
        1.0,
        &out_dir.join("claude_quota_after_narrow_nane_1x.png"),
    );

    // Claude popover open showing 5 saatlik + Haftalık full breakdown
    let mut st_claude_pop = make_quota_state(ColorTheme::Nane, QuotaDisplayMode::Used, false);
    if let QuotaProviderState::Data(ref mut d) = st_claude_pop.quota[0]
        && let Some(ref mut chip) = d.chip
    {
        chip.open = true;
    }
    st_claude_pop.claude_popover = Some(vec![AgyPopoverGroup {
        name: "Claude".into(),
        hint: "5 saatlik ve haftalık limit".into(),
        active: true,
        bars: vec![
            QuotaBarData {
                label: "5 saatlik".into(),
                remaining_pct: Some(14),
                reset_text: "2 sa 10 dk sonra".into(),
                stale: false,
            },
            QuotaBarData {
                label: "Haftalık".into(),
                remaining_pct: Some(58),
                reset_text: "3 gün sonra".into(),
                stale: false,
            },
        ],
    }]);
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Nane),
        &st_claude_pop,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &out_dir.join("claude_quota_after_popover_nane_1x.png"),
    );

    // Claude probing + empty + stale states
    let mut st_probing = make_quota_state(ColorTheme::Nane, QuotaDisplayMode::Used, false);
    st_probing.claude_quota_probing = true;
    st_probing.quota[0] = QuotaProviderState::Unknown {
        provider: Provider::Claude,
    };
    st_probing.quota[1] = QuotaProviderState::Unknown {
        provider: Provider::Codex,
    };
    st_probing.quota_refreshing = true;
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Nane),
        &st_probing,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &out_dir.join("claude_quota_probing_nane_1x.png"),
    );

    // Madde 14: Unified grouped Settings panel ("Görünüm", "Kota", "Gelişmiş") in Nane & Beyaz
    for (slug, theme_variant) in [("nane", ColorTheme::Nane), ("beyaz", ColorTheme::Beyaz)] {
        let mut st_set = make_quota_state(theme_variant, QuotaDisplayMode::Used, false);
        st_set.settings_panel = Some(ade_ui::SettingsPanelData {
            view_mode: ViewMode::Code,
            color_theme: theme_variant,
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
        render_state_png(
            &root,
            &Theme::for_color_theme(theme_variant),
            &st_set,
            1280.0,
            720.0,
            1.0,
            &out_dir.join(format!("settings_kota_group_{slug}_1x.png")),
        );
    }

    println!("Wrote Madde 10, 12, 13 & 14 previews into {}", out_dir.display());
}
