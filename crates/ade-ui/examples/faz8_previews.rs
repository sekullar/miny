//! Headless Phase 8 visual verification generator:
//! Produces PNG proofs in `research/agy-ui14/` and `research/agy-ui14/mascots/` across themes:
//! - Ministür synthetic before/after (Claude Code TUI chrome cleaned, top-aligned, expandable tools, code/diff, mascot)
//! - Codex & agy simple Ministür with their mascots
//! - MCP confirmation dialog over MCP panel with per-server status dots + honest verified badges
//! - 8-item Settings panel including "Maskotlar (Ministür)"
//! - 2x DPI sprite-sheets for Claude, Codex, and agy mascots across all 6 moods (dark `Nane` & light `Beyaz`)

use std::{
    fs,
    path::{Path, PathBuf},
};

use ade_core::{CpuPainter, Damage, DisplayList, FontFamily, Rect, TextAlign, Weight};
use ade_ui::{
    AgentKind, ColorTheme, Confirm, MainContent, MascotMood, McpBadgeState, McpBadgeTone,
    SettingsPanelData, UiState, draw_mascot, render_main_with_terminal,
    sample::{
        McpPanelData, McpServerOption, McpServerStatus, MinisturBlock, MinisturData,
        MinisturToolRow, SpanKind, StyledSpan, TermLineBg, ToolIconKind, ViewMode,
    },
    theme::{FONT_BODY, FONT_SMALL, R_CARD, Theme, WINDOW_H, WINDOW_W},
};

fn project_root() -> PathBuf {
    PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..")
}

fn render_state_png(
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

fn render_mascot_spritesheet(
    root: &Path,
    theme: &Theme,
    agent: AgentKind,
    path: &Path,
) {
    let cols = MascotMood::ALL.len();
    let cell_w = 128.0_f32;
    let cell_h = 112.0_f32;
    let pad = 20.0_f32;
    let header_h = 44.0_f32;
    let w = pad * 2.0 + (cols as f32) * cell_w;
    let h = pad * 2.0 + header_h + cell_h * 2.0;
    let dpi = 2.0_f32;

    let mut painter = CpuPainter::new((w * dpi) as u32, (h * dpi) as u32, dpi, root);
    ade_ui::warm_up_painter(&mut painter);
    let mut dl = DisplayList::default();
    let c = &theme.colors;
    dl.background = c.bg_zemin;

    // Header
    let title = format!(
        "{} Maskot · 6 Durum × 2 Kare (48 px mantıksal @2x) · Tema: {}",
        agent.display_name(),
        theme.color_theme.label()
    );
    ade_ui::primitives::draw_text_centered(
        &mut dl,
        &mut painter,
        &title,
        pad,
        pad,
        28.0,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        None,
    );

    for (row_idx, phase) in [0u8, 1u8].into_iter().enumerate() {
        let row_y = pad + header_h + (row_idx as f32) * cell_h;
        for (col_idx, mood) in MascotMood::ALL.iter().copied().enumerate() {
            let cx = pad + (col_idx as f32) * cell_w;
            let card = Rect::new(cx + 6.0, row_y + 4.0, cell_w - 12.0, cell_h - 10.0);
            ade_ui::primitives::fill_rect_stroked(
                &mut dl,
                card,
                c.bg_blok,
                R_CARD,
                c.line_iz,
                1.0,
            );
            let sprite_sz = 48.0;
            draw_mascot(
                &mut dl,
                theme,
                agent,
                mood,
                phase,
                card.x + (card.w - sprite_sz) * 0.5,
                card.y + 12.0,
                sprite_sz,
            );
            let caption = format!("{} · k{}", mood.label_tr(), phase);
            ade_ui::primitives::draw_text_centered(
                &mut dl,
                &mut painter,
                &caption,
                card.x + card.w * 0.5,
                card.y + card.h - 24.0,
                18.0,
                FONT_SMALL - 1.0,
                FontFamily::Ui,
                Weight::Regular,
                c.text_soluk,
                TextAlign::Center,
                Some(card.w - 8.0),
            );
        }
    }

    painter.render(&dl, &Damage::full(w, h));
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).expect("create mascots output dir");
    }
    painter.save_png(path).expect("save spritesheet png");
    println!("Wrote {}", path.display());
}

fn synthetic_before_ministur_state() -> UiState {
    // Reproduces the exact failure modes observed before FAZ 8:
    // raw block-art banner, raw weekly limit + glued horizontal rules, placeholder `Try "..."`
    // mistakenly turned into a UserBubble, raw status line `auto mode on · ← 1 agent`.
    let mut state = ade_ui::sample::ui_state_code();
    state.view_mode = ViewMode::Ministur;
    state.active_mcp_badge = Some(McpBadgeState {
        label: "MCP · 2".into(),
        tone: McpBadgeTone::Active,
    });
    state.content = MainContent::Ministur(MinisturData {
        zoom: 1.0,
        model_label: None,
        session_meta: None,
        notices: Vec::new(),
        empty_state: None,
        blocks: vec![
            MinisturBlock::Paragraph(vec![StyledSpan {
                text: " ▐▛███▜▌   Claude Code v2.1.318\n▝▜█████▛▘  Opus 4.6 · Claude Max\n  ▘▘ ▝▝    C:\\projeler\\synthetic-app\nYou've used 93% of your weekly limit · resets Thu 14:00\nUpdate available · run winget upgrade Anthropic.ClaudeCode────────────────────────".into(),
                kind: SpanKind::Normal,
            }]),
            MinisturBlock::UserBubble(
                "Try \"create a util logging.py that formats structured logs\"".into(),
            ),
            MinisturBlock::Paragraph(vec![StyledSpan {
                text: "────────────────────────────────────────────────────────────────────────────────\nauto mode on (shift+tab to cycle) · ← 1 agent                 ? for shortcuts".into(),
                kind: SpanKind::Normal,
            }]),
        ],
        placeholder: "Mesajınızı yazın…".into(),
        composer_text: None,
        composer_cursor: None,
        composer_selection: None,
        attachments: Vec::new(),
        quick_replies: Vec::new(),
        cancel_queued: false,
        chips: Vec::new(),
        send_label: "Gönder".into(),
        scroll_offset: 0.0,
        mascot_agent: None,
        mascot_mood: MascotMood::Idle,
    });
    state
}

fn synthetic_after_ministur_state(theme: ColorTheme) -> UiState {
    let mut state = ade_ui::sample::ui_state_code();
    state.color_theme = theme;
    state.view_mode = ViewMode::Ministur;
    state.active_mcp_badge = Some(McpBadgeState {
        label: "MCP · 2/2 aktif".into(),
        tone: McpBadgeTone::Active,
    });
    state.content = MainContent::Ministur(MinisturData {
        zoom: 1.0,
        model_label: None,
        session_meta: Some(
            "Claude Code v2.1.318 · Opus 4.6 · Claude Max · C:\\projeler\\synthetic-app".into(),
        ),
        notices: vec![
            "Haftalık limit: %93".into(),
            "Claude Code güncellemesi mevcut".into(),
            "auto mode · 1 agent".into(),
        ],
        empty_state: None,
        blocks: vec![
            MinisturBlock::UserBubble(
                "Süreç önbelleği hatasını özetle ve gereksiz alt süreç çağrısını kaldır.".into(),
            ),
            MinisturBlock::Thinking("Düşünüyor… · süreç yenileme maliyeti incelendi".into()),
            MinisturBlock::ToolGroup(vec![
                MinisturToolRow {
                    id: 0,
                    icon: ToolIconKind::FileRead,
                    verb: "Dosya okudu".into(),
                    target: "src/cache.rs".into(),
                    summary: "2 satır".into(),
                    detail: Some(
                        "142 lines read from src/cache.rs\nfn refresh_cache(prev_hash: u64) -> bool".into(),
                    ),
                    expanded: true,
                },
                MinisturToolRow {
                    id: 1,
                    icon: ToolIconKind::Search,
                    verb: "Aradı".into(),
                    target: "\"tasklist\" · src/".into(),
                    summary: "2 eşleşme".into(),
                    detail: Some("src/cache.rs:40  spawn_list()\nsrc/cache.rs:88  refresh()".into()),
                    expanded: false,
                },
            ]),
            MinisturBlock::Paragraph(vec![
                StyledSpan {
                    text: "Sorun bulundu: ".into(),
                    kind: SpanKind::Normal,
                },
                StyledSpan {
                    text: "refresh_cache()".into(),
                    kind: SpanKind::InlineCode,
                },
                StyledSpan {
                    text: " her örneklemde yeni alt süreç açıyor. Parmak izi aynı kaldığında erken dönen yalın kontrol eklendi.".into(),
                    kind: SpanKind::Normal,
                },
            ]),
            MinisturBlock::CodeBlock {
                language: Some("rust".into()),
                lines: vec![
                    "pub fn should_refresh(hash: u64, prev: u64) -> bool {".into(),
                    "    hash != prev".into(),
                    "}".into(),
                ],
            },
            MinisturBlock::EditWithDiff {
                file: "src/cache.rs".into(),
                added: 1,
                removed: 1,
                lines: vec![
                    (TermLineBg::DiffDel, "- let changed = spawn_list();".into()),
                    (
                        TermLineBg::DiffAdd,
                        "+ let changed = should_refresh(hash, prev_hash);".into(),
                    ),
                ],
                more_label: String::new(),
            },
        ],
        placeholder: "Mesajınızı yazın…".into(),
        composer_text: None,
        composer_cursor: None,
        composer_selection: None,
        attachments: Vec::new(),
        quick_replies: Vec::new(),
        cancel_queued: false,
        chips: Vec::new(),
        send_label: "Gönder".into(),
        scroll_offset: 0.0,
        mascot_agent: Some(AgentKind::Claude),
        mascot_mood: MascotMood::Working,
    });
    state
}

fn main() {
    let root = project_root();
    let dir = root.join("research/agy-ui14");
    let mascot_dir = dir.join("mascots");
    fs::create_dir_all(&mascot_dir).expect("create research/agy-ui14/mascots");

    // 1. Ministür before/after comparison PNGs (Nane + Beyaz)
    let before = synthetic_before_ministur_state();
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Nane),
        &before,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &dir.join("ministur_before_raw_nane_1x.png"),
    );

    for variant in [ColorTheme::Nane, ColorTheme::Beyaz] {
        let after = synthetic_after_ministur_state(variant);
        render_state_png(
            &root,
            &Theme::for_color_theme(variant),
            &after,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join(format!("ministur_after_{}_1x.png", variant.slug())),
        );
    }

    // 2. Codex & agy simple Ministür with mascots (Mavi & Beyaz)
    let mut codex_state = ade_ui::sample::ui_state_code();
    codex_state.color_theme = ColorTheme::Mavi;
    codex_state.view_mode = ViewMode::Ministur;
    codex_state.content = MainContent::Ministur(MinisturData {
        zoom: 1.0,
        model_label: None,
        session_meta: Some("OpenAI Codex v0.18.0 · C:\\projeler\\synthetic-app".into()),
        notices: vec!["92% context left".into()],
        empty_state: None,
        blocks: vec![
            MinisturBlock::UserBubble("Ayrıştırıcı için sınır durumu testlerini ekle.".into()),
            MinisturBlock::ToolGroup(vec![MinisturToolRow {
                id: 0,
                icon: ToolIconKind::Search,
                verb: "Komut".into(),
                target: "cargo test -p ade-app --offline".into(),
                summary: "62 geçti".into(),
                detail: Some("test result: ok. 62 passed; 0 failed".into()),
                expanded: false,
            }]),
            MinisturBlock::Paragraph(vec![StyledSpan {
                text: "Sınır durumu testleri eklendi ve çevrimdışı test paketi sorunsuz geçti.".into(),
                kind: SpanKind::Normal,
            }]),
        ],
        placeholder: "Codex'e mesajınızı yazın…".into(),
        composer_text: None,
        composer_cursor: None,
        composer_selection: None,
        attachments: Vec::new(),
        quick_replies: Vec::new(),
        cancel_queued: false,
        chips: Vec::new(),
        send_label: "Gönder".into(),
        scroll_offset: 0.0,
        mascot_agent: Some(AgentKind::Codex),
        mascot_mood: MascotMood::Finished,
    });
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Mavi),
        &codex_state,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &dir.join("ministur_codex_mavi_1x.png"),
    );

    let mut agy_state = ade_ui::sample::ui_state_code();
    agy_state.color_theme = ColorTheme::Beyaz;
    agy_state.view_mode = ViewMode::Ministur;
    agy_state.content = MainContent::Ministur(MinisturData {
        zoom: 1.0,
        model_label: None,
        session_meta: Some("agy v1.2 · Gemini · C:\\projeler\\synthetic-app".into()),
        notices: Vec::new(),
        empty_state: None,
        blocks: vec![
            MinisturBlock::UserBubble("Release derlemesini al ve boşta CPU'yu ölç.".into()),
            MinisturBlock::Thinking("Düşünüyor… · derleme adımı planlandı".into()),
            MinisturBlock::ApprovalCard {
                command: "cargo build --release -p ade-app --offline".into(),
                description: "agy onayınızı bekliyor".into(),
                allow_btn: "İzin ver".into(),
                always_btn: "Her zaman".into(),
                deny_btn: "Reddet".into(),
            },
        ],
        placeholder: "agy'ye mesajınızı yazın…".into(),
        composer_text: None,
        composer_cursor: None,
        composer_selection: None,
        attachments: Vec::new(),
        quick_replies: Vec::new(),
        cancel_queued: false,
        chips: Vec::new(),
        send_label: "Gönder".into(),
        scroll_offset: 0.0,
        mascot_agent: Some(AgentKind::Agy),
        mascot_mood: MascotMood::WaitingApproval,
    });
    render_state_png(
        &root,
        &Theme::for_color_theme(ColorTheme::Beyaz),
        &agy_state,
        WINDOW_W,
        WINDOW_H,
        1.0,
        &dir.join("ministur_agy_beyaz_1x.png"),
    );

    // 3. MCP panel status dots + honest warning badge + Confirm modal (Nane & Beyaz)
    for variant in [ColorTheme::Nane, ColorTheme::Beyaz] {
        let mut mcp_confirm = ade_ui::sample::ui_state_code();
        mcp_confirm.color_theme = variant;
        mcp_confirm.active_mcp_count = Some(2);
        mcp_confirm.active_mcp_badge = Some(McpBadgeState {
            label: "MCP · 1/2 çalışmıyor".into(),
            tone: McpBadgeTone::Warning,
        });
        mcp_confirm.mcp_panel = Some(McpPanelData {
            title: "MCP belleği".into(),
            session_name: "fix/tasklist-cpu".into(),
            subtitle: "Oturum MCP'siz başlar. Kaydet onay sonrası yalnızca bu oturumu --continue ile yeniler.".into(),
            servers: vec![
                McpServerOption {
                    name: "filesystem".into(),
                    detail: "stdio · npx.cmd".into(),
                    ram_mb: 0,
                    enabled: true,
                    status: McpServerStatus::Active,
                },
                McpServerOption {
                    name: "postgres-dev".into(),
                    detail: "stdio · mcp-postgres.exe · proje".into(),
                    ram_mb: 0,
                    enabled: true,
                    status: McpServerStatus::NotRunning,
                },
                McpServerOption {
                    name: "github-docs".into(),
                    detail: "http".into(),
                    ram_mb: 0,
                    enabled: true,
                    status: McpServerStatus::PendingApply,
                },
                McpServerOption {
                    name: "browser-devtools".into(),
                    detail: "stdio · npx.cmd".into(),
                    ram_mb: 0,
                    enabled: false,
                    status: McpServerStatus::NotSelected,
                },
            ],
            save_btn: "Kaydet ve devam et".into(),
            cancel_btn: "Vazgeç".into(),
        });
        mcp_confirm.confirm = Some(Confirm {
            title: "MCP değişiklikleri uygulansın mı?".into(),
            body: "Bu oturum yeniden başlatılacak (--continue ile devam eder). 3 MCP etkinleştirilecek: filesystem, postgres-dev, github-docs. Onaylıyor musun?".into(),
            ok: "Onayla".into(),
            cancel: "Vazgeç".into(),
            destructive: false,
        });
        render_state_png(
            &root,
            &Theme::for_color_theme(variant),
            &mcp_confirm,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join(format!("mcp_confirm_{}_1x.png", variant.slug())),
        );

        // Also render MCP panel alone (without confirm) so all 4 status dots are fully visible!
        mcp_confirm.confirm = None;
        render_state_png(
            &root,
            &Theme::for_color_theme(variant),
            &mcp_confirm,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join(format!("mcp_panel_status_{}_1x.png", variant.slug())),
        );
    }

    // 4. Settings panel with 8th setting "Maskotlar (Ministür)" (Nane & Beyaz)
    for variant in [ColorTheme::Nane, ColorTheme::Beyaz] {
        let mut set_state = ade_ui::sample::ui_state_code();
        set_state.color_theme = variant;
        set_state.active_mcp_badge = Some(McpBadgeState {
            label: "MCP · 2/2 aktif".into(),
            tone: McpBadgeTone::Active,
        });
        set_state.settings_panel = Some(SettingsPanelData {
            view_mode: ViewMode::Ministur,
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
            ministur_mascots: true,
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
            &Theme::for_color_theme(variant),
            &set_state,
            WINDOW_W,
            WINDOW_H,
            1.0,
            &dir.join(format!("settings_8items_{}_1x.png", variant.slug())),
        );
    }

    // 5. Mascot sprite-sheets (3 agents × 2 themes: Nane dark & Beyaz light) @2x DPI
    for variant in [ColorTheme::Nane, ColorTheme::Beyaz] {
        let theme = Theme::for_color_theme(variant);
        for (agent, slug) in [
            (AgentKind::Claude, "claude"),
            (AgentKind::Codex, "codex"),
            (AgentKind::Agy, "agy"),
        ] {
            render_mascot_spritesheet(
                &root,
                &theme,
                agent,
                &mascot_dir.join(format!("{slug}_spritesheet_{}_2x.png", variant.slug())),
            );
        }
    }

    println!("FAZ 8 HEADLESS PREVIEWS DONE.");
}
