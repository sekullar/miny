use ade_core::{CpuPainter, FontFamily, Rect, Weight};

use crate::layout::TextMeasure;
use crate::sample::{Provider, QuotaBarData, QuotaProviderData};
use crate::state::QuotaProviderState;
use crate::theme::FONT_SMALL;

use super::{QUOTA_NARROW_STRIP_THRESHOLD, QUOTA_PROVIDER_GAP};

/// Progressive hiding tiers for the 3-capsule quota strip as window width narrows:
/// 1. `Full` (>= 1140 px strip): icon + name + subgroup + primary/secondary % + reset/note + agy chip.
/// 2. `TightText` (944..1140 px): compacts verbose notes (`"son güncelleme "` -> time only) & chip labels.
/// 3. `Narrow` (740..944 px, window < 1280 px): hides last-updated / reset timestamps first.
/// 4. `Compact` (560..740 px): hides provider names & subgroup (icon + % + secondary % + micro-bars).
/// 5. `Minimal` (< 560 px): icon + primary % + micro-bars only (hides secondary window text & chip).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum QuotaDensity {
    Full,
    TightText,
    Narrow,
    Compact,
    Minimal,
}

impl QuotaDensity {
    pub(super) fn label_col_width(self) -> f32 {
        match self {
            QuotaDensity::Full | QuotaDensity::TightText | QuotaDensity::Narrow => 60.0,
            QuotaDensity::Compact | QuotaDensity::Minimal => 28.0,
        }
    }

    pub(super) fn show_reset(self) -> bool {
        matches!(self, QuotaDensity::Full | QuotaDensity::TightText)
    }

    pub(super) fn show_provider_name(self) -> bool {
        matches!(
            self,
            QuotaDensity::Full | QuotaDensity::TightText | QuotaDensity::Narrow
        )
    }

    pub(super) fn show_chip(self) -> bool {
        matches!(
            self,
            QuotaDensity::Full | QuotaDensity::TightText | QuotaDensity::Narrow
        )
    }

    pub(super) fn show_sub_group(self) -> bool {
        matches!(self, QuotaDensity::Full)
    }
}

pub(super) fn format_bar_label(label: &str, density: QuotaDensity) -> String {
    match density {
        QuotaDensity::Full | QuotaDensity::TightText | QuotaDensity::Narrow => label.to_string(),
        QuotaDensity::Compact | QuotaDensity::Minimal => short_window_tag(label).to_string(),
    }
}

pub(super) fn short_window_tag(label: &str) -> &'static str {
    if label.starts_with('5') {
        "5s"
    } else if label.starts_with("Hafta") || label.starts_with("hafta") {
        "Hft"
    } else if label.starts_with("30") {
        "30g"
    } else {
        "Ay"
    }
}

pub(super) fn format_reset_text(bar: &QuotaBarData, density: QuotaDensity) -> String {
    match bar.remaining_pct {
        None => {
            if !bar.reset_text.is_empty() {
                bar.reset_text.clone()
            } else {
                match density {
                    QuotaDensity::Full | QuotaDensity::TightText => "bilinmiyor".to_string(),
                    QuotaDensity::Narrow | QuotaDensity::Compact => "yok".to_string(),
                    QuotaDensity::Minimal => String::new(),
                }
            }
        }
        Some(0) => {
            if bar.reset_text.is_empty() {
                return String::new();
            }
            let short = bar.reset_text.replace(" sonra", "");
            match density {
                QuotaDensity::Full => {
                    if bar.reset_text.ends_with("sonra") {
                        format!("· {} yenilenir", bar.reset_text)
                    } else {
                        format!("· {short} sonra yenilenir")
                    }
                }
                QuotaDensity::TightText => format!("· {short} yenilenir"),
                QuotaDensity::Narrow => format!("· {short}"),
                QuotaDensity::Compact | QuotaDensity::Minimal => String::new(),
            }
        }
        Some(_) => match density {
            QuotaDensity::Full => bar.reset_text.replace(" sonra", ""),
            QuotaDensity::TightText => bar.reset_text.replace(" sonra", ""),
            _ => String::new(),
        },
    }
}

pub(super) fn format_codex_note(p: &QuotaProviderData, density: QuotaDensity) -> Option<String> {
    let note = p.note.as_ref()?;
    match density {
        QuotaDensity::Full => Some(
            note.replace("eski · son güncelleme ", "eski · ")
                .replace("son güncelleme ", ""),
        ),
        QuotaDensity::TightText => Some(
            note.replace("eski · son güncelleme ", "eski · ")
                .replace("son güncelleme ", ""),
        ),
        QuotaDensity::Narrow => p.note_stale.then(|| "eski".to_string()),
        QuotaDensity::Compact | QuotaDensity::Minimal => None,
    }
}

pub(super) fn format_chip_label(label: &str, density: QuotaDensity) -> String {
    match density {
        QuotaDensity::Full => label.replace("Claude ve GPT", "Claude/GPT"),
        QuotaDensity::TightText => label
            .replace("Claude ve GPT", "C/GPT")
            .replace("Gemini", "Gem"),
        QuotaDensity::Narrow | QuotaDensity::Compact | QuotaDensity::Minimal => String::new(),
    }
}

pub(super) fn empty_hint_for(provider: Provider, density: QuotaDensity) -> &'static str {
    match density {
        QuotaDensity::Full | QuotaDensity::TightText => match provider {
            Provider::Claude => "ilk mesajdan sonra güncellenir",
            Provider::Codex => "Codex oturumu bulunamadı",
            Provider::Agy => "yenile (Ctrl+R)",
        },
        QuotaDensity::Narrow => match provider {
            Provider::Claude => "veri yok",
            Provider::Codex => "oturum yok",
            Provider::Agy => "yenile (Ctrl+R)",
        },
        QuotaDensity::Compact => match provider {
            Provider::Claude => "veri yok",
            Provider::Codex => "oturum yok",
            Provider::Agy => "Ctrl+R",
        },
        QuotaDensity::Minimal => "–",
    }
}

pub(super) fn density_for_strip_width(strip_width: f32, provider_count: usize) -> QuotaDensity {
    let n = provider_count.max(1) as f32;
    let cell_w = (strip_width - QUOTA_PROVIDER_GAP * (n - 1.0)).max(0.0) / n;
    if strip_width < QUOTA_NARROW_STRIP_THRESHOLD {
        if cell_w >= 215.0 {
            QuotaDensity::Narrow
        } else if cell_w >= 165.0 {
            QuotaDensity::Compact
        } else {
            QuotaDensity::Minimal
        }
    } else if cell_w >= 370.0 {
        QuotaDensity::Full
    } else if cell_w >= 305.0 {
        QuotaDensity::TightText
    } else if cell_w >= 215.0 {
        QuotaDensity::Narrow
    } else if cell_w >= 165.0 {
        QuotaDensity::Compact
    } else {
        QuotaDensity::Minimal
    }
}

/// Choose the richest [`QuotaDensity`] that fits cleanly inside `strip_width`.
pub fn select_quota_density(
    _painter: &mut CpuPainter,
    strip_width: f32,
    providers: &[QuotaProviderData],
) -> QuotaDensity {
    density_for_strip_width(strip_width, providers.len())
}

pub(super) fn select_quota_density_states(
    strip_width: f32,
    states: &[QuotaProviderState],
) -> QuotaDensity {
    density_for_strip_width(strip_width, states.len())
}

/// Minimum comfortable width needed for `providers` at `density`.
pub fn measure_quota_strip_width(
    _painter: &mut CpuPainter,
    providers: &[QuotaProviderData],
    density: QuotaDensity,
) -> f32 {
    let count = providers.len().max(1) as f32;
    let min_cell = match density {
        QuotaDensity::Full => 370.0,
        QuotaDensity::TightText => 305.0,
        QuotaDensity::Narrow => 240.0,
        QuotaDensity::Compact => 175.0,
        QuotaDensity::Minimal => 110.0,
    };
    count * min_cell + (count - 1.0) * QUOTA_PROVIDER_GAP
}

/// Compute equal-column capsule rectangles for each provider in `rect`.
pub(super) fn capsule_rects(rect: Rect, count: usize) -> Vec<Rect> {
    if count == 0 {
        return Vec::new();
    }
    let gap = QUOTA_PROVIDER_GAP;
    let total_gap = gap * ((count - 1) as f32);
    let cell_w = ((rect.w - total_gap).max(0.0)) / (count as f32);
    (0..count)
        .map(|i| Rect::new(rect.x + (i as f32) * (cell_w + gap), rect.y, cell_w, rect.h))
        .collect()
}

/// Compute hit rectangles for each provider capsule in the live quota strip.
pub(crate) fn compute_quota_provider_rects<M: TextMeasure>(
    _measurer: &mut M,
    rect: Rect,
    states: &[QuotaProviderState],
) -> Vec<Rect> {
    capsule_rects(rect, states.len())
}

/// Compute hit rectangles for visible secondary-group chips (e.g. agy `"Claude/GPT %50 ▾"`)
/// matching the exact coordinates drawn by `draw_quota_capsule`.
pub(crate) fn compute_quota_chip_rects<M: TextMeasure>(
    measurer: &mut M,
    rect: Rect,
    states: &[QuotaProviderState],
) -> Vec<(usize, Rect)> {
    let density = select_quota_density_states(rect.w, states);
    if !density.show_chip() {
        return Vec::new();
    }
    let cells = capsule_rects(rect, states.len());
    let mut chips = Vec::new();
    for (idx, (state, cell)) in states.iter().zip(cells.iter()).enumerate() {
        if let QuotaProviderState::Data(p) = state
            && p.info_text.is_none()
            && let Some(chip) = &p.chip
        {
            let chevron_only = chip.label.is_empty() && chip.pct_text.is_empty();
            let chip_w = if chevron_only {
                22.0
            } else {
                let label = format_chip_label(&chip.label, density);
                let chip_txt = if label.is_empty() {
                    chip.pct_text.clone()
                } else {
                    format!("{label} {}", chip.pct_text)
                };
                let txt_w =
                    measurer.text_width(&chip_txt, FONT_SMALL, FontFamily::Ui, Weight::Regular);
                (7.0 + txt_w + 5.0 + 9.0 + 6.0).min((cell.w * 0.42).max(48.0))
            };
            let chip_h = 20.0;
            let chip_x = cell.x + cell.w - 14.0 - chip_w;
            let chip_y = cell.y + 8.0;
            chips.push((idx, Rect::new(chip_x, chip_y, chip_w, chip_h)));
        }
    }
    chips
}
