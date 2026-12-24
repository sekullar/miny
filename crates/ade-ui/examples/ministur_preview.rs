//! Headless Ministür render. Usage: `ministur_preview <out.png> [blocks]`.
use std::path::PathBuf;

use ade_core::{CpuPainter, Damage, DisplayList};
use ade_ui::sample::{MinisturBlock, MinisturToolRow, SpanKind, StyledSpan, ToolIconKind, ViewMode};
use ade_ui::{ColorTheme, MainContent, Theme};

fn main() {
    let out = PathBuf::from(std::env::args().nth(1).expect("out png"));
    let flags: Vec<String> = std::env::args().skip(2).collect();
    let has = |f: &str| flags.iter().any(|x| x == f);
    let long = has("long");
    let root = PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("../..");
    let (w, h) = if has("tiny") { (760.0_f32, 640.0_f32) } else if has("narrow") { (960.0_f32, 640.0_f32) } else { (1280.0_f32, 720.0_f32) };
    let mut state = ade_ui::sample::ui_state_code();
    state.view_mode = ViewMode::Ministur;
    let mut d = ade_ui::sample::ministur_main();
    if long {
        d.blocks.clear();
        for i in 0..30 {
            d.blocks.push(MinisturBlock::UserBubble(format!("Mesaj {i}: bunu düzeltir misin?")));
            d.blocks.push(MinisturBlock::Paragraph(vec![StyledSpan {
                text: format!("Cevap {i}: tamam, şunu yaptım ve sonra bunu kontrol ettim. Uzun bir paragraf ki satıra sarılsın."),
                kind: SpanKind::Normal,
            }]));
            d.blocks.push(MinisturBlock::ToolGroup(vec![MinisturToolRow {
                id: i, icon: ToolIconKind::FileRead, verb: "Dosya okudu".into(),
                target: "src/a.rs".into(), summary: "40 satır okundu".into(), detail: None, expanded: false,
            }]));
        }
    }
    if has("mascot") || has("thinking") {
        d.mascot_agent = Some(ade_ui::AgentKind::Claude);
        d.mascot_mood = if has("thinking") { ade_ui::mascots::MascotMood::Thinking } else { ade_ui::mascots::MascotMood::Idle };
    }
    if has("thinking") {
        d.blocks.push(MinisturBlock::Thinking("Düşünüyor".into()));
    }
    if has("empty") {
        d.blocks.clear();
        d.empty_state = Some(ade_ui::sample::MinisturEmptyState {
            agent: ade_ui::AgentKind::Claude,
            agent_label: "Claude Code".into(),
            model: Some("Opus".into()),
            folder: Some(r"C:\projeler\miny".into()),
        });
    }
    if has("chips") {
        d.chips = vec![("Düzenlemeler: önce sor".into(), false)];
        d.model_label = Some("Opus".into());
    }
    if !has("nocomposer") { d.composer_text = Some("yazıyorum ".into()); }
    if has("select") {
        d.composer_text = Some("merhaba dünya, bunu seçip siliyorum".into());
        d.composer_cursor = Some(15);
        d.composer_selection = Some((8, 15));
    }
    if has("child") {
        for sess in &state.sessions {
            if let Some(child) = sess.children.first() {
                state.motion.child_enter.insert(ade_ui::child_row_key(&sess.id, child), 0.5);
            }
        }
    }
    if has("longtabs") {
        let template = state.sessions[0].clone();
        state.sessions.clear();
        state.open_tabs.clear();
        for i in 0..7 {
            let mut e = template.clone();
            e.id = format!("s{i}");
            e.title = if i % 2 == 0 {
                "Web Tasarımı final projesi gereksinimleri ve moodboard".to_owned()
            } else {
                "projeler".to_owned()
            };
            e.children.clear();
            state.open_tabs.push(e.id.clone());
            state.sessions.push(e);
        }
        state.active_session = Some("s3".into());
    }
    state.content = MainContent::Ministur(d);
    let theme = Theme::for_color_theme(ColorTheme::Nane);
    let mut painter = CpuPainter::new(w as u32, h as u32, 1.0, &root);
    painter.warm_up();
    let mut dl = DisplayList::default();
    let _ = ade_ui::render_main_with_terminal(&mut dl, &mut painter, &theme, &state, w, h, 1.0, |_, _, _| {});
    painter.render(&dl, &Damage::full(w, h));
    painter.save_png(&out).expect("save");
}
