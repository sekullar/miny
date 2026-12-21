use super::types::{
    AgyPopoverGroup, Provider, QuotaBarData, QuotaChipData, QuotaProviderData, QuotaScenario,
};

pub fn quota_bar(label: &str, remaining_pct: Option<u8>, reset: &str, stale: bool) -> QuotaBarData {
    QuotaBarData {
        label: label.into(),
        remaining_pct,
        reset_text: reset.into(),
        stale,
    }
}

pub fn quota_default_code() -> Vec<QuotaProviderData> {
    vec![
        QuotaProviderData {
            tag: None,
            provider: Provider::Claude,
            sub_group: None,
            bars: vec![
                quota_bar("5 saatlik", Some(14), "2 sa 10 dk sonra", false),
                quota_bar("Haftalık", Some(42), "3 gün sonra", false),
            ],
            note: None,
            note_stale: false,
            info_text: None,
            chip: None,
        },
        QuotaProviderData {
            tag: None,
            provider: Provider::Codex,
            sub_group: None,
            bars: vec![quota_bar("30 günlük", Some(62), "18 gün sonra", false)],
            note: Some("son güncelleme 12:50".into()),
            note_stale: false,
            info_text: None,
            chip: None,
        },
        QuotaProviderData {
            tag: None,
            provider: Provider::Agy,
            sub_group: None,
            bars: vec![quota_bar("Haftalık", Some(50), "5 gün sonra", false)],
            note: None,
            note_stale: false,
            info_text: None,
            chip: Some(QuotaChipData {
                label: String::new(),
                pct_text: String::new(),
                open: false,
            }),
        },
    ]
}

pub fn quota_default_ministur() -> Vec<QuotaProviderData> {
    let mut list = quota_default_code();
    list[0].bars[0] = quota_bar("5 saatlik", Some(12), "2 sa 6 dk sonra", false);
    list[0].bars[1] = quota_bar("Haftalık", Some(41), "3 gün sonra", false);
    list[1].bars[0] = quota_bar("30 günlük", Some(61), "18 gün sonra", false);
    list[1].note = Some("son güncelleme 12:54".into());
    list
}

/// All 6 scenarios from `design/checkpoint4/Kota.dc.html`.
pub fn quota_all_scenarios() -> Vec<QuotaScenario> {
    let claude_ok = quota_default_code()[0].clone();
    let codex_ok = quota_default_code()[1].clone();

    vec![
        QuotaScenario {
            label: "1 · Varsayılan".into(),
            desc: "A ve B ekranındaki hal. agy'de Gemini kullanılıyor; \"Claude ve GPT\" grubu katlı düğme.".into(),
            providers: quota_default_code(),
            popover_groups: None,
        },
        QuotaScenario {
            label: "2 · agy grupları açık".into(),
            desc: "Model \"Claude ve GPT\" grubuna geçti; o grup şeritte, düğmeye basınca iki grup birlikte açılır.".into(),
            providers: vec![
                claude_ok.clone(),
                codex_ok.clone(),
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Agy,
                    sub_group: Some("Claude/GPT".into()),
                    bars: vec![
                        quota_bar("5 saatlik", Some(64), "1 sa sonra", false),
                        quota_bar("Haftalık", Some(50), "5 gün sonra", false),
                    ],
                    note: None,
                    note_stale: false,
                    info_text: None,
                    chip: Some(QuotaChipData {
                        label: "Gemini".into(),
                        pct_text: "%89".into(),
                        open: true,
                    }),
                },
            ],
            popover_groups: Some(vec![
                AgyPopoverGroup {
                    name: "Claude ve GPT".into(),
                    hint: "şu an kullanılan".into(),
                    active: true,
                    bars: vec![
                        quota_bar("5 saatlik", Some(64), "1 sa sonra", false),
                        quota_bar("Haftalık", Some(50), "5 gün sonra", false),
                    ],
                },
                AgyPopoverGroup {
                    name: "Gemini".into(),
                    hint: "Gemini modelleri".into(),
                    active: false,
                    bars: vec![
                        quota_bar("5 saatlik", Some(87), "3 sa sonra", false),
                        quota_bar("Haftalık", Some(89), "5 gün sonra", false),
                    ],
                },
            ]),
        },
        QuotaScenario {
            label: "3 · Az kalan".into(),
            desc: "%15 altı soluk sarı; yalnız o çubuk.".into(),
            providers: vec![
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Claude,
                    sub_group: None,
                    bars: vec![
                        quota_bar("5 saatlik", Some(9), "1 sa 40 dk sonra", false),
                        quota_bar("Haftalık", Some(31), "3 gün sonra", false),
                    ],
                    note: None,
                    note_stale: false,
                    info_text: None,
                    chip: None,
                },
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Codex,
                    sub_group: None,
                    bars: vec![quota_bar("30 günlük", Some(12), "6 gün sonra", false)],
                    note: Some("son güncelleme 12:50".into()),
                    note_stale: false,
                    info_text: None,
                    chip: None,
                },
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Agy,
                    sub_group: Some("Gemini".into()),
                    bars: vec![
                        quota_bar("5 saatlik", Some(6), "2 sa sonra", false),
                        quota_bar("Haftalık", Some(40), "5 gün sonra", false),
                    ],
                    note: None,
                    note_stale: false,
                    info_text: None,
                    chip: Some(QuotaChipData {
                        label: "Claude ve GPT".into(),
                        pct_text: "%50".into(),
                        open: false,
                    }),
                },
            ],
            popover_groups: None,
        },
        QuotaScenario {
            label: "4 · Bitti".into(),
            desc: "Biten çubuğun izi kısık kırmızı; yüzde yerine \"bitti\" ve ne zaman açılacağı.".into(),
            providers: vec![
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Claude,
                    sub_group: None,
                    bars: vec![
                        quota_bar("5 saatlik", Some(0), "1 sa 20 dk sonra", false),
                        quota_bar("Haftalık", Some(18), "3 gün sonra", false),
                    ],
                    note: None,
                    note_stale: false,
                    info_text: None,
                    chip: None,
                },
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Codex,
                    sub_group: None,
                    bars: vec![quota_bar("30 günlük", Some(0), "4 gün sonra", false)],
                    note: Some("son güncelleme 12:50".into()),
                    note_stale: false,
                    info_text: None,
                    chip: None,
                },
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Agy,
                    sub_group: Some("Gemini".into()),
                    bars: vec![
                        quota_bar("5 saatlik", Some(22), "2 sa sonra", false),
                        quota_bar("Haftalık", Some(0), "5 gün sonra", false),
                    ],
                    note: None,
                    note_stale: false,
                    info_text: None,
                    chip: Some(QuotaChipData {
                        label: "Claude ve GPT".into(),
                        pct_text: "%50".into(),
                        open: false,
                    }),
                },
            ],
            popover_groups: None,
        },
        QuotaScenario {
            label: "5 · Veri yok / eski".into(),
            desc: "Okunamadı: gri iz, \"–\", \"bilinmiyor\". Codex verisi saatlerce yenilenmediyse soluk ve \"eski\".".into(),
            providers: vec![
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Claude,
                    sub_group: None,
                    bars: vec![
                        quota_bar("5 saatlik", None, "", false),
                        quota_bar("Haftalık", None, "", false),
                    ],
                    note: None,
                    note_stale: false,
                    info_text: None,
                    chip: None,
                },
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Codex,
                    sub_group: None,
                    bars: vec![quota_bar("30 günlük", Some(58), "19 gün sonra", true)],
                    note: Some("eski · son güncelleme dün 18:40".into()),
                    note_stale: true,
                    info_text: None,
                    chip: None,
                },
                QuotaProviderData {
                    tag: None,
                    provider: Provider::Agy,
                    sub_group: Some("Gemini".into()),
                    bars: vec![
                        quota_bar("5 saatlik", None, "", false),
                        quota_bar("Haftalık", None, "", false),
                    ],
                    note: None,
                    note_stale: false,
                    info_text: None,
                    chip: None,
                },
            ],
            popover_groups: None,
        },
        QuotaScenario {
            label: "6 · agy hesap türleri".into(),
            desc: "Pro/Ultra = 1. satır. Free/Plus: yalnız haftalık. Workspace/PAYG: sayaç yok, sade bilgi metni.".into(),
            providers: vec![
                QuotaProviderData {
                    tag: Some("Free/Plus".into()),
                    provider: Provider::Agy,
                    sub_group: Some("Gemini".into()),
                    bars: vec![quota_bar("Haftalık", Some(72), "4 gün sonra", false)],
                    note: None,
                    note_stale: false,
                    info_text: None,
                    chip: Some(QuotaChipData {
                        label: "Claude ve GPT".into(),
                        pct_text: "%50".into(),
                        open: false,
                    }),
                },
                QuotaProviderData {
                    tag: Some("Workspace/PAYG".into()),
                    provider: Provider::Agy,
                    sub_group: None,
                    bars: vec![],
                    note: None,
                    note_stale: false,
                    info_text: Some("Teams kotası · kalan miktar paylaşılmıyor".into()),
                    chip: None,
                },
            ],
            popover_groups: None,
        },
    ]
}
