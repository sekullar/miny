use std::path::{Path, PathBuf};

use ade_core::{CpuPainter, Damage, DisplayList};
use ade_ui::mascots::MascotMood;
use ade_ui::sample::{MinisturData, MinisturEmptyState, ViewMode};
use ade_ui::{AgentKind, ColorTheme, MainContent, McpBadgeState, McpBadgeTone, Theme, UiState};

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
    let _ = ade_ui::render_main_with_terminal(&mut dl, &mut painter, theme, state, w, h, dpi, |_, _, _| {});
    painter.render(&dl, &Damage::full(w, h));
    painter.save_png(out_path).expect("save png");
}

fn empty_ministur_state(theme: ColorTheme, agent: AgentKind, with_mascot: bool) -> UiState {
    let mut state = ade_ui::sample::ui_state_code();
    state.color_theme = theme;
    state.view_mode = ViewMode::Ministur;
    state.active_mcp_badge = Some(McpBadgeState {
        label: "MCP".into(),
        tone: McpBadgeTone::Neutral,
    });
    let (label, model, placeholder) = match agent {
        AgentKind::Claude => ("Claude Code", Some("Opus 4.6".to_owned()), "Mesajınızı yazın…"),
        AgentKind::Codex => ("Codex", Some("gpt-5-codex".to_owned()), "Codex'e mesajınızı yazın…"),
        AgentKind::Agy => ("agy", Some("Gemini 3 Pro".to_owned()), "agy'ye mesajınızı yazın…"),
        AgentKind::Shell => ("Kabuk", None, "Komut yazın…"),
    };
    state.content = MainContent::Ministur(MinisturData {
        zoom: 1.0,
        model_label: None,
        session_meta: None,
        notices: vec!["auto mode · 1 agent".into()],
        empty_state: Some(MinisturEmptyState {
            agent,
            agent_label: label.into(),
            model,
            folder: Some(r"C:\projeler\miny".into()),
        }),
        blocks: Vec::new(),
        placeholder: placeholder.into(),
        composer_text: None,
        composer_cursor: None,
        composer_selection: None,
        attachments: Vec::new(),
        quick_replies: Vec::new(),
        cancel_queued: false,
        chips: Vec::new(),
        send_label: "Gönder".into(),
        scroll_offset: 0.0,
        mascot_agent: with_mascot.then_some(agent),
        mascot_mood: MascotMood::Idle,
    });
    state
}

fn main() {
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let out_dir = root.join("research/agy-ui18");
    std::fs::create_dir_all(&out_dir).expect("create out_dir");

    // Madde 3: Ministür empty welcome screen across 3 themes (Nane, Beyaz, Mavi)
    let cases = [
        ("nane", ColorTheme::Nane, AgentKind::Claude, true),
        ("beyaz", ColorTheme::Beyaz, AgentKind::Claude, true),
        ("mavi", ColorTheme::Mavi, AgentKind::Codex, false),
    ];
    for (slug, theme, agent, mascot) in cases {
        let state = empty_ministur_state(theme, agent, mascot);
        render_state_png(
            &root,
            &Theme::for_color_theme(theme),
            &state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &out_dir.join(format!("ministur_empty_{slug}_1x.png")),
        );
    }

    // Madde 4: Roaming & sleeping mascots on safe bottom promenade strip
    let mut roam_state = ade_ui::sample::ui_state_code();
    roam_state.color_theme = ColorTheme::Nane;
    roam_state.view_mode = ViewMode::Ministur;
    let mut roam_data = ade_ui::sample::ministur_main();
    roam_data.mascot_agent = Some(AgentKind::Claude);
    roam_data.mascot_mood = MascotMood::Thinking;
    roam_state.content = MainContent::Ministur(roam_data);
    roam_state.motion.mascot_pose = ade_ui::MascotPose {
        x_norm: 0.34,
        hop_y: -3.0,
        facing_left: true,
        walk_frame: 1,
        behavior: ade_ui::MascotBehavior::Walking,
    };
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Nane),
        &roam_state,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &out_dir.join("ministur_mascot_roaming_nane_1x.png"),
    );

    let mut sleep_state = ade_ui::sample::ui_state_code();
    sleep_state.color_theme = ColorTheme::Beyaz;
    sleep_state.view_mode = ViewMode::Ministur;
    let mut sleep_data = ade_ui::sample::ministur_main();
    sleep_data.blocks.retain(|b| !matches!(b, ade_ui::sample::MinisturBlock::Thinking(_)));
    sleep_data.mascot_agent = Some(AgentKind::Agy);
    sleep_data.mascot_mood = MascotMood::Idle;
    sleep_state.content = MainContent::Ministur(sleep_data);
    sleep_state.motion.mascot_pose = ade_ui::MascotPose {
        x_norm: 0.82,
        hop_y: 0.0,
        facing_left: false,
        walk_frame: 0,
        behavior: ade_ui::MascotBehavior::Sleeping,
    };
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Beyaz),
        &sleep_state,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &out_dir.join("ministur_mascot_sleeping_beyaz_1x.png"),
    );

    // Madde 8: Quota bar BEFORE (cluttered 6-element agy capsule) vs AFTER (simplified + depleted)
    {
        use ade_ui::sample::{Provider, QuotaChipData, QuotaProviderData, quota_bar};
        use ade_ui::{AgyPopoverGroup, QuotaProviderState};

        let claude_bar = QuotaProviderState::Data(QuotaProviderData {
            tag: None,
            provider: Provider::Claude,
            sub_group: None,
            bars: vec![
                quota_bar("5 saatlik", Some(62), "2 sa 10 dk sonra", false),
                quota_bar("Haftalık", Some(78), "3 gün sonra", false),
            ],
            note: None,
            note_stale: false,
            info_text: None,
            chip: None,
        });
        let codex_bar = QuotaProviderState::Data(QuotaProviderData {
            tag: None,
            provider: Provider::Codex,
            sub_group: None,
            bars: vec![quota_bar("30 günlük", Some(54), "18 gün sonra", false)],
            note: Some("son güncelleme 12:50".into()),
            note_stale: false,
            info_text: None,
            chip: None,
        });

        // BEFORE: cluttered agy capsule with sub_group + 2 bars + verbose C/GPT %50 text chip
        let mut before_state = ade_ui::sample::ui_state_code();
        before_state.color_theme = ColorTheme::Nane;
        before_state.quota = vec![
            claude_bar.clone(),
            codex_bar.clone(),
            QuotaProviderState::Data(QuotaProviderData {
                tag: None,
                provider: Provider::Agy,
                sub_group: Some("Gemini".into()),
                bars: vec![
                    quota_bar("5 saatlik", Some(0), "1 sa 24 dk sonra", false),
                    quota_bar("Haftalık", Some(89), "5 gün sonra", false),
                ],
                note: None,
                note_stale: false,
                info_text: None,
                chip: Some(QuotaChipData {
                    label: "Claude ve GPT".into(),
                    pct_text: "%50".into(),
                    open: false,
                }),
            }),
        ];
        render_state_png(
            &root,
            &Theme::for_color_theme(ColorTheme::Nane),
            &before_state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &out_dir.join("quota_before_nane_1x.png"),
        );

        // AFTER: clean simplified agy capsule (depleted Gemini: "doldu · 1 sa 24 dk sonra yenilenir" + chevron)
        let after_quota = vec![
            claude_bar.clone(),
            codex_bar.clone(),
            QuotaProviderState::Data(QuotaProviderData {
                tag: None,
                provider: Provider::Agy,
                sub_group: None,
                bars: vec![quota_bar("5 saatlik", Some(0), "1 sa 24 dk sonra", false)],
                note: None,
                note_stale: false,
                info_text: None,
                chip: Some(QuotaChipData {
                    label: String::new(),
                    pct_text: String::new(),
                    open: false,
                }),
            }),
        ];
        for (slug, theme) in [
            ("nane", ColorTheme::Nane),
            ("beyaz", ColorTheme::Beyaz),
            ("mavi", ColorTheme::Mavi),
        ] {
            let mut st = ade_ui::sample::ui_state_code();
            st.color_theme = theme;
            st.quota = after_quota.clone();
            render_state_png(
                &root,
                &Theme::for_color_theme(theme),
                &st,
                WINDOW_W,
                WINDOW_H,
                1.0,
                &out_dir.join(format!("quota_after_{slug}_1x.png")),
            );
        }

        // AFTER with 2-group popover open (all groups × 5h/weekly preserved on click)
        let mut pop_state = ade_ui::sample::ui_state_code();
        pop_state.color_theme = ColorTheme::Nane;
        pop_state.quota = after_quota.clone();
        if let QuotaProviderState::Data(ref mut agy_d) = pop_state.quota[2]
            && let Some(ref mut chip) = agy_d.chip
        {
            chip.open = true;
        }
        pop_state.agy_popover = Some(vec![
            AgyPopoverGroup {
                name: "Gemini".into(),
                hint: "şu an kullanılan".into(),
                active: true,
                bars: vec![
                    quota_bar("5 saatlik", Some(0), "1 sa 24 dk sonra", false),
                    quota_bar("Haftalık", Some(89), "5 gün sonra", false),
                ],
            },
            AgyPopoverGroup {
                name: "Claude ve GPT".into(),
                hint: "Claude ve GPT modelleri".into(),
                active: false,
                bars: vec![
                    quota_bar("5 saatlik", Some(64), "1 sa sonra", false),
                    quota_bar("Haftalık", Some(50), "5 gün sonra", false),
                ],
            },
        ]);
        render_state_png(
            &root,
            &Theme::for_color_theme(ColorTheme::Nane),
            &pop_state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &out_dir.join("quota_after_popover_nane_1x.png"),
        );

        // AFTER on narrow window (960×720) to verify responsive step-down & zero overflow
        let mut narrow_state = ade_ui::sample::ui_state_code();
        narrow_state.color_theme = ColorTheme::Nane;
        narrow_state.quota = after_quota;
        render_state_png(
            &root,
            &Theme::for_color_theme(ColorTheme::Nane),
            &narrow_state,
            960.0,
            720.0,
            1.0,
            &out_dir.join("quota_after_narrow_nane_1x.png"),
        );
    }

    println!("faz12_previews written to {}", out_dir.display());
}
