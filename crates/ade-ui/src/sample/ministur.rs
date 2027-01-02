use super::types::{
    DelegationBlockStatus, MinisturBlock, MinisturData, MinisturToolRow, Provider, SpanKind,
    TermLineBg, ToolIconKind, sp,
};

pub fn ministur_main() -> MinisturData {
    MinisturData {
        zoom: 1.0,
        model_label: None,
        session_meta: Some("Claude Code · Opus · sentinel-hub".into()),
        notices: Vec::new(),
        empty_state: None,
        blocks: vec![
            MinisturBlock::UserBubble(
                "Hub açıkken CPU %9'da takılı kalıyor, tasklist çağrısından şüpheleniyorum. Süreç listesini önbelleğe al, sadece değişince yenile. Sınır durumu testlerini Codex yazsın.".into(),
            ),
            MinisturBlock::Thinking("Düşünüyor… · süreç izleme maliyeti analiz edildi".into()),
            MinisturBlock::ToolGroup(vec![
                MinisturToolRow {
                    id: 0,
                    icon: ToolIconKind::FileRead,
                    verb: "Dosya okudu".into(),
                    target: "src-tauri/src/monitor/process.rs".into(),
                    summary: "184 satır".into(),
                    detail: None,
                    expanded: false,
                },
                MinisturToolRow {
                    id: 1,
                    icon: ToolIconKind::Search,
                    verb: "Aradı".into(),
                    target: "\"tasklist\" · src-tauri/src".into(),
                    summary: "3 eşleşme".into(),
                    detail: None,
                    expanded: false,
                },
            ]),
            MinisturBlock::Paragraph(vec![
                sp("Sorun burada: ", SpanKind::Normal),
                sp("poll_processes()", SpanKind::InlineCode),
                sp(" her 2 saniyede bir ", SpanKind::Normal),
                sp("tasklist /FO CSV", SpanKind::InlineCodeAmber),
                sp(" başlatıyor ve çıktı değişmese bile hepsini yeniden ayrıştırıyor. sysinfo ile aynı süreç içinde tazeleyip, liste aynıysa erken döneceğim.", SpanKind::Normal),
            ]),
            MinisturBlock::EditWithDiff {
                file: "src-tauri/src/monitor/process.rs".into(),
                added: 14,
                removed: 9,
                lines: vec![
                    (
                        TermLineBg::DiffDel,
                        "40 -      let out = Command::new(\"tasklist\").args([\"/FO\", \"CSV\", \"/NH\"]).output()?;".into(),
                    ),
                    (
                        TermLineBg::DiffAdd,
                        "40 +      self.sys.refresh_processes_specifics(ProcessRefreshKind::new().with_cpu());".into(),
                    ),
                    (
                        TermLineBg::DiffAdd,
                        "41 +      let rows = snapshot_from(&self.sys);".into(),
                    ),
                    (
                        TermLineBg::DiffAdd,
                        "43 +      if rows.fingerprint() == self.last_hash { return Ok(()); }".into(),
                    ),
                ],
                more_label: "        … 4 satır daha".into(),
            },
            MinisturBlock::DelegationSent {
                target: Provider::Codex,
                verb: "Codex'e iş verdi".into(),
                task: "testleri yaz".into(),
                scope: Some("monitor::process".into()),
                status: DelegationBlockStatus::Finished("4 dk sürdü".into()),
            },
            MinisturBlock::DelegationReturned {
                title: "Codex'ten sonuç geldi".into(),
                summary: "6 test eklendi, hepsi geçti".into(),
                action: "Oturuma git".into(),
            },
            MinisturBlock::ApprovalCard {
                command: "cargo build --release".into(),
                description: "Sürüm derlemesiyle boştaki CPU'yu ölçeceğim. Yaklaşık 40 sn sürer, işlemciyi kısa süre meşgul eder.".into(),
                allow_btn: "İzin ver".into(),
                always_btn: "Bu oturumda hep izin ver".into(),
                deny_btn: "Reddet".into(),
            },
        ],
        placeholder: "Devam etmesi için bir şey yaz…".into(),
        composer_text: None,
        composer_cursor: None,
        composer_selection: None,
        attachments: Vec::new(),
        quick_replies: Vec::new(),
        cancel_queued: false,
        chips: vec![
            ("@ Dosya".into(), false),
            ("/ Komut".into(), false),
            ("Opus".into(), true),
            ("Düzenlemeler: önce sor".into(), false),
        ],
        send_label: "Gönder".into(),
        scroll_offset: 0.0,
        mascot_agent: None,
        mascot_mood: crate::mascots::MascotMood::Idle,
    }
}

pub fn ministur_delegation_showcase() -> MinisturData {
    MinisturData {
        zoom: 1.0,
        model_label: None,
        session_meta: Some("Claude Code · Opus · sentinel-hub".into()),
        notices: Vec::new(),
        empty_state: None,
        blocks: vec![
            MinisturBlock::UserBubble(
                "Testleri Codex'e, ayar ekranı taslağını agy'ye devret; bu oturum için yalnız gereken MCP sunucularını aç.".into(),
            ),
            MinisturBlock::ToolGroup(vec![MinisturToolRow {
                id: 0,
                icon: ToolIconKind::FileRead,
                verb: "Dosya okudu".into(),
                target: "src-tauri/src/monitor/process.rs".into(),
                summary: "184 satır".into(),
                detail: None,
                expanded: false,
            }]),
            MinisturBlock::Paragraph(vec![
                sp("İki bağımsız işi ayrı ajanlara böldüm: ", SpanKind::Normal),
                sp("monitor::process", SpanKind::InlineCode),
                sp(" sınır durumu testlerini Codex yazıyor, ayar taslağını agy deniyor. Alt satırlar soldaki listede izlenebilir.", SpanKind::Normal),
            ]),
            MinisturBlock::DelegationSent {
                target: Provider::Codex,
                verb: "Codex'e iş verdi".into(),
                task: "testleri yaz".into(),
                scope: Some("monitor::process".into()),
                status: DelegationBlockStatus::Running("çalışıyor".into()),
            },
            MinisturBlock::DelegationReturned {
                title: "Codex'ten sonuç geldi".into(),
                summary: "6 test eklendi, hepsi geçti".into(),
                action: "Oturuma git".into(),
            },
            MinisturBlock::DelegationError {
                title: "agy hata verdi".into(),
                summary: "derleme kırıldı · alt oturumda kaldı".into(),
                action: "Oturuma git".into(),
            },
            MinisturBlock::Thinking("Düşünüyor… · sonuçlar birleştiriliyor".into()),
        ],
        placeholder: "Devam etmesi için bir şey yaz…".into(),
        composer_text: None,
        composer_cursor: None,
        composer_selection: None,
        attachments: Vec::new(),
        quick_replies: Vec::new(),
        cancel_queued: false,
        chips: vec![
            ("@ Dosya".into(), false),
            ("/ Komut".into(), false),
            ("MCP · 2 seçili".into(), true),
            ("Opus".into(), false),
        ],
        send_label: "Gönder".into(),
        scroll_offset: 0.0,
        mascot_agent: None,
        mascot_mood: crate::mascots::MascotMood::Idle,
    }
}
