use ade_core::{CpuPainter, DisplayList};

use crate::quota::draw_quota_board;
use crate::render::render_main_inner;
use crate::sample;
use crate::theme::{QUOTA_BOARD_H, QUOTA_BOARD_W, Theme, WINDOW_H, WINDOW_W};

/// Descriptor for a rendered static screen.
pub struct BuiltScreen {
    pub name: &'static str,
    pub logical_w: f32,
    pub logical_h: f32,
    pub display_list: DisplayList,
}

fn build_state_screen(
    name: &'static str,
    painter: &mut CpuPainter,
    theme: &Theme,
    state: &crate::state::UiState,
    dpi: f32,
) -> BuiltScreen {
    let mut dl = DisplayList::default();
    render_main_inner(&mut dl, painter, theme, state, WINDOW_W, WINDOW_H, dpi);
    BuiltScreen {
        name,
        logical_w: WINDOW_W,
        logical_h: WINDOW_H,
        display_list: dl,
    }
}

/// Screen 1: Main window in Code theme (`design/checkpoint4/Main.dc.html`).
pub fn build_main_code(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "01_main_code",
        painter,
        theme,
        &sample::ui_state_code(),
        1.0,
    )
}

/// Screen 1 at custom DPI scale (e.g. `1.25` or `1.5` for fractional DPI verification).
pub fn build_main_code_dpi(
    name: &'static str,
    painter: &mut CpuPainter,
    theme: &Theme,
    dpi: f32,
) -> BuiltScreen {
    build_state_screen(name, painter, theme, &sample::ui_state_code(), dpi)
}

/// Screen 2: Ministür theme view with Thinking / File Read / Edit+Diff / Delegation / Approval blocks.
pub fn build_ministur(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "02_ministur",
        painter,
        theme,
        &sample::ui_state_ministur(),
        1.0,
    )
}

/// Screen 3: All 6 Quota strip variants (`design/checkpoint4/Kota.dc.html`).
pub fn build_quota_states(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    let mut dl = DisplayList {
        background: theme.colors.bg_zemin,
        ..Default::default()
    };
    draw_quota_board(
        &mut dl,
        painter,
        theme,
        QUOTA_BOARD_W,
        &sample::quota_all_scenarios(),
    );

    BuiltScreen {
        name: "03_quota_states",
        logical_w: QUOTA_BOARD_W,
        logical_h: QUOTA_BOARD_H,
        display_list: dl,
    }
}

/// Screen 4: Pale-yellow RAM warning banner inside the live session view (`Durumlar.dc.html`).
pub fn build_ram_warning(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "04_ram_warning",
        painter,
        theme,
        &sample::ui_state_ram_warning(),
        1.0,
    )
}

/// Screen 5: Multi-agent delegation indicators + per-session MCP panel + bottom-right GPU prompt.
pub fn build_delegation_gpu_mcp(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "05_delegation_gpu_mcp",
        painter,
        theme,
        &sample::ui_state_delegation_gpu_mcp(),
        1.0,
    )
}

/// Screen 6 (Phase 4a): Floating "Yeni oturum" picker panel open.
pub fn build_picker_open(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "06_picker_open",
        painter,
        theme,
        &sample::ui_state_picker_open(),
        1.0,
    )
}

/// Screen 7 (Phase 4a): Session row context menu + focused search box with text and caret.
pub fn build_context_menu(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "07_context_menu",
        painter,
        theme,
        &sample::ui_state_context_menu(),
        1.0,
    )
}

/// Screen 8 (Phase 4a): End-session confirmation modal dialog.
pub fn build_confirm_dialog(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "08_confirm_dialog",
        painter,
        theme,
        &sample::ui_state_confirm_dialog(),
        1.0,
    )
}

/// Screen 9 (Phase 4a): Error/Finished/ClosedTab/NotFound rows, error tab dot, process-exited
/// restart strip below terminal, and bottom-right toast.
pub fn build_status_error_exited(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "09_status_error_exited",
        painter,
        theme,
        &sample::ui_state_status_error_exited(),
        1.0,
    )
}

/// Screen 10 (Phase 4a): Unknown quota strip ("veri yok" in muted gray) + ADE/app RAM footer.
pub fn build_quota_unknown(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "10_quota_unknown",
        painter,
        theme,
        &sample::ui_state_quota_unknown(),
        1.0,
    )
}

/// Screen 11 (Phase 4b.1): Live agy 2-group quota popover open above the quota strip.
pub fn build_agy_popover(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "11_agy_popover",
        painter,
        theme,
        &sample::ui_state_agy_popover(),
        1.0,
    )
}

fn welcome_state(
    sessions: Vec<crate::render::WelcomeSession>,
    unexpected_close: bool,
) -> crate::UiState {
    crate::UiState {
        content: crate::MainContent::Welcome {
            sessions,
            unexpected_close,
        },
        ..crate::UiState::default()
    }
}

pub fn build_welcome_recent(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "12_welcome_recent",
        painter,
        theme,
        &welcome_state(
            vec![
                crate::render::WelcomeSession {
                    agent: crate::AgentKind::Claude,
                    title: "Design review".into(),
                    folder: "C:\\work\\Miny".into(),
                    age: "12 dk önce".into(),
                },
                crate::render::WelcomeSession {
                    agent: crate::AgentKind::Codex,
                    title: "Tests".into(),
                    folder: "C:\\work\\sample".into(),
                    age: "2 saat önce".into(),
                },
            ],
            false,
        ),
        1.0,
    )
}

pub fn build_welcome_empty(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "13_welcome_empty",
        painter,
        theme,
        &welcome_state(Vec::new(), false),
        1.0,
    )
}

pub fn build_welcome_unclean(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    build_state_screen(
        "14_welcome_unclean",
        painter,
        theme,
        &welcome_state(
            vec![crate::render::WelcomeSession {
                agent: crate::AgentKind::Claude,
                title: "Recent work".into(),
                folder: "C:\\work\\Miny".into(),
                age: "az önce".into(),
            }],
            true,
        ),
        1.0,
    )
}

pub fn build_ministur_synthetic(painter: &mut CpuPainter, theme: &Theme) -> BuiltScreen {
    use crate::sample::{
        MinisturBlock, MinisturData, MinisturToolRow, SpanKind, StyledSpan, TermLineBg,
        ToolIconKind,
    };
    let mut state = sample::ui_state_code();
    state.view_mode = crate::sample::ViewMode::Ministur;
    state.content = crate::MainContent::Ministur(MinisturData {
        zoom: 1.0,
        model_label: None,
        session_meta: Some("Claude Code · Opus · synthetic-workspace".into()),
        notices: Vec::new(),
        empty_state: None,
        blocks: vec![
            MinisturBlock::UserBubble("synthetic request: summarize the sample module".into()),
            MinisturBlock::Thinking("Düşünüyor…".into()),
            MinisturBlock::ToolGroup(vec![
                MinisturToolRow {
                    id: 0,
                    icon: ToolIconKind::FileRead,
                    verb: "Dosya okudu".into(),
                    target: "src/example.rs".into(),
                    summary: "örnek fixture".into(),
                    detail: None,
                    expanded: false,
                },
                MinisturToolRow {
                    id: 1,
                    icon: ToolIconKind::Search,
                    verb: "Aradı".into(),
                    target: "sample_symbol".into(),
                    summary: "2 eşleşme".into(),
                    detail: None,
                    expanded: false,
                },
                MinisturToolRow {
                    id: 2,
                    icon: ToolIconKind::Edit,
                    verb: "Düzenledi".into(),
                    target: "src/example.rs".into(),
                    summary: "sentetik değişiklik".into(),
                    detail: None,
                    expanded: false,
                },
            ]),
            MinisturBlock::EditWithDiff {
                file: "src/example.rs".into(),
                added: 1,
                removed: 1,
                lines: vec![
                    (TermLineBg::DiffDel, "- old_sample_value".into()),
                    (TermLineBg::DiffAdd, "+ new_sample_value".into()),
                ],
                more_label: "sentetik diff".into(),
            },
            MinisturBlock::Paragraph(vec![StyledSpan {
                text: "The synthetic fixture keeps unknown output as readable text.".into(),
                kind: SpanKind::Normal,
            }]),
            MinisturBlock::ApprovalCard {
                command: "cargo test --offline".into(),
                description: "Sentetik onay istemi".into(),
                allow_btn: "İzin ver".into(),
                always_btn: "Her zaman".into(),
                deny_btn: "Reddet".into(),
            },
        ],
        placeholder: "Sentetik ileti…".into(),
        composer_text: None,
        composer_cursor: None,
        composer_selection: None,
        attachments: Vec::new(),
        quick_replies: Vec::new(),
        cancel_queued: false,
        chips: vec![("Dosya".into(), false)],
        send_label: "Gönder".into(),
        scroll_offset: 0.0,
        mascot_agent: None,
        mascot_mood: crate::mascots::MascotMood::Idle,
    });
    build_state_screen("15_ministur_synthetic", painter, theme, &state, 1.0)
}

/// Build all static screens (5 checkpoint4 + 5 Phase 4a + 1 Phase 4b.1 agy popover screen).
pub fn build_all_screens(painter: &mut CpuPainter, theme: &Theme) -> Vec<BuiltScreen> {
    vec![
        build_main_code(painter, theme),
        build_ministur(painter, theme),
        build_quota_states(painter, theme),
        build_ram_warning(painter, theme),
        build_delegation_gpu_mcp(painter, theme),
        build_picker_open(painter, theme),
        build_context_menu(painter, theme),
        build_confirm_dialog(painter, theme),
        build_status_error_exited(painter, theme),
        build_quota_unknown(painter, theme),
        build_agy_popover(painter, theme),
        build_welcome_recent(painter, theme),
        build_welcome_empty(painter, theme),
        build_welcome_unclean(painter, theme),
        build_ministur_synthetic(painter, theme),
    ]
}
