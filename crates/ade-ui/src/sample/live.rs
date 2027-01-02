//! Real-data Phase 4 `UiState` sample datasets (existing checkpoint4 screens + new Phase 4a views).

use crate::render::MainContent;
use crate::sample::{
    AgyPopoverGroup, ChildSessionItem, ContextRing, Provider, SubtextTone, ViewMode,
    code_terminal_main, code_terminal_ram_session, gpu_prompt_notification, mcp_session_panel,
    ministur_delegation_showcase, ministur_main, quota_bar, quota_default_code,
    quota_default_ministur, ram_warning_banner,
};
use crate::state::{
    AgentKind, Banner, Confirm, ContextMenu, FolderValidation, Picker, PickerFocus,
    QuotaProviderState, SessionEntry, SessionStatus, Toast, ToastTone, UiState,
};

const MIB: u64 = 1024 * 1024;
const GIB: u64 = 1024 * 1024 * 1024;

/// Real-data session list matching `01_main_code` (`Main.dc.html`).
pub fn sessions_default_code() -> Vec<SessionEntry> {
    vec![
        SessionEntry {
            id: "s-tasklist".into(),
            agent: AgentKind::Claude,
            title: "fix/tasklist-cpu".into(),
            project: "sentinel-hub".into(),
            folder_path: Some("~/projeler/sentinel-hub".into()),
            status: SessionStatus::Running,
            ram_bytes: Some(412 * MIB),
            context_remaining: Some(0.64),
            context_stale: false,
            branch_count: 1,
            branch_expanded: None,
            unread: false,
            elapsed: Some("3 dk".into()),
            subtitle_override: None,
            children: vec![ChildSessionItem {
                title: "Codex'e: testleri yaz".into(),
                sub: "çalışıyor · 2 dk".into(),
                provider: Provider::Codex,
                context: ContextRing::Known {
                    remaining_pct: 92,
                    stale: false,
                },
                running: true,
                error: false,
                sub_tone: SubtextTone::Normal,
            }],
        },
        SessionEntry {
            id: "s-log-rot".into(),
            agent: AgentKind::Claude,
            title: "Hub log rotasyonu".into(),
            project: "sentinel-hub".into(),
            folder_path: Some("~/projeler/sentinel-hub".into()),
            status: SessionStatus::WaitingApproval,
            ram_bytes: Some(286 * MIB),
            context_remaining: Some(0.48),
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: false,
            elapsed: Some("11 dk".into()),
            subtitle_override: None,
            children: vec![],
        },
        SessionEntry {
            id: "s-ses-odagi".into(),
            agent: AgentKind::Claude,
            title: "fix/ses-odağı".into(),
            project: "viola".into(),
            folder_path: Some("~/projeler/viola".into()),
            status: SessionStatus::Finished,
            ram_bytes: Some(198 * MIB),
            context_remaining: Some(0.22),
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: true,
            elapsed: Some("24 dk".into()),
            subtitle_override: None,
            children: vec![],
        },
        SessionEntry {
            id: "s-mini-oynatici".into(),
            agent: AgentKind::Agy,
            title: "Mini oynatıcı yayı".into(),
            project: "viola".into(),
            folder_path: Some("~/projeler/viola".into()),
            status: SessionStatus::ClosedTab,
            ram_bytes: Some(154 * MIB),
            context_remaining: Some(0.81),
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: false,
            elapsed: None,
            subtitle_override: None,
            children: vec![],
        },
        SessionEntry {
            id: "s-perfforge".into(),
            agent: AgentKind::Claude,
            title: "Windows performans aracı".into(),
            project: "perfforge".into(),
            folder_path: Some("~/projeler/perfforge".into()),
            status: SessionStatus::Running,
            ram_bytes: Some((1.9_f64 * GIB as f64) as u64),
            context_remaining: Some(0.12),
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: false,
            elapsed: Some("7 dk".into()),
            subtitle_override: None,
            children: vec![],
        },
        SessionEntry {
            id: "s-gkt".into(),
            agent: AgentKind::Codex,
            title: "GKT Medya Editörü".into(),
            project: "gkt-medya-editoru".into(),
            folder_path: Some("~/projeler/gkt-medya-editoru".into()),
            status: SessionStatus::Error(1),
            ram_bytes: None,
            context_remaining: Some(0.35),
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: false,
            elapsed: Some("41 dk".into()),
            subtitle_override: None,
            children: vec![],
        },
    ]
}

pub fn open_tabs_default() -> Vec<String> {
    vec![
        "s-tasklist".into(),
        "s-log-rot".into(),
        "s-ses-odagi".into(),
        "s-perfforge".into(),
    ]
}

/// Real-data `UiState` for `01_main_code`.
pub fn ui_state_code() -> UiState {
    UiState {
        features: Vec::new(),
        remote_panel: None,
        room_tab: None,
        room_dialog: None,
        room_menu: None,
        window_button_hover: [0.0; 3],
        window_button_pressed: [false; 3],
        sessions: sessions_default_code(),
        open_tabs: open_tabs_default(),
        active_session: Some("s-tasklist".into()),
        search_text: String::new(),
        search_focused: false,
        total_ram_bytes: Some((3.3_f64 * GIB as f64) as u64),
        app_ram_bytes: Some(85 * MIB),
        view_mode: ViewMode::Code,
        color_theme: crate::theme::ColorTheme::Nane,
        content: MainContent::CodeTerminal(code_terminal_main()),
        quota: quota_default_code()
            .into_iter()
            .map(QuotaProviderState::Data)
            .collect(),
        agy_popover: None,
        claude_popover: None,
        codex_popover: None,
        banner: None,
        toast: None,
        picker: Picker::default(),
        context_menu: None,
        confirm: None,
        mcp_panel: None,
        settings_panel: None,
        gpu_prompt: None,
        header_override: None,
        ram_warning_threshold_bytes: crate::state::RAM_HIGH_THRESHOLD_BYTES,
        active_mcp_count: None,
        active_mcp_badge: None,
        quota_refreshing: false,
        claude_quota_probing: false,
        quota_display_mode: crate::state::QuotaDisplayMode::Used,
        drop_hover: false,
        terminal_scroll_offset: 0,
        terminal_scroll_history: 0,
        terminal_scroll_visible: 0,
        scrollbar_dragging: false,
        motion: crate::motion::UiMotionState::default(),
    }
}

/// Real-data `UiState` for `02_ministur`.
pub fn ui_state_ministur() -> UiState {
    let mut state = ui_state_code();
    state.view_mode = ViewMode::Ministur;
    state.content = MainContent::Ministur(ministur_main());
    state.quota = quota_default_ministur()
        .into_iter()
        .map(QuotaProviderState::Data)
        .collect();
    if let Some(s0) = state.sessions.first_mut() {
        s0.status = SessionStatus::WaitingApproval;
        s0.ram_bytes = Some(418 * MIB);
        s0.context_remaining = Some(0.60);
        s0.elapsed = Some("7 dk".into());
        if let Some(child) = s0.children.first_mut() {
            child.sub = "sonuç döndü · 6 test".into();
            child.context = ContextRing::Known {
                remaining_pct: 84,
                stale: false,
            };
            child.running = false;
            child.sub_tone = SubtextTone::Returned;
        }
    }
    state
}

/// Real-data `UiState` for `04_ram_warning`.
pub fn ui_state_ram_warning() -> UiState {
    let mut state = ui_state_code();
    state.active_session = Some("s-perfforge".into());
    state.banner = Some(Banner::from(ram_warning_banner()));
    state.content = MainContent::CodeTerminal(code_terminal_ram_session());
    state
}

/// Real-data `UiState` for `05_delegation_gpu_mcp`.
pub fn ui_state_delegation_gpu_mcp() -> UiState {
    let mut state = ui_state_ministur();
    state.content = MainContent::Ministur(ministur_delegation_showcase());
    state.quota = quota_default_code()
        .into_iter()
        .map(QuotaProviderState::Data)
        .collect();
    if let Some(s0) = state.sessions.first_mut() {
        s0.status = SessionStatus::Running;
        s0.ram_bytes = Some(412 * MIB);
        s0.context_remaining = Some(0.64);
        s0.branch_count = 2;
        s0.branch_expanded = Some(true);
        s0.children.push(ChildSessionItem {
            title: "agy'ye: ayar ekranı".into(),
            sub: "sonuç döndü · taslak".into(),
            provider: Provider::Agy,
            context: ContextRing::Known {
                remaining_pct: 76,
                stale: false,
            },
            running: false,
            error: false,
            sub_tone: SubtextTone::Returned,
        });
    }
    if let Some(s1) = state.sessions.get_mut(1) {
        s1.branch_count = 1;
        s1.branch_expanded = Some(false);
    }
    if let Some(last) = state.sessions.last_mut() {
        last.context_remaining = None;
        last.status = SessionStatus::Idle;
        last.subtitle_override = Some("Codex · bağlam bilinmiyor".into());
    }
    state.mcp_panel = Some(mcp_session_panel());
    state.gpu_prompt = Some(gpu_prompt_notification());
    state
}

/// Phase 4a showcase: Floating "Yeni oturum" picker panel open with folder cursor & 5 recent folders.
pub fn ui_state_picker_open() -> UiState {
    let mut state = ui_state_code();
    state.picker = Picker {
        open: true,
        agent: AgentKind::Claude,
        folder_text: r"C:\projeler\sentinel-hub".into(),
        recent: vec![
            r"C:\projeler\sentinel-hub".into(),
            r"C:\projeler\Miny".into(),
            r"C:\projeler\viola".into(),
            r"C:\projeler\perfforge".into(),
            r"C:\projeler\gkt-medya-editoru".into(),
        ],
        focus: PickerFocus::Folder,
        folder_validation: FolderValidation::Valid,
        folder_hint: None,
        browse_open: false,
    };
    state
}

/// Phase 4a showcase: Session row context menu (`Sekmede aç` / `Yeniden başlat` / `Oturumu bitir…`)
/// + live search text & caret in the sidebar search box.
pub fn ui_state_context_menu() -> UiState {
    let mut state = ui_state_code();
    state.search_text = "sentinel".into();
    state.search_focused = true;
    state.context_menu = Some(ContextMenu {
        session_id: "s-log-rot".into(),
        anchor: (272.0, 405.0),
        focused_item: Some(2),
    });
    state
}

/// Phase 4a showcase: Modal confirmation dialog ("Oturumu bitir").
pub fn ui_state_confirm_dialog() -> UiState {
    let mut state = ui_state_code();
    state.confirm = Some(Confirm {
        title: "Oturumu bitir?".into(),
        body: "\"fix/tasklist-cpu\" oturumu ve altındaki süreçler kapatılacak. Kaydedilmemiş terminal çıktısı kaybolabilir.".into(),
        ok: "Oturumu bitir".into(),
        cancel: "Vazgeç".into(),
        destructive: true,
    });
    state
}

/// Phase 4a showcase: Error / Finished / ClosedTab / NotFound session states, error tab dot,
/// dashed unknown context ring, `"Süreç bitti, çıkış kodu 1"` + `"Yeniden başlat"` footer bar,
/// and bottom-right Toast notification.
pub fn ui_state_status_error_exited() -> UiState {
    let mut state = ui_state_code();
    // Showcase all lifecycle statuses within the visible sidebar budget:
    // Running (Claude + Shell), Finished+unread, ClosedTab, Error(1), NotFound
    state.sessions = vec![
        SessionEntry {
            id: "s-shell".into(),
            agent: AgentKind::Shell,
            title: "PowerShell · derleme".into(),
            project: "miny".into(),
            folder_path: Some(r"C:\projeler\Miny".into()),
            status: SessionStatus::Running,
            ram_bytes: Some(64 * MIB),
            context_remaining: None,
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: false,
            elapsed: Some("1 dk".into()),
            subtitle_override: None,
            children: vec![],
        },
        SessionEntry {
            id: "s-ses-odagi".into(),
            agent: AgentKind::Claude,
            title: "fix/ses-odağı".into(),
            project: "viola".into(),
            folder_path: Some("~/projeler/viola".into()),
            status: SessionStatus::Finished,
            ram_bytes: Some(198 * MIB),
            context_remaining: Some(0.22),
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: true,
            elapsed: Some("24 dk".into()),
            subtitle_override: None,
            children: vec![],
        },
        SessionEntry {
            id: "s-mini-oynatici".into(),
            agent: AgentKind::Agy,
            title: "Mini oynatıcı yayı".into(),
            project: "viola".into(),
            folder_path: Some("~/projeler/viola".into()),
            status: SessionStatus::ClosedTab,
            ram_bytes: Some(154 * MIB),
            context_remaining: Some(0.81),
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: false,
            elapsed: None,
            subtitle_override: None,
            children: vec![],
        },
        SessionEntry {
            id: "s-gkt".into(),
            agent: AgentKind::Codex,
            title: "GKT Medya Editörü".into(),
            project: "gkt-medya-editoru".into(),
            folder_path: Some("~/projeler/gkt-medya-editoru".into()),
            status: SessionStatus::Error(1),
            ram_bytes: None,
            context_remaining: Some(0.35),
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: false,
            elapsed: Some("41 dk".into()),
            subtitle_override: None,
            children: vec![],
        },
        SessionEntry {
            id: "s-missing".into(),
            agent: AgentKind::Codex,
            title: "eski-depo".into(),
            project: "arsiv".into(),
            folder_path: Some(r"D:\silinmis\eski-depo".into()),
            status: SessionStatus::NotFound,
            ram_bytes: None,
            context_remaining: None,
            context_stale: false,
            branch_count: 0,
            branch_expanded: None,
            unread: false,
            elapsed: None,
            subtitle_override: None,
            children: vec![],
        },
    ];

    // Open error tab + finished/unread tab + shell tab + not-found tab and focus the error session
    state.open_tabs = vec![
        "s-gkt".into(),
        "s-ses-odagi".into(),
        "s-shell".into(),
        "s-missing".into(),
    ];
    state.active_session = Some("s-gkt".into());
    state.toast = Some(Toast {
        title: "Oturum hata ile kapandı".into(),
        body: Some(
            "GKT Medya Editörü (çıkış kodu 1). Alt çubuktan yeniden başlatabilirsin.".into(),
        ),
        tone: ToastTone::Error,
    });
    state
}

/// Phase 4a showcase: Unknown quota state (all 3 providers quiet gray `"veri yok"`) + app RAM footer.
pub fn ui_state_quota_unknown() -> UiState {
    let mut state = ui_state_code();
    state.quota = QuotaProviderState::all_unknown();
    state.total_ram_bytes = Some(145 * MIB);
    state.app_ram_bytes = Some(85 * MIB);
    state.toast = Some(Toast {
        title: "Kota verisi bekleniyor".into(),
        body: Some("Sağlayıcı yanıt verene kadar kota şeridi sessiz kalır.".into()),
        tone: ToastTone::Info,
    });
    state
}

/// Phase 4b.1 showcase: Live agy 2-group quota popover open above the quota strip (Gemini + Claude ve GPT).
pub fn ui_state_agy_popover() -> UiState {
    let mut state = ui_state_code();
    if let Some(QuotaProviderState::Data(agy)) = state.quota.get_mut(2)
        && let Some(chip) = &mut agy.chip
    {
        chip.open = true;
    }
    state.agy_popover = Some(vec![
        AgyPopoverGroup {
            name: "Gemini".into(),
            hint: "şu an kullanılan".into(),
            active: true,
            bars: vec![
                quota_bar("5 saatlik", Some(87), "3 sa sonra", false),
                quota_bar("Haftalık", Some(89), "5 gün sonra", false),
            ],
        },
        AgyPopoverGroup {
            name: "Claude ve GPT".into(),
            hint: "Claude ve GPT modelleri".into(),
            active: false,
            bars: vec![
                quota_bar("5 saatlik", Some(100), "", false),
                quota_bar("Haftalık", Some(50), "5 gün sonra", false),
            ],
        },
    ]);
    state
}
