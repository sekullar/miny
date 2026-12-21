use super::types::{
    ChildSessionItem, ContextRing, CornerBadge, ProjectGroup, Provider, SessionHeaderData,
    SessionItem, SidebarData, SubtextTone, TabItem, ViewMode,
};

pub fn sidebar_code() -> SidebarData {
    SidebarData {
        attention_approval: "1 onay bekliyor".into(),
        attention_unread: "1 bitti, okunmadı".into(),
        sessions_summary: "6 · 1 devir".into(),
        total_ram: "3,3 GB RAM".into(),
        groups: vec![
            ProjectGroup {
                name: "sentinel-hub".into(),
                sessions: vec![
                    SessionItem {
                        title: "fix/tasklist-cpu".into(),
                        sub: "Claude · çalışıyor · 412 MB · 3 dk".into(),
                        provider: Provider::Claude,
                        context: ContextRing::Known {
                            remaining_pct: 64,
                            stale: false,
                        },
                        focused: true,
                        closed: false,
                        running: true,
                        corner_badge: CornerBadge::None,
                        ram_high: false,
                        branch_count: Some(1),
                        branch_expanded: None,
                        sub_tone: SubtextTone::Normal,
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
                    SessionItem {
                        title: "Hub log rotasyonu".into(),
                        sub: "Claude · onay bekliyor · 286 MB · 11 dk".into(),
                        provider: Provider::Claude,
                        context: ContextRing::Known {
                            remaining_pct: 48,
                            stale: false,
                        },
                        focused: false,
                        closed: false,
                        running: false,
                        corner_badge: CornerBadge::Approval,
                        ram_high: false,
                        branch_count: None,
                        branch_expanded: None,
                        sub_tone: SubtextTone::Normal,
                        children: vec![],
                    },
                ],
            },
            ProjectGroup {
                name: "viola".into(),
                sessions: vec![
                    SessionItem {
                        title: "fix/ses-odağı".into(),
                        sub: "Claude · bitti · 198 MB · 24 dk".into(),
                        provider: Provider::Claude,
                        context: ContextRing::Known {
                            remaining_pct: 22,
                            stale: false,
                        },
                        focused: false,
                        closed: false,
                        running: false,
                        corner_badge: CornerBadge::Unread,
                        ram_high: false,
                        branch_count: None,
                        branch_expanded: None,
                        sub_tone: SubtextTone::Normal,
                        children: vec![],
                    },
                    SessionItem {
                        title: "Mini oynatıcı yayı".into(),
                        sub: "agy · sekme kapalı · 154 MB".into(),
                        provider: Provider::Agy,
                        context: ContextRing::Known {
                            remaining_pct: 81,
                            stale: false,
                        },
                        focused: false,
                        closed: true,
                        running: false,
                        corner_badge: CornerBadge::None,
                        ram_high: false,
                        branch_count: None,
                        branch_expanded: None,
                        sub_tone: SubtextTone::Closed,
                        children: vec![],
                    },
                ],
            },
            ProjectGroup {
                name: "perfforge".into(),
                sessions: vec![SessionItem {
                    title: "Windows performans aracı".into(),
                    sub: "Claude · çalışıyor · 1,9 GB · 7 dk".into(),
                    provider: Provider::Claude,
                    context: ContextRing::Known {
                        remaining_pct: 12,
                        stale: false,
                    },
                    focused: false,
                    closed: false,
                    running: true,
                    corner_badge: CornerBadge::None,
                    ram_high: true,
                    branch_count: None,
                    branch_expanded: None,
                    sub_tone: SubtextTone::Normal,
                    children: vec![],
                }],
            },
            ProjectGroup {
                name: "gkt-medya-editoru".into(),
                sessions: vec![SessionItem {
                    title: "GKT Medya Editörü".into(),
                    sub: "Codex · hata · çıkış kodu 1 · 41 dk".into(),
                    provider: Provider::Codex,
                    context: ContextRing::Known {
                        remaining_pct: 35,
                        stale: false,
                    },
                    focused: false,
                    closed: false,
                    running: false,
                    corner_badge: CornerBadge::Error,
                    ram_high: false,
                    branch_count: None,
                    branch_expanded: None,
                    sub_tone: SubtextTone::Error,
                    children: vec![],
                }],
            },
        ],
    }
}

pub fn sidebar_ministur() -> SidebarData {
    let mut data = sidebar_code();
    data.attention_approval = "2 onay bekliyor".into();
    let s0 = &mut data.groups[0].sessions[0];
    s0.sub = "Claude · onay bekliyor · 418 MB · 7 dk".into();
    s0.context = ContextRing::Known {
        remaining_pct: 60,
        stale: false,
    };
    s0.running = false;
    s0.corner_badge = CornerBadge::Approval;
    s0.children[0].sub = "sonuç döndü · 6 test".into();
    s0.children[0].context = ContextRing::Known {
        remaining_pct: 84,
        stale: false,
    };
    s0.children[0].running = false;
    s0.children[0].sub_tone = SubtextTone::Returned;
    data.groups[0].sessions[1].sub = "Claude · onay bekliyor · 286 MB · 15 dk".into();
    data.groups[1].sessions[0].sub = "Claude · bitti · 198 MB · 28 dk".into();
    data.groups[2].sessions[0].sub = "Claude · çalışıyor · 1,9 GB · 11 dk".into();
    data.groups[3].sessions[0].sub = "Codex · hata · çıkış kodu 1 · 45 dk".into();
    data
}

pub fn sidebar_ram_warning() -> SidebarData {
    let mut data = sidebar_code();
    data.groups[0].sessions[0].focused = false;
    data.groups[2].sessions[0].focused = true;
    data
}

pub fn sidebar_delegation_showcase() -> SidebarData {
    let mut data = sidebar_code();
    data.sessions_summary = "6 · 3 devir".into();
    let s0 = &mut data.groups[0].sessions[0];
    s0.branch_count = Some(2);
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
    // Collapsed delegation badge on second session
    data.groups[0].sessions[1].branch_count = Some(1);
    data.groups[0].sessions[1].branch_expanded = Some(false);
    // Unknown context dashed ring on last session
    data.groups[3].sessions[0].context = ContextRing::Unknown;
    data.groups[3].sessions[0].sub = "Codex · bağlam bilinmiyor".into();
    data.groups[3].sessions[0].corner_badge = CornerBadge::None;
    data.groups[3].sessions[0].sub_tone = SubtextTone::Closed;
    data
}

pub fn tabs_default(focused_idx: usize) -> Vec<TabItem> {
    let mut tabs = vec![
        TabItem {
            title: "fix/tasklist-cpu".into(),
            provider: Provider::Claude,
            focused: false,
            branch_count: Some(1),
        },
        TabItem {
            title: "Hub log rotasyonu".into(),
            provider: Provider::Claude,
            focused: false,
            branch_count: None,
        },
        TabItem {
            title: "fix/ses-odağı".into(),
            provider: Provider::Claude,
            focused: false,
            branch_count: None,
        },
        TabItem {
            title: "Windows performans aracı".into(),
            provider: Provider::Claude,
            focused: false,
            branch_count: None,
        },
    ];
    if let Some(tab) = tabs.get_mut(focused_idx) {
        tab.focused = true;
    }
    tabs
}

pub fn header_code() -> SessionHeaderData {
    SessionHeaderData {
        title: "fix/tasklist-cpu".into(),
        meta: "sentinel-hub · ~/projeler/sentinel-hub".into(),
        context_pct: Some(64),
        ram: "412 MB".into(),
        view_mode: ViewMode::Code,
    }
}

pub fn header_ministur() -> SessionHeaderData {
    SessionHeaderData {
        title: "fix/tasklist-cpu".into(),
        meta: "sentinel-hub · ~/projeler/sentinel-hub".into(),
        context_pct: Some(60),
        ram: "418 MB".into(),
        view_mode: ViewMode::Ministur,
    }
}

pub fn header_ram_warning() -> SessionHeaderData {
    SessionHeaderData {
        title: "Windows performans aracı".into(),
        meta: "perfforge · ~/projeler/perfforge".into(),
        context_pct: Some(12),
        ram: "1,9 GB".into(),
        view_mode: ViewMode::Code,
    }
}
