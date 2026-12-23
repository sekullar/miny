//! Pure conversion bridge from `ade-usage` intermediate types to `ade-ui` state types
//! and strictly allowlisted `ade-state` quota cache persistence.

use ade_state::{
    PersistedAgyGroup, PersistedAgyGroupKind, PersistedAgyPlan, PersistedAgyQuota,
    PersistedClaudeQuota, PersistedQuotaCache, PersistedQuotaWindow,
};
use ade_ui::{
    AgyPopoverGroup, QuotaProviderState,
    sample::{Provider, QuotaBarData, QuotaChipData, QuotaProviderData},
};
use ade_usage::{
    AGY_STALE_SECS, AgyGroupKind, AgyGroupQuota, AgyPlanKind, AgyQuotaSnapshot, CLAUDE_STALE_SECS,
    CODEX_STALE_SECS, ClaudeQuotaSummary, CodexSnapshot, QuotaWindow, UsageSnapshot,
    format_age_short_tr, format_reset_countdown_tr, format_updated_note_tr,
};

/// Convert an `ade-usage::UsageSnapshot` into the 3-provider `UiState::quota` strip.
/// Never fabricates missing data: missing providers or empty windows render as calm `Unknown`.
#[cfg(test)]
pub fn usage_to_ui_quota(
    usage: &UsageSnapshot,
    now_epoch: i64,
    tz_offset_secs: i64,
) -> Vec<QuotaProviderState> {
    usage_to_ui_quota_with_options(usage, now_epoch, tz_offset_secs, false, false, false, None)
}

/// Convert an `ade-usage::UsageSnapshot` into the 3-provider `UiState::quota` strip,
/// reflecting popover state, cached/stale flags, and optional concise error reasons.
#[cfg(test)]
#[allow(clippy::too_many_arguments)]
pub fn usage_to_ui_quota_with_options(
    usage: &UsageSnapshot,
    now_epoch: i64,
    tz_offset_secs: i64,
    agy_popover_open: bool,
    claude_from_cache: bool,
    agy_from_cache: bool,
    agy_error_hint: Option<&str>,
) -> Vec<QuotaProviderState> {
    usage_to_ui_quota_full(
        usage,
        now_epoch,
        tz_offset_secs,
        agy_popover_open,
        false,
        false,
        claude_from_cache,
        agy_from_cache,
        None,
        agy_error_hint,
    )
}

#[allow(clippy::too_many_arguments)]
pub fn usage_to_ui_quota_full(
    usage: &UsageSnapshot,
    now_epoch: i64,
    tz_offset_secs: i64,
    agy_popover_open: bool,
    claude_popover_open: bool,
    codex_popover_open: bool,
    claude_from_cache: bool,
    agy_from_cache: bool,
    claude_error_hint: Option<&str>,
    agy_error_hint: Option<&str>,
) -> Vec<QuotaProviderState> {
    vec![
        claude_to_ui(
            usage.claude_quota.as_ref(),
            now_epoch,
            claude_popover_open,
            claude_from_cache,
            claude_error_hint,
        ),
        codex_to_ui(usage.codex.as_ref(), now_epoch, tz_offset_secs, codex_popover_open),
        agy_to_ui(
            usage.agy.as_ref(),
            now_epoch,
            agy_popover_open,
            agy_from_cache,
            agy_error_hint,
        ),
    ]
}

/// Build the live Claude dual-window popover panel data (5-hour + weekly windows with reset countdowns).
pub fn usage_to_claude_popover(
    summary: Option<&ClaudeQuotaSummary>,
    now_epoch: i64,
    from_cache: bool,
) -> Option<Vec<AgyPopoverGroup>> {
    let s = summary?;
    if s.five_hour.is_none() && s.seven_day.is_none() {
        return None;
    }
    let stale = from_cache || s.is_stale(now_epoch, CLAUDE_STALE_SECS);
    let hint = if stale {
        match s.updated_at_epoch {
            Some(ts) => format!("eski · {}", format_age_short_tr(ts, now_epoch)),
            None => "eski".to_owned(),
        }
    } else {
        "5 saatlik ve haftalık limit".to_owned()
    };
    let bars = vec![
        bar_from_window("5 saatlik", s.five_hour.as_ref(), now_epoch, stale),
        bar_from_window("Haftalık", s.seven_day.as_ref(), now_epoch, stale),
    ];
    Some(vec![AgyPopoverGroup {
        name: "Claude".to_owned(),
        hint,
        active: true,
        bars,
    }])
}

/// Build the live agy multi-group popover panel data (primary + secondary groups, each with
/// 5-hour + weekly remaining % and reset countdown) when `agy` has at least two numeric groups.
pub fn usage_to_agy_popover(
    snap: Option<&AgyQuotaSnapshot>,
    now_epoch: i64,
) -> Option<Vec<AgyPopoverGroup>> {
    let a = snap?;
    if !matches!(a.plan, AgyPlanKind::ProOrUltra | AgyPlanKind::FreeOrPlus) {
        return None;
    }
    let primary = a.primary_group()?;
    let stale = a.is_stale(now_epoch, AGY_STALE_SECS);
    let mut groups = Vec::with_capacity(a.groups.len());

    let primary_bars = agy_group_bars(primary, &a.plan, now_epoch, stale);
    if !primary_bars.is_empty() {
        groups.push(AgyPopoverGroup {
            name: primary.display_name.clone(),
            hint: "şu an kullanılan".to_owned(),
            active: true,
            bars: primary_bars,
        });
    }

    for g in &a.groups {
        if g.kind == primary.kind {
            continue;
        }
        let bars = agy_group_bars(g, &a.plan, now_epoch, stale);
        if !bars.is_empty() {
            groups.push(AgyPopoverGroup {
                name: g.display_name.clone(),
                hint: format!("{} modelleri", g.display_name),
                active: false,
                bars,
            });
        }
    }

    (groups.len() >= 2).then_some(groups)
}

/// Extract strictly allowlisted numeric/enum quota snapshots for `state.json` persistence.
pub fn usage_to_persisted_quota_cache(usage: &UsageSnapshot) -> Option<PersistedQuotaCache> {
    let claude = usage.claude_quota.as_ref().and_then(|c| {
        let fh = c.five_hour.as_ref().and_then(window_to_persisted);
        let sd = c.seven_day.as_ref().and_then(window_to_persisted);
        if fh.is_none() && sd.is_none() {
            return None;
        }
        Some(PersistedClaudeQuota {
            five_hour: fh,
            seven_day: sd,
            updated_at_epoch: c.updated_at_epoch,
        })
    });

    let agy = usage.agy.as_ref().and_then(|a| {
        let plan = match &a.plan {
            AgyPlanKind::ProOrUltra => PersistedAgyPlan::ProOrUltra,
            AgyPlanKind::FreeOrPlus => PersistedAgyPlan::FreeOrPlus,
            AgyPlanKind::WorkspaceOrPayg { info_text } => {
                if info_text.contains("PAYG") {
                    PersistedAgyPlan::WorkspacePayg
                } else if info_text.contains("Teams") {
                    PersistedAgyPlan::WorkspaceTeams
                } else {
                    PersistedAgyPlan::WorkspaceOther
                }
            }
            AgyPlanKind::Unknown => PersistedAgyPlan::Unknown,
        };
        let groups: Vec<PersistedAgyGroup> = a
            .groups
            .iter()
            .take(4)
            .filter_map(|g| {
                let fh = g.five_hour.as_ref().and_then(window_to_persisted);
                let wk = g.weekly.as_ref().and_then(window_to_persisted);
                if fh.is_none() && wk.is_none() {
                    return None;
                }
                let kind = match g.kind {
                    AgyGroupKind::Gemini => PersistedAgyGroupKind::Gemini,
                    AgyGroupKind::ClaudeAndGpt => PersistedAgyGroupKind::ClaudeAndGpt,
                    AgyGroupKind::Other(_) => PersistedAgyGroupKind::Other,
                };
                Some(PersistedAgyGroup {
                    kind,
                    five_hour: fh,
                    weekly: wk,
                })
            })
            .collect();
        if plan == PersistedAgyPlan::Unknown && groups.is_empty() {
            return None;
        }
        Some(PersistedAgyQuota {
            plan,
            groups,
            updated_at_epoch: a.updated_at_epoch,
        })
    });

    let cache = PersistedQuotaCache { claude, agy };
    (!cache.is_empty()).then_some(cache)
}

/// Restore numeric-only cached Claude and agy snapshots from `state.json` at startup.
pub fn persisted_quota_cache_to_usage(
    cache: &PersistedQuotaCache,
) -> (Option<ClaudeQuotaSummary>, Option<AgyQuotaSnapshot>) {
    let claude = cache.claude.as_ref().map(|c| ClaudeQuotaSummary {
        five_hour: c.five_hour.map(persisted_to_window),
        seven_day: c.seven_day.map(persisted_to_window),
        updated_at_epoch: c.updated_at_epoch,
    });

    let agy = cache.agy.as_ref().map(|a| {
        let plan = match a.plan {
            PersistedAgyPlan::ProOrUltra => AgyPlanKind::ProOrUltra,
            PersistedAgyPlan::FreeOrPlus => AgyPlanKind::FreeOrPlus,
            PersistedAgyPlan::WorkspaceTeams => AgyPlanKind::WorkspaceOrPayg {
                info_text: "Teams kotası · kalan miktar paylaşılmıyor".to_owned(),
            },
            PersistedAgyPlan::WorkspacePayg => AgyPlanKind::WorkspaceOrPayg {
                info_text: "Workspace / PAYG · kullanım başına".to_owned(),
            },
            PersistedAgyPlan::WorkspaceOther => AgyPlanKind::WorkspaceOrPayg {
                info_text: "Sayaç paylaşılmıyor".to_owned(),
            },
            PersistedAgyPlan::Unknown => AgyPlanKind::Unknown,
        };
        let groups = a
            .groups
            .iter()
            .map(|g| {
                let (kind, display_name) = match g.kind {
                    PersistedAgyGroupKind::Gemini => (AgyGroupKind::Gemini, "Gemini".to_owned()),
                    PersistedAgyGroupKind::ClaudeAndGpt => {
                        (AgyGroupKind::ClaudeAndGpt, "Claude ve GPT".to_owned())
                    }
                    PersistedAgyGroupKind::Other => {
                        (AgyGroupKind::Other("Diğer".to_owned()), "Diğer".to_owned())
                    }
                };
                AgyGroupQuota {
                    kind,
                    display_name,
                    five_hour: g.five_hour.map(persisted_to_window),
                    weekly: g.weekly.map(persisted_to_window),
                }
            })
            .collect();
        AgyQuotaSnapshot {
            plan,
            groups,
            updated_at_epoch: a.updated_at_epoch,
            context_remaining_pct: None,
            session_status_known: false,
        }
    });

    (claude, agy)
}

/// Map full static `AgyFetchError::user_hint_tr()` text to a concise strip label.
pub fn concise_agy_error_label(full_hint: &'static str) -> &'static str {
    if full_hint.contains("kotası doldu") {
        "kota doldu"
    } else if full_hint.contains("bulunamadı") {
        "agy bulunamadı"
    } else if full_hint.contains("zaman aşımı") {
        "zaman aşımı"
    } else if full_hint.contains("oturumu açılmamış") {
        "oturum açılmamış"
    } else if full_hint.contains("verisi yok") {
        "veri yok"
    } else {
        "kota okunamadı"
    }
}

fn window_to_persisted(w: &QuotaWindow) -> Option<PersistedQuotaWindow> {
    Some(PersistedQuotaWindow {
        remaining_pct: w.remaining_pct?.min(100),
        resets_at_epoch: w.resets_at_epoch,
        window_minutes: w.window_minutes,
    })
}

fn persisted_to_window(p: PersistedQuotaWindow) -> QuotaWindow {
    let rem = p.remaining_pct.min(100);
    QuotaWindow {
        used_pct_tenths: Some(u16::from(100u8.saturating_sub(rem)) * 10),
        remaining_pct: Some(rem),
        resets_at_epoch: p.resets_at_epoch,
        window_minutes: p.window_minutes,
    }
}

fn bar_from_window(
    label: &str,
    window: Option<&QuotaWindow>,
    now_epoch: i64,
    stale: bool,
) -> QuotaBarData {
    match window {
        Some(w) => {
            if w.is_expired(now_epoch) {
                // Window reset time has already passed: never show stale percentage as current!
                return QuotaBarData {
                    label: label.to_owned(),
                    remaining_pct: None,
                    reset_text: "sıfırlandı".to_owned(),
                    stale: true,
                };
            }
            let reset_text = w
                .resets_at_epoch
                .map(|ts| format_reset_countdown_tr(ts, now_epoch))
                .unwrap_or_default();
            QuotaBarData {
                label: label.to_owned(),
                remaining_pct: w.effective_remaining_pct(now_epoch),
                reset_text,
                stale,
            }
        }
        None => QuotaBarData {
            label: label.to_owned(),
            remaining_pct: None,
            reset_text: String::new(),
            stale,
        },
    }
}

fn claude_to_ui(
    summary: Option<&ClaudeQuotaSummary>,
    now_epoch: i64,
    popover_open: bool,
    from_cache: bool,
    error_hint: Option<&str>,
) -> QuotaProviderState {
    let Some(s) = summary else {
        if let Some(reason) = error_hint {
            return QuotaProviderState::error(Provider::Claude, reason);
        }
        return QuotaProviderState::unknown(Provider::Claude);
    };
    if s.five_hour.is_none() && s.seven_day.is_none() {
        if let Some(reason) = error_hint {
            return QuotaProviderState::error(Provider::Claude, reason);
        }
        return QuotaProviderState::unknown(Provider::Claude);
    }
    let stale = from_cache || s.is_stale(now_epoch, CLAUDE_STALE_SECS);
    let bars = vec![
        bar_from_window("5 saatlik", s.five_hour.as_ref(), now_epoch, stale),
        bar_from_window("Haftalık", s.seven_day.as_ref(), now_epoch, stale),
    ];
    let note = if stale {
        Some(match s.updated_at_epoch {
            Some(ts) => format!("eski · {}", format_age_short_tr(ts, now_epoch)),
            None => "eski".to_owned(),
        })
    } else {
        None
    };
    QuotaProviderState::Data(QuotaProviderData {
        tag: None,
        provider: Provider::Claude,
        sub_group: None,
        bars,
        note,
        note_stale: stale,
        info_text: None,
        chip: Some(QuotaChipData {
            label: String::new(),
            pct_text: String::new(),
            open: popover_open,
        }),
    })
}

fn codex_window_label(window_minutes: Option<u32>) -> &'static str {
    match window_minutes {
        Some(m) if m <= 360 => "5 saatlik",
        Some(m) if m <= 11_000 => "Haftalık",
        _ => "30 günlük",
    }
}

fn codex_to_ui(
    snap: Option<&CodexSnapshot>,
    now_epoch: i64,
    tz_offset_secs: i64,
    popover_open: bool,
) -> QuotaProviderState {
    let Some(c) = snap else {
        return QuotaProviderState::unknown(Provider::Codex);
    };
    let Some(primary) = c.primary_quota.as_ref() else {
        return QuotaProviderState::unknown(Provider::Codex);
    };
    let stale = c.is_stale(now_epoch, CODEX_STALE_SECS);
    let label = codex_window_label(primary.window_minutes);
    let note = c
        .updated_at_epoch
        .map(|ts| format_updated_note_tr(ts, now_epoch, tz_offset_secs, stale));
    QuotaProviderState::Data(QuotaProviderData {
        tag: None,
        provider: Provider::Codex,
        sub_group: None,
        bars: vec![bar_from_window(label, Some(primary), now_epoch, stale)],
        note,
        note_stale: stale,
        info_text: None,
        // A chevron opens the full popover (both windows) when there is more than one window.
        chip: c.secondary_quota.is_some().then(|| QuotaChipData {
            label: String::new(),
            pct_text: String::new(),
            open: popover_open,
        }),
    })
}

/// Codex popover: the 5-hour and weekly windows with reset countdowns (plus context room).
pub fn usage_to_codex_popover(
    snap: Option<&CodexSnapshot>,
    now_epoch: i64,
) -> Option<Vec<AgyPopoverGroup>> {
    let c = snap?;
    let primary = c.primary_quota.as_ref()?;
    c.secondary_quota.as_ref()?;
    let stale = c.is_stale(now_epoch, CODEX_STALE_SECS);
    let mut bars = vec![bar_from_window(
        codex_window_label(primary.window_minutes),
        Some(primary),
        now_epoch,
        stale,
    )];
    if let Some(sec) = c.secondary_quota.as_ref() {
        bars.push(bar_from_window(
            codex_window_label(sec.window_minutes),
            Some(sec),
            now_epoch,
            stale,
        ));
    }
    let hint = if stale {
        match c.updated_at_epoch {
            Some(ts) => format!("eski · {}", format_age_short_tr(ts, now_epoch)),
            None => "eski".to_owned(),
        }
    } else {
        "5 saatlik ve haftalık limit".to_owned()
    };
    Some(vec![AgyPopoverGroup {
        name: "Codex".to_owned(),
        hint,
        active: true,
        bars,
    }])
}

fn agy_group_bars(
    group: &AgyGroupQuota,
    plan: &AgyPlanKind,
    now_epoch: i64,
    stale: bool,
) -> Vec<QuotaBarData> {
    match plan {
        AgyPlanKind::FreeOrPlus => {
            vec![bar_from_window(
                "Haftalık",
                group.weekly.as_ref(),
                now_epoch,
                stale,
            )]
        }
        _ => {
            let mut bars = Vec::with_capacity(2);
            if group.five_hour.is_some() {
                bars.push(bar_from_window(
                    "5 saatlik",
                    group.five_hour.as_ref(),
                    now_epoch,
                    stale,
                ));
            }
            if group.weekly.is_some() {
                bars.push(bar_from_window(
                    "Haftalık",
                    group.weekly.as_ref(),
                    now_epoch,
                    stale,
                ));
            }
            bars
        }
    }
}

/// Pick the single most restrictive quota window across all agy model groups so the compact
/// bottom capsule stays calm and readable at a glance (full per-group breakdown lives in the
/// agy popover).
fn select_most_restrictive_agy_bar(
    snap: &AgyQuotaSnapshot,
    now_epoch: i64,
    stale: bool,
) -> Option<QuotaBarData> {
    let mut best: Option<(u8, u8, i64, QuotaBarData)> = None;

    for group in &snap.groups {
        let candidates: [(&str, u8, Option<&QuotaWindow>); 2] = match snap.plan {
            AgyPlanKind::FreeOrPlus => [
                ("Haftalık", 1, group.weekly.as_ref()),
                ("5 saatlik", 0, None),
            ],
            _ => [
                ("5 saatlik", 0, group.five_hour.as_ref()),
                ("Haftalık", 1, group.weekly.as_ref()),
            ],
        };

        for (label, window_tie_rank, window_opt) in candidates {
            let Some(window) = window_opt else {
                continue;
            };
            let bar = bar_from_window(label, Some(window), now_epoch, stale);
            // Lower remaining_pct wins (`Some(0)` is most restrictive; `None` / unknown sorts last).
            let pct_rank = bar.remaining_pct.unwrap_or(u8::MAX);
            // Tie-break: soonest reset first, then 5-hour window ahead of weekly.
            let reset_rank = window.resets_at_epoch.unwrap_or(i64::MAX);
            let candidate_key = (pct_rank, window_tie_rank, reset_rank);
            let replace = match &best {
                None => true,
                Some((bp, bw, br, _)) => candidate_key < (*bp, *bw, *br),
            };
            if replace {
                best = Some((pct_rank, window_tie_rank, reset_rank, bar));
            }
        }
    }

    best.map(|(_, _, _, bar)| bar)
}

fn agy_to_ui(
    snap: Option<&AgyQuotaSnapshot>,
    now_epoch: i64,
    popover_open: bool,
    from_cache: bool,
    error_hint: Option<&str>,
) -> QuotaProviderState {
    let Some(a) = snap else {
        if let Some(reason) = error_hint {
            return QuotaProviderState::error(Provider::Agy, reason);
        }
        return QuotaProviderState::unknown(Provider::Agy);
    };
    match &a.plan {
        AgyPlanKind::Unknown => {
            if let Some(reason) = error_hint {
                QuotaProviderState::error(Provider::Agy, reason)
            } else {
                QuotaProviderState::unknown(Provider::Agy)
            }
        }
        AgyPlanKind::WorkspaceOrPayg { info_text } => QuotaProviderState::Data(QuotaProviderData {
            tag: None,
            provider: Provider::Agy,
            sub_group: None,
            bars: Vec::new(),
            note: None,
            note_stale: from_cache,
            info_text: Some(info_text.clone()),
            chip: None,
        }),
        AgyPlanKind::ProOrUltra | AgyPlanKind::FreeOrPlus => {
            let stale = from_cache || a.is_stale(now_epoch, AGY_STALE_SECS);
            let Some(most_restrictive) = select_most_restrictive_agy_bar(a, now_epoch, stale)
            else {
                return QuotaProviderState::unknown(Provider::Agy);
            };
            // Minimal disclosure chevron only (full 2-group breakdown opens in `agy_popover`).
            let chip = (a.groups.len() >= 2).then_some(QuotaChipData {
                label: String::new(),
                pct_text: String::new(),
                open: popover_open,
            });
            let note = if stale {
                Some(match a.updated_at_epoch {
                    Some(ts) => format!("eski · {}", format_age_short_tr(ts, now_epoch)),
                    None => "eski".to_owned(),
                })
            } else {
                None
            };
            QuotaProviderState::Data(QuotaProviderData {
                tag: None,
                provider: Provider::Agy,
                sub_group: None,
                bars: vec![most_restrictive],
                note,
                note_stale: stale,
                info_text: None,
                chip,
            })
        }
    }
}

fn bars_equal(a: &[QuotaBarData], b: &[QuotaBarData]) -> bool {
    a.len() == b.len()
        && a.iter().zip(b.iter()).all(|(b1, b2)| {
            b1.label == b2.label
                && b1.remaining_pct == b2.remaining_pct
                && b1.reset_text == b2.reset_text
                && b1.stale == b2.stale
        })
}

/// Exact structural equality for rendered `QuotaProviderState` lists so unchanged usage updates
/// never emit redundant `DamageKind::Chrome` redraws.
pub fn quota_states_equal(a: &[QuotaProviderState], b: &[QuotaProviderState]) -> bool {
    if a.len() != b.len() {
        return false;
    }
    a.iter().zip(b.iter()).all(|(lhs, rhs)| match (lhs, rhs) {
        (
            QuotaProviderState::Unknown { provider: p1 },
            QuotaProviderState::Unknown { provider: p2 },
        ) => p1 == p2,
        (
            QuotaProviderState::Error {
                provider: p1,
                reason: r1,
            },
            QuotaProviderState::Error {
                provider: p2,
                reason: r2,
            },
        ) => p1 == p2 && r1 == r2,
        (QuotaProviderState::Data(d1), QuotaProviderState::Data(d2)) => {
            d1.tag == d2.tag
                && d1.provider == d2.provider
                && d1.sub_group == d2.sub_group
                && d1.note == d2.note
                && d1.note_stale == d2.note_stale
                && d1.info_text == d2.info_text
                && match (&d1.chip, &d2.chip) {
                    (None, None) => true,
                    (Some(c1), Some(c2)) => {
                        c1.label == c2.label && c1.pct_text == c2.pct_text && c1.open == c2.open
                    }
                    _ => false,
                }
                && bars_equal(&d1.bars, &d2.bars)
        }
        _ => false,
    })
}

/// Exact structural equality for optional agy multi-group popover data.
pub fn agy_popover_equal(a: Option<&[AgyPopoverGroup]>, b: Option<&[AgyPopoverGroup]>) -> bool {
    match (a, b) {
        (None, None) => true,
        (Some(g1), Some(g2)) => {
            g1.len() == g2.len()
                && g1.iter().zip(g2.iter()).all(|(lhs, rhs)| {
                    lhs.name == rhs.name
                        && lhs.hint == rhs.hint
                        && lhs.active == rhs.active
                        && bars_equal(&lhs.bars, &rhs.bars)
                })
        }
        _ => false,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use ade_usage::{AgyGroupKind, ClaudeQuotaSummary, CodexSnapshot, QuotaWindow};

    #[test]
    fn agy_free_workspace_and_unknown_map_to_expected_ui_states() {
        let now = 1_800_000_000i64;

        let free_snap = UsageSnapshot {
            agy: Some(AgyQuotaSnapshot {
                plan: AgyPlanKind::FreeOrPlus,
                groups: vec![AgyGroupQuota {
                    kind: AgyGroupKind::Gemini,
                    display_name: "Gemini".into(),
                    five_hour: None,
                    weekly: Some(QuotaWindow::from_remaining_fraction(
                        0.72,
                        Some(now + 345_600),
                        Some(10_080),
                    )),
                }],
                updated_at_epoch: Some(now - 10),
                context_remaining_pct: None,
                session_status_known: false,
            }),
            ..Default::default()
        };
        let ui_free = usage_to_ui_quota(&free_snap, now, 0);
        assert!(matches!(
            ui_free[0],
            QuotaProviderState::Unknown {
                provider: Provider::Claude
            }
        ));
        assert!(matches!(
            ui_free[1],
            QuotaProviderState::Unknown {
                provider: Provider::Codex
            }
        ));
        match &ui_free[2] {
            QuotaProviderState::Data(d) => {
                assert_eq!(d.bars.len(), 1);
                assert_eq!(d.bars[0].label, "Haftalık");
                assert_eq!(d.bars[0].remaining_pct, Some(72));
                assert!(d.chip.is_none());
            }
            other => panic!("expected Free/Plus Data, got {other:?}"),
        }

        let ws_snap = UsageSnapshot {
            agy: Some(AgyQuotaSnapshot {
                plan: AgyPlanKind::WorkspaceOrPayg {
                    info_text: "Teams kotası · kalan miktar paylaşılmıyor".into(),
                },
                groups: Vec::new(),
                updated_at_epoch: Some(now - 10),
                context_remaining_pct: None,
                session_status_known: false,
            }),
            ..Default::default()
        };
        let ui_ws = usage_to_ui_quota(&ws_snap, now, 0);
        match &ui_ws[2] {
            QuotaProviderState::Data(d) => {
                assert!(d.bars.is_empty());
                assert_eq!(
                    d.info_text.as_deref(),
                    Some("Teams kotası · kalan miktar paylaşılmıyor")
                );
            }
            other => panic!("expected Workspace Data, got {other:?}"),
        }

        let unk_snap = UsageSnapshot {
            agy: Some(AgyQuotaSnapshot::default()),
            ..Default::default()
        };
        let ui_unk = usage_to_ui_quota(&unk_snap, now, 0);
        assert!(matches!(
            ui_unk[2],
            QuotaProviderState::Unknown {
                provider: Provider::Agy
            }
        ));
    }

    #[test]
    fn claude_stale_snapshot_marks_expired_window_as_reset_unknown_and_roundtrips_cache() {
        let now = 1_800_020_000i64;
        let snap = UsageSnapshot {
            claude_quota: Some(ClaudeQuotaSummary {
                // 5-hour window reset already passed 10 minutes ago!
                five_hour: Some(QuotaWindow::from_used_pct(
                    86.0,
                    Some(now - 600),
                    Some(300),
                )),
                // 7-day window still active
                seven_day: Some(QuotaWindow::from_used_pct(
                    40.0,
                    Some(now + 172_800),
                    Some(10_080),
                )),
                updated_at_epoch: Some(now - 3 * 3600),
            }),
            ..Default::default()
        };

        let ui = usage_to_ui_quota_with_options(&snap, now, 0, false, true, false, None);
        match &ui[0] {
            QuotaProviderState::Data(d) => {
                assert!(d.note_stale);
                assert_eq!(d.note.as_deref(), Some("eski · 3 sa önce"));
                assert_eq!(
                    d.bars[0].remaining_pct, None,
                    "expired reset window must NOT display old percentage as current"
                );
                assert_eq!(d.bars[0].reset_text, "sıfırlandı");
                assert_eq!(d.bars[1].remaining_pct, Some(60));
            }
            other => panic!("expected Claude Data, got {other:?}"),
        }

        // Round-trip through PersistedQuotaCache
        let cache = usage_to_persisted_quota_cache(&snap).expect("cache produced");
        let (restored_claude, restored_agy) = persisted_quota_cache_to_usage(&cache);
        assert!(restored_agy.is_none());
        let rc = restored_claude.expect("restored claude");
        assert_eq!(rc.seven_day.as_ref().and_then(|w| w.remaining_pct), Some(60));
        assert_eq!(rc.updated_at_epoch, Some(now - 3 * 3600));
    }

    #[test]
    fn agy_error_reason_renders_quiet_error_state_when_no_cached_data() {
        let now = 1_800_000_000i64;
        let empty = UsageSnapshot::default();
        let ui = usage_to_ui_quota_with_options(
            &empty,
            now,
            0,
            false,
            false,
            false,
            Some("oturum açılmamış"),
        );
        assert!(matches!(
            &ui[2],
            QuotaProviderState::Error {
                provider: Provider::Agy,
                reason
            } if reason == "oturum açılmamış"
        ));
    }

    #[test]
    fn claude_partial_window_and_codex_missing_primary_never_fabricate_data() {
        let now = 1_800_000_000i64;
        let snap = UsageSnapshot {
            claude_quota: Some(ClaudeQuotaSummary {
                five_hour: Some(QuotaWindow::from_used_pct(
                    15.0,
                    Some(now + 3600),
                    Some(300),
                )),
                seven_day: None,
                updated_at_epoch: Some(now - 5),
            }),
            codex: Some(CodexSnapshot {
                primary_quota: None,
                context_remaining_pct: Some(80),
                ..Default::default()
            }),
            ..Default::default()
        };
        let ui = usage_to_ui_quota(&snap, now, 0);
        match &ui[0] {
            QuotaProviderState::Data(d) => {
                assert_eq!(d.bars[0].remaining_pct, Some(85));
                assert_eq!(d.bars[1].remaining_pct, None);
            }
            other => panic!("expected Claude Data, got {other:?}"),
        }
        assert!(matches!(
            ui[1],
            QuotaProviderState::Unknown {
                provider: Provider::Codex
            }
        ));
    }

    #[test]
    fn quota_states_equal_detects_single_field_mutations() {
        let now = 1_800_000_000i64;
        let base_snap = UsageSnapshot {
            claude_quota: Some(ClaudeQuotaSummary {
                five_hour: Some(QuotaWindow::from_used_pct(
                    20.0,
                    Some(now + 3600),
                    Some(300),
                )),
                seven_day: Some(QuotaWindow::from_used_pct(
                    10.0,
                    Some(now + 86_400),
                    Some(10_080),
                )),
                updated_at_epoch: Some(now - 5),
            }),
            ..Default::default()
        };
        let a = usage_to_ui_quota(&base_snap, now, 0);
        let mut b = usage_to_ui_quota(&base_snap, now, 0);
        assert!(quota_states_equal(&a, &b));

        if let QuotaProviderState::Data(ref mut d) = b[0] {
            d.bars[0].stale = true;
        }
        assert!(!quota_states_equal(&a, &b));
    }

    #[test]
    fn agy_popover_maps_both_groups_with_5h_weekly_pct_and_reset_text() {
        let now = 1_800_000_000i64;
        let agy = AgyQuotaSnapshot {
            plan: AgyPlanKind::ProOrUltra,
            groups: vec![
                AgyGroupQuota {
                    kind: AgyGroupKind::Gemini,
                    display_name: "Gemini".into(),
                    five_hour: Some(QuotaWindow::from_remaining_fraction(
                        0.87,
                        Some(now + 10_800),
                        Some(300),
                    )),
                    weekly: Some(QuotaWindow::from_remaining_fraction(
                        0.89,
                        Some(now + 432_000),
                        Some(10_080),
                    )),
                },
                AgyGroupQuota {
                    kind: AgyGroupKind::ClaudeAndGpt,
                    display_name: "Claude ve GPT".into(),
                    five_hour: Some(QuotaWindow::from_remaining_fraction(
                        0.64,
                        Some(now + 3_600),
                        Some(300),
                    )),
                    weekly: Some(QuotaWindow::from_remaining_fraction(
                        0.50,
                        Some(now + 432_000),
                        Some(10_080),
                    )),
                },
            ],
            updated_at_epoch: Some(now - 10),
            context_remaining_pct: None,
            session_status_known: false,
        };

        let groups = usage_to_agy_popover(Some(&agy), now).expect("two agy groups");
        assert_eq!(groups.len(), 2);
        assert_eq!(groups[0].name, "Gemini");
        assert!(groups[0].active);
        assert_eq!(groups[0].bars.len(), 2);
        assert_eq!(groups[0].bars[0].label, "5 saatlik");
        assert_eq!(groups[0].bars[0].remaining_pct, Some(87));
        assert_eq!(groups[0].bars[0].reset_text, "3 sa sonra");
        assert_eq!(groups[0].bars[1].label, "Haftalık");
        assert_eq!(groups[0].bars[1].remaining_pct, Some(89));
        assert_eq!(groups[0].bars[1].reset_text, "5 gün sonra");

        assert_eq!(groups[1].name, "Claude ve GPT");
        assert!(!groups[1].active);
        assert_eq!(groups[1].bars.len(), 2);
        assert_eq!(groups[1].bars[0].label, "5 saatlik");
        assert_eq!(groups[1].bars[0].remaining_pct, Some(64));
        assert_eq!(groups[1].bars[0].reset_text, "1 sa sonra");
        assert_eq!(groups[1].bars[1].label, "Haftalık");
        assert_eq!(groups[1].bars[1].remaining_pct, Some(50));
        assert_eq!(groups[1].bars[1].reset_text, "5 gün sonra");

        let mut modified = groups.clone();
        assert!(agy_popover_equal(Some(&groups), Some(&modified)));
        modified[1].bars[1].remaining_pct = Some(49);
        assert!(!agy_popover_equal(Some(&groups), Some(&modified)));
    }

    #[test]
    fn agy_strip_picks_most_restrictive_window_uses_chevron_only_chip_and_maps_quota_reached() {
        let now = 1_800_000_000i64;
        let snap = UsageSnapshot {
            agy: Some(AgyQuotaSnapshot {
                plan: AgyPlanKind::ProOrUltra,
                groups: vec![
                    AgyGroupQuota {
                        kind: AgyGroupKind::Gemini,
                        display_name: "Gemini".into(),
                        five_hour: Some(QuotaWindow::from_remaining_fraction(
                            0.0,
                            Some(now + 5_040), // 1 sa 24 dk
                            Some(300),
                        )),
                        weekly: Some(QuotaWindow::from_remaining_fraction(
                            0.89,
                            Some(now + 432_000),
                            Some(10_080),
                        )),
                    },
                    AgyGroupQuota {
                        kind: AgyGroupKind::ClaudeAndGpt,
                        display_name: "Claude ve GPT".into(),
                        five_hour: Some(QuotaWindow::from_remaining_fraction(
                            0.64,
                            Some(now + 3_600),
                            Some(300),
                        )),
                        weekly: Some(QuotaWindow::from_remaining_fraction(
                            0.50,
                            Some(now + 432_000),
                            Some(10_080),
                        )),
                    },
                ],
                updated_at_epoch: Some(now - 10),
                context_remaining_pct: None,
                session_status_known: false,
            }),
            ..Default::default()
        };

        let ui = usage_to_ui_quota(&snap, now, 0);
        match &ui[2] {
            QuotaProviderState::Data(d) => {
                assert!(d.sub_group.is_none(), "simplified capsule omits sub_group");
                assert_eq!(d.bars.len(), 1, "simplified capsule shows single most-restrictive bar");
                assert_eq!(d.bars[0].remaining_pct, Some(0));
                assert_eq!(d.bars[0].reset_text, "1 sa 24 dk sonra");
                let chip = d.chip.as_ref().expect("multi-group disclosure chevron");
                assert!(chip.label.is_empty() && chip.pct_text.is_empty());
            }
            other => panic!("expected simplified agy Data, got {other:?}"),
        }

        // Popover still exposes both groups × 5h/weekly
        let popover = usage_to_agy_popover(snap.agy.as_ref(), now).expect("2-group popover");
        assert_eq!(popover.len(), 2);
        assert_eq!(popover[0].bars.len(), 2);
        assert_eq!(popover[1].bars.len(), 2);

        // HTTP 429 QuotaReached concise label
        assert_eq!(
            concise_agy_error_label(ade_usage::AgyFetchError::QuotaReached.user_hint_tr()),
            "kota doldu"
        );
    }
}
