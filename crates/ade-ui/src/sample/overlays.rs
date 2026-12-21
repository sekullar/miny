use super::types::{GpuPromptData, McpPanelData, McpServerOption, McpServerStatus, RamWarningData};

pub fn ram_warning_banner() -> RamWarningData {
    RamWarningData {
        message: "Bu oturum çok RAM harcıyor. \"--continue\" methodu ile yeniden başlatmanızı tavsiye ederiz.".into(),
        primary_btn: "Yeniden başlat (devam et)".into(),
        secondary_btn: "Şimdilik kalsın".into(),
        session_tag: "Windows performans aracı · 1,9 GB".into(),
    }
}

pub fn gpu_prompt_notification() -> GpuPromptData {
    GpuPromptData {
        title: "ADE şu anda çok fazla görüntü işlemi yapıyor. GPU kullanımını açalım mı?".into(),
        note: "Geçiş sırasında kısa bir titreme olabilir. Bu oturumda bir kez sorulur.".into(),
        accept_btn: "GPU'yu aç".into(),
        decline_btn: "Açma".into(),
        never_btn: "Bir daha sorma".into(),
    }
}

pub fn mcp_session_panel() -> McpPanelData {
    McpPanelData {
        title: "MCP belleği".into(),
        session_name: "fix/tasklist-cpu".into(),
        subtitle:
            "Oturum varsayılan MCP'siz açılır. Kaydet yalnızca bu oturumu --resume ile yeniler."
                .into(),
        servers: vec![
            McpServerOption {
                name: "filesystem".into(),
                detail: "Yerel proje okuma/yazma".into(),
                ram_mb: 48,
                enabled: true,
                status: McpServerStatus::Active,
            },
            McpServerOption {
                name: "postgres-dev".into(),
                detail: "Salt okunur şema ve sorgu".into(),
                ram_mb: 112,
                enabled: true,
                status: McpServerStatus::Active,
            },
            McpServerOption {
                name: "github".into(),
                detail: "PR ve konu araçları".into(),
                ram_mb: 64,
                enabled: false,
                status: McpServerStatus::NotSelected,
            },
            McpServerOption {
                name: "browser-devtools".into(),
                detail: "Tarayıcı denetimi (ağır)".into(),
                ram_mb: 310,
                enabled: false,
                status: McpServerStatus::NotSelected,
            },
        ],
        save_btn: "Kaydet ve devam et".into(),
        cancel_btn: "Vazgeç".into(),
    }
}
