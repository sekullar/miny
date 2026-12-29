use ade_core::{Command, CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::layout::measure_width;
use crate::motion::{InteractiveMotion, UiMotionState, lerp_rgba};
use crate::primitives::{
    ChevronDir, draw_agent_icon_centered, draw_ai_icon_centered, draw_branch_connector, draw_caret,
    draw_chevron, draw_context_ring, draw_context_ring_smooth, draw_icon, draw_interactive_surface,
    draw_more_dots, draw_text_centered, fill_circle, fill_circle_cutout, fill_rect,
    interactive_fill_color, interactive_rect,
};
use crate::sample::{ChildSessionItem, CornerBadge, SessionItem, SidebarData, SubtextTone};
use crate::state::{SessionEntry, SessionId, SessionStatus, UiState, format_ram_bytes};
use crate::theme::{
    CHILD_ROW_H, FONT_BODY, FONT_LOGO, FONT_SMALL, R_BADGE, R_ROW, R_SMALL_BTN, ROW_H, SIDEBAR_GAP,
    SIDEBAR_PAD_BOTTOM, SIDEBAR_PAD_TOP, SIDEBAR_PAD_X, Theme, with_alpha,
};

/// Width/height of the subtle `⋯` menu button on the right edge of each sidebar session row.
const ROW_MENU_BTN_SIZE: f32 = 20.0;

/// Hit-test geometry for one rendered session row in the sidebar.
#[derive(Debug, Clone)]
pub(crate) struct SidebarRowHit {
    pub id: SessionId,
    pub row_rect: Rect,
    pub menu_rect: Rect,
}

/// Deterministic layout rectangles for all interactive controls in the sidebar.
#[derive(Debug, Clone)]
pub(crate) struct SidebarLayout {
    pub new_session: Rect,
    pub search_box: Rect,
    pub attention_strip: Rect,
    /// One rect per `Features` entry (empty while the list is empty).
    pub feature_rows: Vec<Rect>,
    pub list_clip: Rect,
    pub footer_rect: Rect,
    pub settings_btn: Rect,
    pub rows: Vec<SidebarRowHit>,
}

const FEATURE_ROW_H: f32 = 34.0;

/// Height of the Features block: one row per entry, or the single empty box.
fn features_block_h(entries: usize) -> f32 {
    match entries {
        0 => 0.0,
        n => n as f32 * FEATURE_ROW_H + (n - 1) as f32 * 4.0,
    }
}

/// Group `sessions` by `project` in order of first appearance (preserving relative order within each group).
pub(crate) fn group_sessions_by_project(
    sessions: &[SessionEntry],
) -> Vec<(&str, Vec<&SessionEntry>)> {
    let mut groups: Vec<(&str, Vec<&SessionEntry>)> = Vec::new();
    for s in sessions {
        if let Some((_, list)) = groups.iter_mut().find(|(name, _)| *name == s.project) {
            list.push(s);
        } else {
            groups.push((s.project.as_str(), vec![s]));
        }
    }
    groups
}

/// Compute exact deterministic sidebar hit/draw geometry from `rect` and `state`.
pub(crate) fn compute_sidebar_layout(rect: Rect, state: &UiState) -> SidebarLayout {
    let x = rect.x + SIDEBAR_PAD_X;
    let w = (rect.w - SIDEBAR_PAD_X * 2.0).max(0.0);
    let mut y = rect.y + SIDEBAR_PAD_TOP;

    // 1. Logo row
    y += 28.0 + SIDEBAR_GAP;
    // 2. Features header + entries (an empty list is just the header line)
    y += 16.0 + if state.features.is_empty() { 0.0 } else { 8.0 };
    let mut feature_rows = Vec::new();
    for i in 0..state.features.len() {
        feature_rows.push(Rect::new(x, y + i as f32 * (FEATURE_ROW_H + 4.0), w, FEATURE_ROW_H));
    }
    y += features_block_h(state.features.len()) + SIDEBAR_GAP;
    // 3. Actions: "+ Yeni oturum" + Search
    let new_session = Rect::new(x, y, w, 38.0);
    y += new_session.h + 8.0;
    let search_box = Rect::new(x, y, w, 36.0);
    y += search_box.h + SIDEBAR_GAP;
    // 4. Attention strip
    let attention_strip = Rect::new(x, y, w, 56.0);
    y += attention_strip.h + SIDEBAR_GAP;
    // 5. "Oturumlar" header
    y += 18.0 + 8.0;

    let footer_h = if state.app_ram_bytes.is_some() {
        40.0
    } else {
        36.0
    };
    let footer_y = rect.y + rect.h - SIDEBAR_PAD_BOTTOM - footer_h;
    let footer_rect = Rect::new(x, footer_y, w, footer_h);
    let settings_btn = Rect::new(
        x + w - 6.0 - 34.0,
        footer_y + (footer_h - 32.0) * 0.5,
        34.0,
        32.0,
    );
    let list_clip = Rect::new(x, y, w, (footer_y - SIDEBAR_GAP - y).max(0.0));
    let clip_bottom = list_clip.y + list_clip.h;

    let mut rows = Vec::new();
    let groups = group_sessions_by_project(&state.sessions);
    let mut ly = list_clip.y;
    for (g_idx, (_, group_sessions)) in groups.iter().enumerate() {
        if g_idx > 0 {
            ly += 10.0;
        }
        ly += 20.0 + 2.0;
        for session in group_sessions {
            let row_rect = Rect::new(x, ly, w, ROW_H);
            if row_rect.y < clip_bottom && row_rect.y + row_rect.h > list_clip.y {
                let clipped_y = row_rect.y.max(list_clip.y);
                let clipped_bottom = (row_rect.y + row_rect.h).min(clip_bottom);
                let visible_row = Rect::new(
                    row_rect.x,
                    clipped_y,
                    row_rect.w,
                    (clipped_bottom - clipped_y).max(0.0),
                );
                let menu_rect = Rect::new(
                    row_rect.x + row_rect.w - 2.0 - ROW_MENU_BTN_SIZE,
                    row_rect.y + (row_rect.h - 24.0) * 0.5,
                    ROW_MENU_BTN_SIZE,
                    24.0,
                );
                rows.push(SidebarRowHit {
                    id: session.id.clone(),
                    row_rect: visible_row,
                    menu_rect,
                });
            }
            ly += ROW_H + 2.0;
            ly += (session.children.len() as f32) * (CHILD_ROW_H + 2.0);
        }
    }

    SidebarLayout {
        new_session,
        search_box,
        attention_strip,
        feature_rows,
        list_clip,
        footer_rect,
        settings_btn,
        rows,
    }
}

/// Compute target Y coordinate of the active session row in the sidebar (drives selection slide spring).
pub fn active_sidebar_row_y(rect: Rect, state: &UiState) -> Option<f32> {
    let active_id = state.active_session.as_deref()?;
    let sl = compute_sidebar_layout(rect, state);
    sl.rows
        .iter()
        .find(|r| r.id == active_id)
        .map(|r| r.row_rect.y)
}

/// Draw the live Phase 4 sidebar directly from [`UiState`].
pub fn draw_sidebar_live(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    state: &UiState,
) {
    let c = &theme.colors;
    let sl = compute_sidebar_layout(rect, state);
    fill_rect(dl, rect, c.bg_panel, 0.0);

    let x = rect.x + SIDEBAR_PAD_X;
    let w = (rect.w - SIDEBAR_PAD_X * 2.0).max(0.0);
    let mut y = rect.y + SIDEBAR_PAD_TOP;

    // 1. Logo row (Phase 6.3 "İkiz Kemer" brand mark from `assets/logo/miny-mark.svg`)
    crate::logo::draw_miny_mark(dl, x + 5.0, y + 2.5, 24.0, c.text_baslik, c.accent_nane);
    draw_text_centered(
        dl,
        painter,
        "Miny",
        x + 5.0 + 24.0 + 8.0,
        y,
        28.0,
        FONT_LOGO,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        None,
    );
    // Quiet version tag at the right edge of the logo row (workspace version of this build).
    draw_text_centered(
        dl,
        painter,
        concat!("v", env!("CARGO_PKG_VERSION")),
        x + w - 2.0,
        y,
        28.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Right,
        None,
    );
    y += 28.0 + SIDEBAR_GAP;

    // 2. Features section
    draw_text_centered(
        dl,
        painter,
        "Features",
        x + 6.0,
        y,
        16.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    draw_text_centered(
        dl,
        painter,
        "katalog",
        x + w - 6.0,
        y,
        16.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Right,
        None,
    );
    for (i, (entry, rect)) in state.features.iter().zip(&sl.feature_rows).enumerate() {
        let im = state.motion.interaction(&HitTarget::FeatureEntry(i));
        let vis = draw_interactive_surface(
            dl,
            theme,
            *rect,
            R_ROW,
            c.bg_kuyu,
            lerp_rgba(c.bg_kuyu, c.hover_yuzey, 0.55),
            c.press_yuzey,
            c.hover_border,
            im,
            0.0,
            false,
        );
        let status_w = measure_width(painter, &entry.status, FONT_SMALL, FontFamily::Ui, Weight::Regular);
        let mut label_x = vis.x + 12.0;
        if entry.icon == "phone" {
            let tint = if entry.active { c.accent_nane } else { lerp_rgba(c.text_soluk, c.text_baslik, im.hover) };
            crate::icons::draw_embedded_svg(dl, crate::icons::PHONE_SVG, label_x, vis.y + (vis.h - 16.0) * 0.5, 16.0, tint);
            label_x += 24.0;
        }
        draw_text_centered(
            dl,
            painter,
            &entry.label,
            label_x,
            vis.y,
            vis.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            lerp_rgba(c.text_govde, c.text_baslik, im.hover),
            TextAlign::Left,
            Some((vis.w - (label_x - vis.x) - 12.0 - status_w - 8.0).max(40.0)),
        );
        draw_text_centered(
            dl,
            painter,
            &entry.status,
            vis.x + vis.w - 12.0,
            vis.y,
            vis.h,
            FONT_SMALL,
            FontFamily::Ui,
            if entry.active { Weight::Bold } else { Weight::Regular },
            if entry.active { c.accent_nane } else { c.text_soluk },
            TextAlign::Right,
            None,
        );
    }

    // 3. Actions: "+ Yeni oturum" + Search box
    let new_im = state.motion.interaction(&HitTarget::NewSession);
    let new_btn = draw_interactive_surface(
        dl,
        theme,
        sl.new_session,
        R_ROW,
        c.accent_nane_zemin,
        c.accent_nane_zemin_arti,
        lerp_rgba(c.accent_nane_zemin, c.press_yuzey, 0.35),
        c.accent_nane,
        new_im,
        1.0,
        false,
    );
    let plus_size = 16.0 * (1.0 + 0.04 * new_im.hover * (1.0 - new_im.press.clamp(0.0, 1.0)));
    draw_icon(
        dl,
        "plus",
        new_btn.x + 12.0 + (16.0 - plus_size) * 0.5,
        new_btn.y + (new_btn.h - plus_size) * 0.5,
        plus_size,
        Some(c.accent_nane_acik),
    );
    draw_text_centered(
        dl,
        painter,
        "Yeni oturum",
        new_btn.x + 12.0 + 16.0 + 8.0,
        new_btn.y,
        new_btn.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
        c.accent_nane_acik,
        TextAlign::Left,
        None,
    );

    let search_im = state.motion.interaction(&HitTarget::SearchBox);
    let search_box = draw_interactive_surface(
        dl,
        theme,
        sl.search_box,
        R_ROW,
        c.bg_yuzey,
        lerp_rgba(c.bg_yuzey, c.hover_yuzey, 0.55),
        c.bg_yuzey,
        c.hover_border,
        InteractiveMotion {
            hover: search_im.hover,
            press: 0.0,
        },
        0.0,
        state.search_focused,
    );
    draw_icon(
        dl,
        "search",
        search_box.x + 12.0,
        search_box.y + (search_box.h - 15.0) * 0.5,
        15.0,
        Some(if state.search_focused {
            c.accent_nane
        } else {
            lerp_rgba(c.text_soluk, c.text_baslik, search_im.hover)
        }),
    );

    let text_x = search_box.x + 12.0 + 15.0 + 8.0;
    let show_kbd = state.search_text.is_empty() && !state.search_focused;
    let text_max_w = if show_kbd {
        let kbd_text = "Ctrl K";
        let kbd_tw = measure_width(painter, kbd_text, FONT_SMALL, FontFamily::Ui, Weight::Bold);
        let kbd_w = kbd_tw + 12.0;
        let kbd_h = 20.0;
        let kbd_rect = Rect::new(
            search_box.x + search_box.w - 8.0 - kbd_w,
            search_box.y + (search_box.h - kbd_h) * 0.5,
            kbd_w,
            kbd_h,
        );
        fill_rect(dl, kbd_rect, c.bg_chip_aktif, R_BADGE);
        draw_text_centered(
            dl,
            painter,
            kbd_text,
            kbd_rect.x + kbd_rect.w * 0.5,
            kbd_rect.y,
            kbd_rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.text_soluk,
            TextAlign::Center,
            None,
        );
        (kbd_rect.x - 8.0 - text_x).max(20.0)
    } else {
        (search_box.x + search_box.w - 10.0 - text_x).max(20.0)
    };

    if state.search_text.is_empty() {
        draw_text_centered(
            dl,
            painter,
            "Oturum, proje ya da mesaj ara",
            text_x,
            search_box.y,
            search_box.h,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            Some(text_max_w),
        );
        if state.search_focused {
            draw_caret(dl, theme, text_x, search_box.y + 9.0, 18.0);
        }
    } else {
        draw_text_centered(
            dl,
            painter,
            &state.search_text,
            text_x,
            search_box.y,
            search_box.h,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Regular,
            c.text_baslik,
            TextAlign::Left,
            Some(text_max_w),
        );
        if state.search_focused {
            let tw = measure_width(
                painter,
                &state.search_text,
                FONT_BODY,
                FontFamily::Ui,
                Weight::Regular,
            )
            .min(text_max_w);
            draw_caret(dl, theme, text_x + tw + 1.5, search_box.y + 9.0, 18.0);
        }
    }

    // 4. "Dikkat isteyenler" strip (auto-computed counts from sessions)
    let approval_count = state
        .sessions
        .iter()
        .filter(|s| s.status == SessionStatus::WaitingApproval)
        .count();
    let unread_count = state
        .sessions
        .iter()
        .filter(|s| s.unread && s.status != SessionStatus::WaitingApproval)
        .count();
    let attention_approval = format!("{approval_count} onay bekliyor");
    let attention_unread = format!("{unread_count} bitti, okunmadı");

    let attn_im = state.motion.interaction(&HitTarget::AttentionStrip);
    let attn_box = draw_interactive_surface(
        dl,
        theme,
        sl.attention_strip,
        R_ROW,
        c.bg_kuyu,
        lerp_rgba(c.bg_kuyu, c.hover_yuzey, 0.55),
        c.press_yuzey,
        c.hover_border,
        attn_im,
        0.0,
        false,
    );
    draw_text_centered(
        dl,
        painter,
        "Dikkat isteyenler",
        attn_box.x + 12.0,
        attn_box.y + 8.0,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    let row2_y = attn_box.y + 8.0 + 18.0 + 4.0;
    let mut ax = attn_box.x + 12.0;
    fill_circle(dl, ax + 3.0, row2_y + 9.0, 6.0, c.warn_kehribar);
    ax += 6.0 + 6.0;
    draw_text_centered(
        dl,
        painter,
        &attention_approval,
        ax,
        row2_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.warn_kehribar,
        TextAlign::Left,
        None,
    );
    ax += measure_width(
        painter,
        &attention_approval,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    ) + 14.0;
    fill_circle(dl, ax + 3.0, row2_y + 9.0, 6.0, c.accent_nane);
    ax += 6.0 + 6.0;
    draw_text_centered(
        dl,
        painter,
        &attention_unread,
        ax,
        row2_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.accent_nane,
        TextAlign::Left,
        None,
    );

    // 5. "Oturumlar" header + summary
    let hdr_y = attn_box.y + attn_box.h + SIDEBAR_GAP;
    let total_sessions = state.sessions.len();
    let total_branches: usize = state
        .sessions
        .iter()
        .map(|s| usize::from(s.branch_count).max(s.children.len()))
        .sum();
    let sessions_summary = if total_branches > 0 {
        format!("{total_sessions} · {total_branches} devir")
    } else {
        format!("{total_sessions}")
    };
    draw_text_centered(
        dl,
        painter,
        "Oturumlar",
        x + 6.0,
        hdr_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    draw_text_centered(
        dl,
        painter,
        &sessions_summary,
        x + w - 6.0,
        hdr_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Right,
        None,
    );

    // 6. Session list (clipped)
    dl.push(Command::PushClip(sl.list_clip));
    if state.sessions.is_empty() {
        let empty_card = Rect::new(x, sl.list_clip.y + 4.0, w, 84.0);
        fill_rect(dl, empty_card, c.bg_kuyu, R_ROW);
        let (title, hint) = if state.search_text.is_empty() {
            ("Henüz oturum yok", "Yukarıdaki \"Yeni oturum\" ile başla.")
        } else {
            ("Sonuç yok", "Proje adı ya da başlıkla ara.")
        };
        draw_text_centered(
            dl,
            painter,
            title,
            empty_card.x + 12.0,
            empty_card.y + 16.0,
            20.0,
            FONT_BODY,
            FontFamily::Ui,
            Weight::Bold,
            c.text_govde,
            TextAlign::Left,
            Some(empty_card.w - 24.0),
        );
        draw_text_centered(
            dl,
            painter,
            hint,
            empty_card.x + 12.0,
            empty_card.y + 40.0,
            20.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            Some(empty_card.w - 24.0),
        );
    } else {
        // Spring-sliding active row highlight pill underneath row contents
        if let Some(sel_y) = state.motion.selected_row_y
            && state.active_session.is_some()
        {
            fill_rect(dl, Rect::new(x, sel_y, w, ROW_H), c.bg_odak_satir, R_ROW);
        }
        let groups = group_sessions_by_project(&state.sessions);
        let mut ly = sl.list_clip.y;
        for (g_idx, (group_name, group_sessions)) in groups.iter().enumerate() {
            if g_idx > 0 {
                ly += 10.0;
            }
            draw_icon(
                dl,
                "folder",
                x + 8.0,
                ly + (20.0 - 13.0) * 0.5,
                13.0,
                Some(c.text_en_soluk),
            );
            draw_text_centered(
                dl,
                painter,
                group_name,
                x + 8.0 + 13.0 + 6.0,
                ly,
                20.0,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
                c.text_en_soluk,
                TextAlign::Left,
                Some(w - 32.0),
            );
            ly += 20.0 + 2.0;

            for session in group_sessions {
                let focused = state.active_session.as_deref() == Some(session.id.as_str());
                draw_session_entry_row_animated(
                    dl,
                    painter,
                    theme,
                    Rect::new(x, ly, w, ROW_H),
                    session,
                    focused,
                    state.ram_warning_threshold_bytes,
                    Some(&state.motion),
                );
                ly += ROW_H + 2.0;

                let child_count = session.children.len();
                for (c_idx, child) in session.children.iter().enumerate() {
                    let has_next = c_idx + 1 < child_count;
                    let slot_h = CHILD_ROW_H + 2.0;
                    let key = crate::motion::child_row_key(&session.id, child);
                    let p = state.motion.child_enter.get(&key).copied().unwrap_or(1.0);
                    if p >= 0.999 {
                        draw_child_row(
                            dl,
                            painter,
                            theme,
                            Rect::new(x, ly, w, CHILD_ROW_H),
                            child,
                            has_next,
                        );
                    } else {
                        // Soft entrance: the row slides down out of its parent while the rows below
                        // glide aside, fading in. Clipped to the slot that is opening.
                        let open_h = (slot_h * p).max(1.0);
                        dl.push(Command::PushClip(Rect::new(x, ly, w, open_h)));
                        dl.push(Command::Opacity(p.clamp(0.0, 1.0)));
                        draw_child_row(
                            dl,
                            painter,
                            theme,
                            Rect::new(x, ly - (1.0 - p) * slot_h, w, CHILD_ROW_H),
                            child,
                            has_next,
                        );
                        dl.push(Command::Opacity(1.0));
                        dl.push(Command::PopClip);
                    }
                    ly += slot_h * p;
                }
            }
        }
    }
    dl.push(Command::PopClip);

    // 7. Footer: ADE toplam + optional "yalnız app" RAM + Settings button
    let footer = sl.footer_rect;
    draw_icon(
        dl,
        "ram",
        footer.x + 6.0,
        footer.y + (footer.h - 16.0) * 0.5,
        16.0,
        Some(c.text_soluk),
    );
    let label_x = footer.x + 6.0 + 16.0 + 8.0;
    let total_str = match state.total_ram_bytes {
        Some(b) => {
            if state.app_ram_bytes.is_some() {
                format_ram_bytes(b)
            } else {
                format!("{} RAM", format_ram_bytes(b))
            }
        }
        None => "—".into(),
    };

    if let Some(app_bytes) = state.app_ram_bytes {
        let line1_y = footer.y + 3.0;
        let line2_y = footer.y + 20.0;
        let max_w = (sl.settings_btn.x - 8.0 - label_x).max(40.0);

        draw_text_centered(
            dl,
            painter,
            "ADE toplam",
            label_x,
            line1_y,
            17.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        let total_x = label_x
            + measure_width(
                painter,
                "ADE toplam",
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
            )
            + 6.0;
        draw_text_centered(
            dl,
            painter,
            &total_str,
            total_x,
            line1_y,
            17.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.text_govde,
            TextAlign::Left,
            Some((sl.settings_btn.x - 8.0 - total_x).max(20.0)),
        );

        let app_line = format!("yalnız app {}", format_ram_bytes(app_bytes));
        draw_text_centered(
            dl,
            painter,
            &app_line,
            label_x,
            line2_y,
            17.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            Some(max_w),
        );
    } else {
        draw_text_centered(
            dl,
            painter,
            "ADE toplam",
            label_x,
            footer.y,
            footer.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        let total_x = label_x
            + measure_width(
                painter,
                "ADE toplam",
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Regular,
            )
            + 8.0;
        draw_text_centered(
            dl,
            painter,
            &total_str,
            total_x,
            footer.y,
            footer.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.text_govde,
            TextAlign::Left,
            Some((sl.settings_btn.x - 8.0 - total_x).max(20.0)),
        );
    }

    let settings_im = state.motion.interaction(&HitTarget::Settings);
    let settings_rect = draw_interactive_surface(
        dl,
        theme,
        sl.settings_btn,
        R_SMALL_BTN,
        c.bg_yuzey,
        c.hover_yuzey,
        c.press_yuzey,
        c.hover_border,
        settings_im,
        1.0,
        false,
    );
    let gear_size = 15.0 * (1.0 + 0.05 * settings_im.hover * (1.0 - settings_im.press.clamp(0.0, 1.0)));
    draw_icon(
        dl,
        "settings",
        settings_rect.x + (settings_rect.w - gear_size) * 0.5,
        settings_rect.y + (settings_rect.h - gear_size) * 0.5,
        gear_size,
        Some(lerp_rgba(c.text_govde, c.text_baslik, settings_im.hover)),
    );
}

/// Drop trailing `" · "` parts (elapsed time first, then RAM) until the subtitle fits `max_w`, so the
/// row never ends in a mid-word ellipsis. The agent and status parts always stay.
fn fit_subtitle(painter: &mut CpuPainter, subtitle: &str, max_w: f32) -> String {
    let mut parts: Vec<&str> = subtitle.split(" · ").collect();
    while parts.len() > 2
        && measure_width(painter, &parts.join(" · "), FONT_SMALL, FontFamily::Ui, Weight::Regular)
            > max_w
    {
        parts.pop();
    }
    parts.join(" · ")
}

/// Draw a live [`SessionEntry`] row in the sidebar, including `AgentKind` icon, status badges,
/// inline RAM/branch pills, and subtle right-side `⋯` menu trigger.
pub fn draw_session_entry_row(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    s: &SessionEntry,
    focused: bool,
) {
    draw_session_entry_row_with_threshold(
        dl,
        painter,
        theme,
        rect,
        s,
        focused,
        crate::state::RAM_HIGH_THRESHOLD_BYTES,
    );
}

fn draw_session_entry_row_with_threshold(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    s: &SessionEntry,
    focused: bool,
    ram_threshold_bytes: u64,
) {
    draw_session_entry_row_animated(
        dl,
        painter,
        theme,
        rect,
        s,
        focused,
        ram_threshold_bytes,
        None,
    );
}

#[allow(clippy::too_many_arguments)]
fn draw_session_entry_row_animated(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    s: &SessionEntry,
    focused: bool,
    ram_threshold_bytes: u64,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let closed = s.status == SessionStatus::ClosedTab;
    let running = s.status == SessionStatus::Running;
    let corner_badge = s.corner_badge();
    let sub_tone = s.subtext_tone();
    let ram_high = s.ram_high_with_threshold(ram_threshold_bytes);
    let branch_count = (s.branch_count > 0).then_some(s.branch_count);
    let subtitle = s.formatted_subtitle();

    let row_im = motion
        .map(|m| m.interaction(&HitTarget::SessionRow(s.id.clone())))
        .unwrap_or(InteractiveMotion::REST);
    let menu_im = motion
        .map(|m| m.interaction(&HitTarget::SessionRowMenu(s.id.clone())))
        .unwrap_or(InteractiveMotion::REST);
    let hover_t = motion
        .and_then(|m| m.row_hover.get(&s.id).copied())
        .unwrap_or(0.0)
        .max(row_im.hover)
        .max(menu_im.hover);
    let has_sliding_sel = motion.is_some_and(|m| m.selected_row_y.is_some());
    let row_vis = interactive_rect(
        rect,
        InteractiveMotion {
            hover: 0.0,
            press: row_im.press,
        },
        0.0,
    );

    // A finished session nobody has opened yet: a lighter row so it reads as "not looked at".
    let unseen = s.unread && !focused && !closed && !running;
    let unseen_color = lerp_rgba(c.bg_panel, c.hover_yuzey, 0.8);
    let cut_color = if focused {
        interactive_fill_color(
            c.bg_odak_satir,
            lerp_rgba(c.bg_odak_satir, c.hover_yuzey, 0.45),
            c.press_yuzey,
            InteractiveMotion {
                hover: hover_t,
                press: row_im.press,
            },
        )
    } else if hover_t > 0.01 || row_im.press > 0.01 {
        interactive_fill_color(
            c.bg_panel,
            lerp_rgba(c.bg_panel, c.hover_yuzey, 0.55),
            c.press_yuzey,
            InteractiveMotion {
                hover: hover_t,
                press: row_im.press,
            },
        )
    } else if unseen {
        unseen_color
    } else {
        c.bg_panel
    };

    if (focused && (!has_sliding_sel || row_im.press > 0.01))
        || (!focused && (hover_t > 0.01 || row_im.press > 0.01 || unseen))
    {
        fill_rect(dl, row_vis, cut_color, R_ROW);
    }

    let ring_x = rect.x + 6.0;
    let ring_y = rect.y + (rect.h - 32.0) * 0.5;
    let cx = ring_x + 16.0;
    let cy = ring_y + 16.0;

    if closed {
        dl.push(Command::Opacity(0.55));
    }
    let smooth_pct = motion.and_then(|m| m.ring_pct.get(&s.id).copied());
    draw_context_ring_smooth(
        dl,
        theme,
        cx,
        cy,
        13.0,
        3.0,
        s.context_ring(),
        smooth_pct,
        1.0,
        true,
    );
    draw_agent_icon_centered(dl, theme, s.agent, cx, cy, s.agent.row_icon_size());

    if running {
        fill_circle_cutout(
            dl,
            ring_x + 32.0 + 1.0 - 4.0,
            ring_y + 32.0 + 1.0 - 4.0,
            8.0,
            c.accent_nane,
            cut_color,
            2.0,
        );
    }

    let badge_scale = motion
        .and_then(|m| m.badge_pop.get(&s.id).copied())
        .unwrap_or(1.0);
    match corner_badge {
        CornerBadge::None => {}
        CornerBadge::Unread => {
            fill_circle_cutout(
                dl,
                ring_x + 32.0 + 1.0 - 4.0,
                ring_y - 1.0 + 4.0,
                8.0 * badge_scale,
                c.accent_nane,
                cut_color,
                2.0,
            );
        }
        CornerBadge::Approval => {
            let bx = ring_x + 32.0 + 5.0 - 8.0;
            let by = ring_y - 5.0 + 8.0;
            fill_circle_cutout(dl, bx, by, 16.0 * badge_scale, c.warn_kehribar, cut_color, 2.0);
            draw_text_centered(
                dl,
                painter,
                "!",
                bx,
                by - 8.0,
                16.0,
                FONT_SMALL * badge_scale.clamp(0.6, 1.05),
                FontFamily::Ui,
                Weight::Bold,
                c.badge_ustu,
                TextAlign::Center,
                None,
            );
        }
        CornerBadge::Error => {
            let bx = ring_x + 32.0 + 5.0 - 8.0;
            let by = ring_y - 5.0 + 8.0;
            fill_circle_cutout(dl, bx, by, 16.0 * badge_scale, c.err_gul, cut_color, 2.0);
            let icon_s = 8.0 * badge_scale.clamp(0.6, 1.05);
            draw_icon(
                dl,
                "badge-x",
                bx - icon_s * 0.5,
                by - icon_s * 0.5,
                icon_s,
                Some(c.badge_ustu),
            );
        }
    }
    if closed {
        dl.push(Command::Opacity(1.0));
    }

    // Subtle `⋯` menu trigger on the right edge (with rounded hover/press pill)
    let menu_x = rect.x + rect.w - 2.0 - ROW_MENU_BTN_SIZE;
    let menu_y = rect.y + (rect.h - 24.0) * 0.5;
    let menu_rect = Rect::new(menu_x, menu_y, ROW_MENU_BTN_SIZE, 24.0);
    let menu_vis = if menu_im.hover > 0.01 || menu_im.press > 0.01 {
        draw_interactive_surface(
            dl,
            theme,
            menu_rect,
            R_BADGE,
            cut_color,
            c.hover_yuzey,
            c.press_yuzey,
            c.hover_border,
            menu_im,
            0.0,
            false,
        )
    } else {
        menu_rect
    };
    draw_more_dots(
        dl,
        menu_vis.x + menu_vis.w * 0.5,
        menu_vis.y + menu_vis.h * 0.5,
        lerp_rgba(
            if focused {
                c.text_soluk
            } else {
                c.text_en_soluk
            },
            c.text_baslik,
            menu_im.hover,
        ),
    );

    let text_x = ring_x + 32.0 + 8.0;
    let text_right = menu_x - 1.0;
    let text_w = (text_right - text_x).max(0.0);
    let title_top = rect.y + 5.0;
    let sub_top = title_top + 18.0 + 1.0;

    let mut badges_w = 0.0;
    let ram_badge_w = if ram_high {
        let w = measure_width(painter, "RAM", FONT_SMALL, FontFamily::Ui, Weight::Bold) + 12.0;
        badges_w += 6.0 + w;
        w
    } else {
        0.0
    };
    let branch_badge_w = if let Some(n) = branch_count {
        let num_str = n.to_string();
        let nw = measure_width(
            painter,
            &num_str,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
        );
        let chevron_extra = if s.branch_expanded.is_some() {
            13.0
        } else {
            0.0
        };
        let w = 6.0 + 11.0 + 4.0 + nw + chevron_extra + 6.0;
        badges_w += 6.0 + w;
        w
    } else {
        0.0
    };

    let title_color = if closed {
        c.text_soluk
    } else if focused {
        c.text_baslik
    } else {
        c.text_govde
    };
    let title_weight = if focused {
        Weight::Bold
    } else {
        Weight::Regular
    };

    let title_max_w = (text_w - badges_w).max(24.0);
    draw_text_centered(
        dl,
        painter,
        &s.title,
        text_x,
        title_top,
        18.0,
        FONT_BODY,
        FontFamily::Ui,
        title_weight,
        title_color,
        TextAlign::Left,
        Some(title_max_w),
    );

    let actual_title_w =
        measure_width(painter, &s.title, FONT_BODY, FontFamily::Ui, title_weight).min(title_max_w);
    let mut bx = text_x + actual_title_w;

    if ram_high {
        bx += 6.0;
        let badge_rect = Rect::new(bx, title_top + 0.5, ram_badge_w, 17.0);
        fill_rect(dl, badge_rect, c.warn_sari_zemin, R_BADGE);
        draw_text_centered(
            dl,
            painter,
            "RAM",
            badge_rect.x + badge_rect.w * 0.5,
            badge_rect.y,
            badge_rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.warn_sari,
            TextAlign::Center,
            None,
        );
        bx += ram_badge_w;
    }

    if let Some(n) = branch_count {
        bx += 6.0;
        let badge_rect = Rect::new(bx, title_top + 0.5, branch_badge_w, 17.0);
        fill_rect(dl, badge_rect, c.bg_yuzey, R_BADGE);
        draw_icon(
            dl,
            "branch",
            badge_rect.x + 6.0,
            badge_rect.y + 3.0,
            11.0,
            Some(c.text_soluk),
        );
        let num_str = n.to_string();
        let num_x = badge_rect.x + 6.0 + 11.0 + 4.0;
        draw_text_centered(
            dl,
            painter,
            &num_str,
            num_x,
            badge_rect.y,
            badge_rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        if let Some(expanded) = s.branch_expanded {
            let dir = if expanded {
                ChevronDir::Down
            } else {
                ChevronDir::Right
            };
            let chev_x = badge_rect.x + badge_rect.w - 6.0 - 9.0;
            draw_chevron(dl, chev_x, badge_rect.y + 4.0, 9.0, dir, c.text_soluk);
        }
    }

    let sub_color = match sub_tone {
        SubtextTone::Normal => c.text_soluk,
        SubtextTone::Closed => c.text_en_soluk,
        SubtextTone::Returned => c.accent_nane,
        SubtextTone::Error => c.err_gul,
    };
    let subtitle = fit_subtitle(painter, &subtitle, text_w);
    draw_text_centered(
        dl,
        painter,
        &subtitle,
        text_x,
        sub_top,
        17.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        sub_color,
        TextAlign::Left,
        Some(text_w),
    );
}

pub fn draw_sidebar(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    data: &SidebarData,
) {
    let c = &theme.colors;
    fill_rect(dl, rect, c.bg_panel, 0.0);

    let x = rect.x + SIDEBAR_PAD_X;
    let w = rect.w - SIDEBAR_PAD_X * 2.0;
    let mut y = rect.y + SIDEBAR_PAD_TOP;

    // 1. Logo row (h = 28, padding 0 5, gap 8)
    crate::logo::draw_miny_mark(dl, x + 5.0, y + 2.5, 24.0, c.text_baslik, c.accent_nane);
    draw_text_centered(
        dl,
        painter,
        "Miny",
        x + 5.0 + 24.0 + 8.0,
        y,
        28.0,
        FONT_LOGO,
        FontFamily::Ui,
        Weight::Bold,
        c.text_baslik,
        TextAlign::Left,
        None,
    );
    y += 28.0 + SIDEBAR_GAP;

    // 2. Features section (gap 8)
    draw_text_centered(
        dl,
        painter,
        "Features",
        x + 6.0,
        y,
        16.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    draw_text_centered(
        dl,
        painter,
        "katalog",
        x + w - 6.0,
        y,
        16.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Right,
        None,
    );
    y += 16.0 + 8.0;

    let empty_box = Rect::new(x, y, w, 34.0);
    fill_rect(dl, empty_box, c.bg_kuyu, R_ROW);
    draw_text_centered(
        dl,
        painter,
        "Henüz bir şey yok",
        empty_box.x + 12.0,
        empty_box.y,
        empty_box.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    y += empty_box.h + SIDEBAR_GAP;

    // 3. Actions: "+ Yeni oturum" (h = 38) + Search (h = 36), gap 8
    let new_btn = Rect::new(x, y, w, 38.0);
    fill_rect(dl, new_btn, c.accent_nane_zemin, R_ROW);
    draw_icon(
        dl,
        "plus",
        new_btn.x + 12.0,
        new_btn.y + (new_btn.h - 16.0) * 0.5,
        16.0,
        Some(c.accent_nane_acik),
    );
    draw_text_centered(
        dl,
        painter,
        "Yeni oturum",
        new_btn.x + 12.0 + 16.0 + 8.0,
        new_btn.y,
        new_btn.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Bold,
        c.accent_nane_acik,
        TextAlign::Left,
        None,
    );
    y += new_btn.h + 8.0;

    let search_box = Rect::new(x, y, w, 36.0);
    fill_rect(dl, search_box, c.bg_yuzey, R_ROW);
    draw_icon(
        dl,
        "search",
        search_box.x + 12.0,
        search_box.y + (search_box.h - 15.0) * 0.5,
        15.0,
        Some(c.text_soluk),
    );
    let kbd_text = "Ctrl K";
    // Canvas specifies weight 500; rounded explicitly to 600 (`Weight::Bold`, ade-core has 400/600 only).
    let kbd_tw = measure_width(painter, kbd_text, FONT_SMALL, FontFamily::Ui, Weight::Bold);
    let kbd_w = kbd_tw + 12.0;
    let kbd_h = 20.0;
    let kbd_rect = Rect::new(
        search_box.x + search_box.w - 8.0 - kbd_w,
        search_box.y + (search_box.h - kbd_h) * 0.5,
        kbd_w,
        kbd_h,
    );
    fill_rect(dl, kbd_rect, c.bg_yuzey_arti, R_BADGE);
    draw_text_centered(
        dl,
        painter,
        kbd_text,
        kbd_rect.x + kbd_rect.w * 0.5,
        kbd_rect.y,
        kbd_rect.h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.text_soluk,
        TextAlign::Center,
        None,
    );
    let placeholder_x = search_box.x + 12.0 + 15.0 + 8.0;
    let placeholder_max_w = (kbd_rect.x - 8.0 - placeholder_x).max(20.0);
    draw_text_centered(
        dl,
        painter,
        "Oturum, proje ya da mesaj ara",
        placeholder_x,
        search_box.y,
        search_box.h,
        FONT_BODY,
        FontFamily::Ui,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Left,
        Some(placeholder_max_w),
    );
    y += search_box.h + SIDEBAR_GAP;

    // 4. "Dikkat isteyenler" strip (h = 56, padding 8 12, gap 4)
    let attn_box = Rect::new(x, y, w, 56.0);
    fill_rect(dl, attn_box, c.bg_kuyu, R_ROW);
    draw_text_centered(
        dl,
        painter,
        "Dikkat isteyenler",
        attn_box.x + 12.0,
        attn_box.y + 8.0,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    let row2_y = attn_box.y + 8.0 + 18.0 + 4.0;
    let mut ax = attn_box.x + 12.0;
    fill_circle(dl, ax + 3.0, row2_y + 9.0, 6.0, c.warn_kehribar);
    ax += 6.0 + 6.0;
    draw_text_centered(
        dl,
        painter,
        &data.attention_approval,
        ax,
        row2_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.warn_kehribar,
        TextAlign::Left,
        None,
    );
    ax += measure_width(
        painter,
        &data.attention_approval,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
    ) + 14.0;
    fill_circle(dl, ax + 3.0, row2_y + 9.0, 6.0, c.accent_nane);
    ax += 6.0 + 6.0;
    draw_text_centered(
        dl,
        painter,
        &data.attention_unread,
        ax,
        row2_y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.accent_nane,
        TextAlign::Left,
        None,
    );
    y += attn_box.h + SIDEBAR_GAP;

    // 5. "Oturumlar" header (h = 18) + summary
    draw_text_centered(
        dl,
        painter,
        "Oturumlar",
        x + 6.0,
        y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    draw_text_centered(
        dl,
        painter,
        &data.sessions_summary,
        x + w - 6.0,
        y,
        18.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_en_soluk,
        TextAlign::Right,
        None,
    );
    y += 18.0 + 8.0; // gap 16 - margin-top 8 = 8

    // Footer geometry (bottom of sidebar)
    let footer_h = 36.0;
    let footer_y = rect.y + rect.h - SIDEBAR_PAD_BOTTOM - footer_h;
    let list_clip = Rect::new(x, y, w, (footer_y - SIDEBAR_GAP - y).max(0.0));

    // 6. Session list (clipped to available vertical budget)
    dl.push(Command::PushClip(list_clip));
    let mut ly = list_clip.y;
    for (g_idx, group) in data.groups.iter().enumerate() {
        if g_idx > 0 {
            ly += 10.0;
        }
        // Group header (h = 20, padding 0 8, gap 6)
        draw_icon(
            dl,
            "folder",
            x + 8.0,
            ly + (20.0 - 13.0) * 0.5,
            13.0,
            Some(c.text_en_soluk),
        );
        draw_text_centered(
            dl,
            painter,
            &group.name,
            x + 8.0 + 13.0 + 6.0,
            ly,
            20.0,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_en_soluk,
            TextAlign::Left,
            Some(w - 32.0),
        );
        ly += 20.0 + 2.0;

        for session in &group.sessions {
            draw_session_row(dl, painter, theme, Rect::new(x, ly, w, ROW_H), session);
            ly += ROW_H + 2.0;

            let child_count = session.children.len();
            for (c_idx, child) in session.children.iter().enumerate() {
                let has_next = c_idx + 1 < child_count;
                draw_child_row(
                    dl,
                    painter,
                    theme,
                    Rect::new(x, ly, w, CHILD_ROW_H),
                    child,
                    has_next,
                );
                ly += CHILD_ROW_H + 2.0;
            }
        }
    }
    dl.push(Command::PopClip);

    // 7. Footer: ADE total RAM + Settings button
    draw_icon(
        dl,
        "ram",
        x + 6.0,
        footer_y + (footer_h - 16.0) * 0.5,
        16.0,
        Some(c.text_soluk),
    );
    let label_x = x + 6.0 + 16.0 + 8.0;
    draw_text_centered(
        dl,
        painter,
        "ADE toplam",
        label_x,
        footer_y,
        footer_h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_soluk,
        TextAlign::Left,
        None,
    );
    let total_x = label_x
        + measure_width(
            painter,
            "ADE toplam",
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
        )
        + 8.0;
    draw_text_centered(
        dl,
        painter,
        &data.total_ram,
        total_x,
        footer_y,
        footer_h,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Bold,
        c.text_govde,
        TextAlign::Left,
        None,
    );

    let settings_rect = Rect::new(
        x + w - 6.0 - 34.0,
        footer_y + (footer_h - 32.0) * 0.5,
        34.0,
        32.0,
    );
    fill_rect(dl, settings_rect, c.bg_yuzey, R_SMALL_BTN);
    draw_icon(
        dl,
        "settings",
        settings_rect.x + (settings_rect.w - 15.0) * 0.5,
        settings_rect.y + (settings_rect.h - 15.0) * 0.5,
        15.0,
        Some(c.text_govde),
    );
}

pub fn draw_session_row(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    s: &SessionItem,
) {
    let c = &theme.colors;
    let cut_color = if s.focused {
        c.bg_odak_satir
    } else {
        c.bg_panel
    };
    if s.focused {
        fill_rect(dl, rect, c.bg_odak_satir, R_ROW);
    }

    // Ring container (32x32, padding_x = 6 per checkpoint4)
    let ring_x = rect.x + 6.0;
    let ring_y = rect.y + (rect.h - 32.0) * 0.5;
    let cx = ring_x + 16.0;
    let cy = ring_y + 16.0;

    if s.closed {
        dl.push(Command::Opacity(0.55));
    }
    draw_context_ring(dl, theme, cx, cy, 13.0, 3.0, s.context, 1.0, true);
    draw_ai_icon_centered(dl, theme, s.provider, cx, cy, s.provider.row_icon_size());

    // Running breathing dot (bottom-right: right -1, bottom -1, diameter 8)
    if s.running {
        fill_circle_cutout(
            dl,
            ring_x + 32.0 + 1.0 - 4.0,
            ring_y + 32.0 + 1.0 - 4.0,
            8.0,
            c.accent_nane,
            cut_color,
            2.0,
        );
    }

    // Top-right corner badge (priority: Error > Approval > Unread)
    match s.corner_badge {
        CornerBadge::None => {}
        CornerBadge::Unread => {
            fill_circle_cutout(
                dl,
                ring_x + 32.0 + 1.0 - 4.0,
                ring_y - 1.0 + 4.0,
                8.0,
                c.accent_nane,
                cut_color,
                2.0,
            );
        }
        CornerBadge::Approval => {
            let bx = ring_x + 32.0 + 5.0 - 8.0;
            let by = ring_y - 5.0 + 8.0;
            fill_circle_cutout(dl, bx, by, 16.0, c.warn_kehribar, cut_color, 2.0);
            draw_text_centered(
                dl,
                painter,
                "!",
                bx,
                by - 8.0,
                16.0,
                FONT_SMALL,
                FontFamily::Ui,
                Weight::Bold,
                c.badge_ustu,
                TextAlign::Center,
                None,
            );
        }
        CornerBadge::Error => {
            let bx = ring_x + 32.0 + 5.0 - 8.0;
            let by = ring_y - 5.0 + 8.0;
            fill_circle_cutout(dl, bx, by, 16.0, c.err_gul, cut_color, 2.0);
            draw_icon(dl, "badge-x", bx - 4.0, by - 4.0, 8.0, Some(c.badge_ustu));
        }
    }
    if s.closed {
        dl.push(Command::Opacity(1.0));
    }

    // Text column (x = ring_x + 32 + 8 = rect.x + 46, available width = rect.w - 50 = 222px)
    let text_x = ring_x + 32.0 + 8.0;
    let text_right = rect.x + rect.w - 4.0;
    let text_w = (text_right - text_x).max(0.0);
    let title_top = rect.y + 5.0; // (46 - (18 + 1 + 17)) / 2 = 5.0
    let sub_top = title_top + 18.0 + 1.0;

    // Reserve right-side inline badges (RAM badge, branch badge)
    let mut badges_w = 0.0;
    let ram_badge_w = if s.ram_high {
        let w = measure_width(painter, "RAM", FONT_SMALL, FontFamily::Ui, Weight::Bold) + 12.0;
        badges_w += 6.0 + w;
        w
    } else {
        0.0
    };
    let branch_badge_w = if let Some(n) = s.branch_count {
        let num_str = n.to_string();
        let nw = measure_width(
            painter,
            &num_str,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
        );
        let chevron_extra = if s.branch_expanded.is_some() {
            13.0
        } else {
            0.0
        };
        let w = 6.0 + 11.0 + 4.0 + nw + chevron_extra + 6.0;
        badges_w += 6.0 + w;
        w
    } else {
        0.0
    };

    let title_color = if s.closed {
        c.text_soluk
    } else if s.focused {
        c.text_baslik
    } else {
        c.text_govde
    };
    let title_weight = if s.focused {
        Weight::Bold
    } else {
        Weight::Regular
    };

    let title_max_w = (text_w - badges_w).max(24.0);
    draw_text_centered(
        dl,
        painter,
        &s.title,
        text_x,
        title_top,
        18.0,
        FONT_BODY,
        FontFamily::Ui,
        title_weight,
        title_color,
        TextAlign::Left,
        Some(title_max_w),
    );

    // Place badges immediately after the rendered title (clamped inside text_right)
    let actual_title_w =
        measure_width(painter, &s.title, FONT_BODY, FontFamily::Ui, title_weight).min(title_max_w);
    let mut bx = text_x + actual_title_w;

    if s.ram_high {
        bx += 6.0;
        let badge_rect = Rect::new(bx, title_top + 0.5, ram_badge_w, 17.0);
        fill_rect(dl, badge_rect, c.warn_sari_zemin, R_BADGE);
        draw_text_centered(
            dl,
            painter,
            "RAM",
            badge_rect.x + badge_rect.w * 0.5,
            badge_rect.y,
            badge_rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Bold,
            c.warn_sari,
            TextAlign::Center,
            None,
        );
        bx += ram_badge_w;
    }

    if let Some(n) = s.branch_count {
        bx += 6.0;
        let badge_rect = Rect::new(bx, title_top + 0.5, branch_badge_w, 17.0);
        fill_rect(dl, badge_rect, c.bg_yuzey, R_BADGE);
        draw_icon(
            dl,
            "branch",
            badge_rect.x + 6.0,
            badge_rect.y + 3.0,
            11.0,
            Some(c.text_soluk),
        );
        let num_str = n.to_string();
        let num_x = badge_rect.x + 6.0 + 11.0 + 4.0;
        draw_text_centered(
            dl,
            painter,
            &num_str,
            num_x,
            badge_rect.y,
            badge_rect.h,
            FONT_SMALL,
            FontFamily::Ui,
            Weight::Regular,
            c.text_soluk,
            TextAlign::Left,
            None,
        );
        if let Some(expanded) = s.branch_expanded {
            let dir = if expanded {
                ChevronDir::Down
            } else {
                ChevronDir::Right
            };
            let chev_x = badge_rect.x + badge_rect.w - 6.0 - 9.0;
            draw_chevron(dl, chev_x, badge_rect.y + 4.0, 9.0, dir, c.text_soluk);
        }
    }

    // Subtitle
    let sub_color = match s.sub_tone {
        SubtextTone::Normal => c.text_soluk,
        SubtextTone::Closed => c.text_en_soluk,
        SubtextTone::Returned => c.accent_nane,
        SubtextTone::Error => c.err_gul,
    };
    draw_text_centered(
        dl,
        painter,
        &s.sub,
        text_x,
        sub_top,
        17.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        sub_color,
        TextAlign::Left,
        Some(text_w),
    );
}

pub fn draw_child_row(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    rect: Rect,
    child: &ChildSessionItem,
    has_next: bool,
) {
    let c = &theme.colors;
    // Connector aligns with parent ring center (rect.x + 22 in checkpoint4: left 21px + 0.75px)
    let conn_x = rect.x + 21.75;
    let mid_y = rect.y + rect.h * 0.5;
    let continue_to = if has_next {
        Some(rect.y + rect.h + 4.0)
    } else {
        None
    };
    draw_branch_connector(
        dl,
        conn_x,
        rect.y - 9.0,
        mid_y,
        rect.x + 37.0,
        continue_to,
        c.line_bag,
    );

    // Child ring (26x26, indent 22 + padding-left 18 = 40)
    let ring_x = rect.x + 40.0;
    let ring_y = rect.y + (rect.h - 26.0) * 0.5;
    let cx = ring_x + 13.0;
    let cy = ring_y + 13.0;
    draw_context_ring(dl, theme, cx, cy, 10.5, 2.5, child.context, 1.0, true);
    draw_ai_icon_centered(dl, theme, child.provider, cx, cy, child.provider.child_icon_size());

    if child.running {
        fill_circle_cutout(
            dl,
            ring_x + 26.0 + 1.0 - 3.5,
            ring_y + 26.0 + 1.0 - 3.5,
            7.0,
            c.accent_nane,
            c.bg_panel,
            2.0,
        );
    }
    if child.error {
        let bx = ring_x + 26.0 + 4.0 - 7.0;
        let by = ring_y - 4.0 + 7.0;
        fill_circle_cutout(dl, bx, by, 14.0, c.err_gul, c.bg_panel, 2.0);
        draw_icon(dl, "badge-x", bx - 3.5, by - 3.5, 7.0, Some(c.badge_ustu));
    }

    let text_x = ring_x + 26.0 + 9.0;
    let text_w = (rect.x + rect.w - 8.0 - text_x).max(20.0);
    let title_top = rect.y + 3.0;
    let sub_top = title_top + 17.0;

    draw_text_centered(
        dl,
        painter,
        &child.title,
        text_x,
        title_top,
        17.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        c.text_ikincil,
        TextAlign::Left,
        Some(text_w),
    );

    let sub_color = match child.sub_tone {
        SubtextTone::Normal => c.text_soluk,
        SubtextTone::Closed => c.text_en_soluk,
        SubtextTone::Returned => c.accent_nane,
        SubtextTone::Error => c.err_gul,
    };
    draw_text_centered(
        dl,
        painter,
        &child.sub,
        text_x,
        sub_top,
        17.0,
        FONT_SMALL,
        FontFamily::Ui,
        Weight::Regular,
        with_alpha(sub_color, 1.0),
        TextAlign::Left,
        Some(text_w),
    );
}
