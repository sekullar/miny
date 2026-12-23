//! "Uzaktan yönetme" pop-up: switch, pairing steps, one-time code, paired phone.
//!
//! One modal, four states (see [`RemoteStage`]). It reuses the Settings hit targets for the
//! switch and the main button, so the app model handles both entry points the same way.

use ade_core::{CpuPainter, DisplayList, FontFamily, Rect, TextAlign, Weight};

use crate::hit::HitTarget;
use crate::icons::{PHONE_SVG, draw_embedded_svg};
use crate::layout::{WindowLayout, wrap_text};
use crate::motion::{UiMotionState, lerp_rgba};
use crate::primitives::{
    draw_icon, draw_interactive_surface, draw_text_centered, fill_circle, fill_rect,
    fill_rect_shadow,
};
use crate::state::{RemotePanelData, RemoteStage};
use crate::theme::{
    FONT_BODY, FONT_SESSION_TITLE, FONT_SMALL, R_BADGE, R_CARD, R_MED_BTN, R_ROW, R_SMALL_BTN,
    Theme,
};

const CARD_W: f32 = 460.0;
const CARD_H: f32 = 452.0;
const PAD: f32 = 20.0;

/// Rectangles of the pop-up.
#[derive(Debug, Clone, Copy)]
pub struct RemotePanelLayout {
    pub card: Rect,
    pub close_btn: Rect,
    /// Chip next to `Esc`: phone app download QR.
    pub get_app: Rect,
    pub toggle_row: Rect,
    pub toggle: Rect,
    pub stage: Rect,
    pub action: Rect,
    pub footer: Rect,
}

pub fn compute_remote_panel_layout(layout: &WindowLayout) -> RemotePanelLayout {
    let card = layout.center_modal(CARD_W, CARD_H, 16.0, 16.0);
    let x = card.x + PAD;
    let w = card.w - PAD * 2.0;
    let close_btn = Rect::new(card.x + card.w - PAD - 40.0, card.y + PAD + 2.0, 40.0, 20.0);
    let get_app = Rect::new(close_btn.x - 8.0 - 128.0, close_btn.y, 128.0, 20.0);
    let toggle_row = Rect::new(x, card.y + 78.0, w, 48.0);
    let toggle = Rect::new(toggle_row.x + toggle_row.w - 12.0 - 74.0, toggle_row.y + 10.0, 74.0, 28.0);
    let footer = Rect::new(x, card.y + card.h - PAD - 38.0, w, 38.0);
    let stage = Rect::new(x, toggle_row.y + toggle_row.h + 10.0, w, footer.y - 12.0 - (toggle_row.y + toggle_row.h + 10.0));
    let action = Rect::new(stage.x + 16.0, stage.y + stage.h - 16.0 - 38.0, stage.w - 32.0, 38.0);
    RemotePanelLayout { card, close_btn, get_app, toggle_row, toggle, stage, action, footer }
}

/// Split the code into two centered lines of equal length (`AAAQ-EAYE-…`).
fn code_lines(code: &str) -> (String, String) {
    let groups: Vec<&str> = code.split('-').collect();
    let first = groups.len().div_ceil(2);
    (groups[..first].join("-"), groups[first..].join("-"))
}

fn has_action(data: &RemotePanelData) -> bool {
    !data.app_qr && !data.action.is_empty() && !matches!(data.stage, RemoteStage::Off)
}

/// Where the latest phone app is published (same file name in every release).
pub const APP_DOWNLOAD_URL: &str = "https://github.com/sekullar/miny/releases/latest/download/Miny-Mobile.apk";

/// Dark modules of the QR code for `text` (`size × size`, row-major), `None` if it does not fit.
pub fn qr_modules(text: &str) -> Option<(usize, Vec<bool>)> {
    let qr = qrcodegen::QrCode::encode_text(text, qrcodegen::QrCodeEcc::Medium).ok()?;
    let n = qr.size();
    let cells = (0..n).flat_map(|y| (0..n).map(move |x| (x, y))).map(|(x, y)| qr.get_module(x, y)).collect();
    Some((n as usize, cells))
}

/// QR box (always black on white, so any phone camera reads it on every theme) and caption.
fn draw_app_qr(dl: &mut DisplayList, painter: &mut CpuPainter, theme: &Theme, s: Rect) {
    let c = &theme.colors;
    let ix = s.x + 16.0;
    let box_px = 176.0_f32;
    let boxr = Rect::new(ix, s.y + 16.0, box_px, box_px);
    fill_rect(dl, boxr, crate::theme::QR_LIGHT, R_ROW);
    if let Some((n, cells)) = qr_modules(APP_DOWNLOAD_URL) {
        let cell = (box_px / (n as f32 + 4.0)).floor().max(1.0);
        let ox = boxr.x + ((box_px - cell * n as f32) * 0.5).floor();
        let oy = boxr.y + ((box_px - cell * n as f32) * 0.5).floor();
        let black = crate::theme::QR_DARK;
        for (i, dark) in cells.iter().enumerate() {
            if *dark {
                fill_rect(dl, Rect::new(ox + (i % n) as f32 * cell, oy + (i / n) as f32 * cell, cell, cell), black, 0.0);
            }
        }
    }
    let tx = boxr.x + box_px + 16.0;
    let tw = s.x + s.w - 16.0 - tx;
    draw_text_centered(dl, painter, "Telefona indir", tx, boxr.y, 24.0, FONT_BODY, FontFamily::Ui, Weight::Bold, c.text_baslik, TextAlign::Left, Some(tw));
    para(dl, painter, "Telefonun kamerasıyla okut, indirilen dosyayı aç ve kur. Bilinmeyen kaynak izni istenirse ver.", tx, tw, boxr.y + 30.0, c.text_soluk, false);
    para(dl, painter, "Sonra bu pencerede açıp Telefonu eşleştir de.", tx, tw, boxr.y + 30.0 + 19.0 * 4.0 + 6.0, c.text_en_soluk, false);
}

pub fn draw_remote_panel(
    dl: &mut DisplayList,
    painter: &mut CpuPainter,
    theme: &Theme,
    layout: &WindowLayout,
    data: &RemotePanelData,
    motion: Option<&UiMotionState>,
) {
    let c = &theme.colors;
    let pl = compute_remote_panel_layout(layout);
    let im = |t: HitTarget| motion.map(|m| m.interaction(&t)).unwrap_or_default();

    fill_rect(dl, Rect::new(0.0, 0.0, layout.width, layout.height), c.scrim_modal, 0.0);
    fill_rect_shadow(dl, pl.card, c.bg_yuzey, R_CARD, (0.0, 10.0, 16.0, c.shadow_popover));

    // Header: phone tile, title, subtitle, Esc chip
    let tile = Rect::new(pl.card.x + PAD, pl.card.y + PAD, 40.0, 40.0);
    fill_rect(dl, tile, c.accent_nane_zemin, R_ROW);
    draw_embedded_svg(dl, PHONE_SVG, tile.x + 9.0, tile.y + 9.0, 22.0, c.accent_nane_acik);
    let tx = tile.x + tile.w + 12.0;
    draw_text_centered(dl, painter, "Uzaktan yönetme", tx, tile.y - 1.0, 24.0, FONT_SESSION_TITLE, FontFamily::Ui, Weight::Bold, c.text_baslik, TextAlign::Left, None);
    draw_text_centered(dl, painter, "Oturumlarını telefonundan yönet", tx, tile.y + 22.0, 18.0, FONT_SMALL, FontFamily::Ui, Weight::Regular, c.text_soluk, TextAlign::Left, None);
    let close_im = im(HitTarget::RemoteClose);
    let close = draw_interactive_surface(dl, theme, pl.close_btn, R_BADGE, c.bg_chip_aktif, c.hover_yuzey, c.press_yuzey, c.hover_border, close_im, 0.0, false);
    draw_text_centered(dl, painter, "Esc", close.x + close.w * 0.5, close.y, close.h, FONT_SMALL, FontFamily::Ui, Weight::Regular, lerp_rgba(c.text_soluk, c.text_baslik, close_im.hover), TextAlign::Center, None);

    // Switch row
    let enabled = !matches!(data.stage, RemoteStage::Off);
    fill_rect(dl, pl.toggle_row, c.bg_blok, R_ROW);
    draw_text_centered(dl, painter, "Telefondan yönetim", pl.toggle_row.x + 14.0, pl.toggle_row.y, pl.toggle_row.h, FONT_BODY, FontFamily::Ui, Weight::Regular, c.text_govde, TextAlign::Left, None);
    let t_im = im(HitTarget::SettingsRemoteToggle);
    let t = draw_interactive_surface(
        dl, theme, pl.toggle, R_SMALL_BTN,
        if enabled { c.accent_nane_zemin } else { c.bg_kuyu },
        if enabled { c.accent_nane_zemin_arti } else { c.hover_yuzey },
        c.press_yuzey,
        if enabled { c.accent_nane } else { c.hover_border },
        t_im, 0.0, false,
    );
    draw_text_centered(
        dl, painter, if enabled { "Açık" } else { "Kapalı" },
        t.x + t.w * 0.5, t.y, t.h, FONT_SMALL, FontFamily::Ui,
        if enabled { Weight::Bold } else { Weight::Regular },
        if enabled { c.accent_nane_acik } else { lerp_rgba(c.text_soluk, c.text_baslik, t_im.hover) },
        TextAlign::Center, None,
    );

    // Download chip beside `Esc`
    let g_im = im(HitTarget::RemoteGetApp);
    let g = draw_interactive_surface(dl, theme, pl.get_app, R_BADGE, if data.app_qr { c.accent_nane_zemin } else { c.bg_chip_aktif }, c.hover_yuzey, c.press_yuzey, c.hover_border, g_im, 0.0, false);
    draw_text_centered(dl, painter, if data.app_qr { "Geri" } else { "Uygulamayı indir" }, g.x + g.w * 0.5, g.y, g.h, FONT_SMALL, FontFamily::Ui, Weight::Regular, lerp_rgba(c.text_soluk, c.text_baslik, g_im.hover), TextAlign::Center, None);

    // Stage card
    let s = pl.stage;
    fill_rect(dl, s, c.bg_blok, R_ROW);
    let ix = s.x + 16.0;
    let iw = s.w - 32.0;
    let mut y = s.y + 16.0;
    if data.app_qr {
        draw_app_qr(dl, painter, theme, s);
    } else {
    match &data.stage {
        RemoteStage::Off => {
            let cx = s.x + s.w * 0.5;
            fill_circle(dl, cx, y + 26.0, 52.0, c.bg_kuyu);
            draw_embedded_svg(dl, PHONE_SVG, cx - 14.0, y + 12.0, 28.0, c.text_en_soluk);
            y += 70.0;
            centered(dl, painter, "Kapalı", s, y, 22.0, FONT_SESSION_TITLE, Weight::Bold, c.text_govde);
            y += 28.0;
            para(dl, painter, "Açınca bu bilgisayar bir telefonla eşleşebilir. Kapalıyken hiçbir şey çalışmaz, bellek tutulmaz, ağa bağlanılmaz.", ix, iw, y, c.text_soluk, true);
        }
        RemoteStage::Ready => {
            draw_text_centered(dl, painter, "Henüz eşleşmiş telefon yok", ix, y, 22.0, FONT_BODY, FontFamily::Ui, Weight::Bold, c.text_baslik, TextAlign::Left, None);
            y += 34.0;
            for (n, text) in [
                (1, "Telefona Miny uygulamasını kur ve aç"),
                (2, "Aşağıdaki düğmeyle bir kod üret"),
                (3, "Kodu telefona yaz, burada onayla"),
            ] {
                fill_circle(dl, ix + 11.0, y + 11.0, 22.0, c.accent_nane_zemin);
                draw_text_centered(dl, painter, &n.to_string(), ix + 11.0, y, 22.0, FONT_SMALL, FontFamily::Ui, Weight::Bold, c.accent_nane_acik, TextAlign::Center, None);
                draw_text_centered(dl, painter, text, ix + 32.0, y, 22.0, FONT_BODY, FontFamily::Ui, Weight::Regular, c.text_govde, TextAlign::Left, Some(iw - 32.0));
                y += 32.0;
            }
        }
        RemoteStage::Code(code) => {
            draw_text_centered(dl, painter, "Telefondaki Miny uygulamasına bu kodu yaz", ix, y, 20.0, FONT_SMALL, FontFamily::Ui, Weight::Regular, c.text_soluk, TextAlign::Left, None);
            y += 28.0;
            let boxr = Rect::new(ix, y, iw, 84.0);
            fill_rect(dl, boxr, c.bg_kuyu, R_ROW);
            let (a, b) = code_lines(code);
            for (i, line) in [a, b].iter().enumerate() {
                draw_text_centered(dl, painter, line, boxr.x + boxr.w * 0.5, boxr.y + 8.0 + i as f32 * 33.0, 32.0, 22.0, FontFamily::Mono, Weight::Bold, c.accent_nane_acik, TextAlign::Center, Some(boxr.w - 16.0));
            }
            y += 84.0 + 10.0;
            para(dl, painter, "2 dakika geçerli · 5 yanlış denemede kod yanar", ix, iw, y, c.text_en_soluk, false);
        }
        RemoteStage::Approval(name) => {
            let cx = s.x + s.w * 0.5;
            fill_circle(dl, cx, y + 26.0, 52.0, c.warn_kehribar_zemin);
            draw_icon(dl, "alert", cx - 12.0, y + 14.0, 24.0, Some(c.warn_kehribar));
            y += 70.0;
            centered(dl, painter, "Telefon onay bekliyor", s, y, 22.0, FONT_SESSION_TITLE, Weight::Bold, c.text_baslik);
            y += 28.0;
            para(dl, painter, &format!("\"{name}\" eşleşmek istiyor. Ekrandaki pencereden onayla ya da reddet."), ix, iw, y, c.text_soluk, true);
        }
        RemoteStage::Paired { name, online } => {
            let tile = Rect::new(ix, y, 44.0, 44.0);
            fill_rect(dl, tile, c.bg_kuyu, R_ROW);
            draw_embedded_svg(dl, PHONE_SVG, tile.x + 11.0, tile.y + 11.0, 22.0, if *online { c.accent_nane_acik } else { c.text_en_soluk });
            draw_text_centered(dl, painter, name, tile.x + 56.0, tile.y, 24.0, FONT_SESSION_TITLE, FontFamily::Ui, Weight::Bold, c.text_baslik, TextAlign::Left, Some(iw - 56.0));
            fill_circle(dl, tile.x + 56.0 + 4.0, tile.y + 34.0, 8.0, if *online { c.accent_nane } else { c.text_en_soluk });
            draw_text_centered(dl, painter, &data.status, tile.x + 56.0 + 14.0, tile.y + 24.0, 20.0, FONT_SMALL, FontFamily::Ui, Weight::Regular, c.text_soluk, TextAlign::Left, Some(iw - 70.0));
            y += 44.0 + 18.0;
            for line in ["Oturumları ve konuşmaları görür", "Mesaj gönderir, izin isteklerini yanıtlar", "Bitti ve onay bildirimleri alır"] {
                draw_embedded_svg(dl, crate::icons::CHECK_SVG, ix, y + 3.0, 14.0, c.accent_nane);
                draw_text_centered(dl, painter, line, ix + 24.0, y, 20.0, FONT_SMALL, FontFamily::Ui, Weight::Regular, c.text_govde, TextAlign::Left, Some(iw - 24.0));
                y += 24.0;
            }
        }
        RemoteStage::Problem(text) => {
            let cx = s.x + s.w * 0.5;
            fill_circle(dl, cx, y + 26.0, 52.0, c.err_gul_zemin);
            draw_icon(dl, "alert", cx - 12.0, y + 14.0, 24.0, Some(c.err_gul));
            y += 70.0;
            centered(dl, painter, "Bir sorun var", s, y, 22.0, FONT_SESSION_TITLE, Weight::Bold, c.text_baslik);
            y += 28.0;
            para(dl, painter, text, ix, iw, y, c.text_soluk, true);
        }
    }
    }

    // Main button (pairing / cancel / remove)
    if has_action(data) {
        let destructive = matches!(data.stage, RemoteStage::Paired { .. });
        let primary = matches!(data.stage, RemoteStage::Ready);
        let a_im = im(HitTarget::SettingsRemoteAction);
        let (bg, hv, bd, fg) = if destructive {
            (c.err_gul_zemin, c.err_gul_iz, c.err_gul, c.err_gul)
        } else if primary {
            (c.accent_nane_zemin, c.accent_nane_zemin_arti, c.accent_nane, c.accent_nane_acik)
        } else {
            (c.bg_kuyu, c.hover_yuzey, c.hover_border, c.text_govde)
        };
        let a = draw_interactive_surface(dl, theme, pl.action, R_MED_BTN, bg, hv, lerp_rgba(bg, c.press_yuzey, 0.35), bd, a_im, 1.0, false);
        let label = match &data.stage {
            RemoteStage::Ready => "Telefonu eşleştir",
            RemoteStage::Code(_) => "İptal",
            RemoteStage::Paired { .. } => "Telefonu kaldır",
            _ => data.action.as_str(),
        };
        draw_text_centered(dl, painter, label, a.x + a.w * 0.5, a.y, a.h, FONT_BODY, FontFamily::Ui, Weight::Bold, fg, TextAlign::Center, None);
    }

    // Footer: how it connects + what is protected
    let f = pl.footer;
    draw_icon(dl, "info", f.x, f.y + 2.0, 14.0, Some(c.text_en_soluk));
    let mut fy = f.y;
    if !data.link_note.is_empty() {
        draw_text_centered(dl, painter, &data.link_note, f.x + 22.0, fy, 18.0, FONT_SMALL, FontFamily::Ui, Weight::Regular, c.text_soluk, TextAlign::Left, Some(f.w - 22.0));
        fy += 19.0;
    }
    draw_text_centered(dl, painter, "Uçtan uca şifreli · Phoneix ve Tailscale ile uzaktan", f.x + 22.0, fy, 18.0, FONT_SMALL, FontFamily::Ui, Weight::Regular, c.text_en_soluk, TextAlign::Left, Some(f.w - 22.0));
}

#[allow(clippy::too_many_arguments)]
fn centered(dl: &mut DisplayList, painter: &mut CpuPainter, text: &str, area: Rect, y: f32, h: f32, size: f32, weight: Weight, color: ade_core::Rgba) {
    draw_text_centered(dl, painter, text, area.x + area.w * 0.5, y, h, size, FontFamily::Ui, weight, color, TextAlign::Center, Some(area.w - 32.0));
}

#[allow(clippy::too_many_arguments)]
fn para(dl: &mut DisplayList, painter: &mut CpuPainter, text: &str, x: f32, w: f32, mut y: f32, color: ade_core::Rgba, center: bool) {
    for line in wrap_text(painter, text, w, FONT_SMALL, FontFamily::Ui, Weight::Regular).into_iter().take(4) {
        let (px, align) = if center { (x + w * 0.5, TextAlign::Center) } else { (x, TextAlign::Left) };
        draw_text_centered(dl, painter, &line, px, y, 19.0, FONT_SMALL, FontFamily::Ui, Weight::Regular, color, align, None);
        y += 19.0;
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_download_qr_encodes_the_release_url_and_fits_the_box() {
        let (n, cells) = qr_modules(APP_DOWNLOAD_URL).expect("qr");
        assert_eq!(cells.len(), n * n);
        // The three finder patterns have dark corners.
        assert!(cells[0] && cells[n - 1] && cells[(n - 1) * n]);
        // 4 px per module, 2 modules of quiet space on every side, inside the 176 px box.
        assert!(n + 4 <= 44, "QR of {n} modules would need modules under 4 px");
        assert!(APP_DOWNLOAD_URL.ends_with("/releases/latest/download/Miny-Mobile.apk"));
    }
}
