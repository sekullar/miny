//! UI-independent intermediate usage, context, staleness, and status types.

use std::collections::BTreeMap;

/// Default staleness thresholds in seconds.
pub const CLAUDE_STALE_SECS: i64 = 15 * 60;
pub const CODEX_STALE_SECS: i64 = 30 * 60;
pub const AGY_STALE_SECS: i64 = 30 * 60;

/// Single rate-limit window (e.g., 5h, weekly, or 30-day).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct QuotaWindow {
    /// Used percentage in tenths of a percent (`0..=1000`, e.g. `865` = 86.5%).
    pub used_pct_tenths: Option<u16>,
    /// Remaining percentage (`0..=100`).
    pub remaining_pct: Option<u8>,
    /// Unix epoch seconds when this window resets.
    pub resets_at_epoch: Option<i64>,
    /// Duration of the rate-limit window in minutes (e.g. `300`, `10080`, `43200`).
    pub window_minutes: Option<u32>,
}

impl QuotaWindow {
    pub fn from_used_pct(
        used_pct: f64,
        resets_at_epoch: Option<i64>,
        window_minutes: Option<u32>,
    ) -> Self {
        let clamped_used = used_pct.clamp(0.0, 100.0);
        let used_tenths = (clamped_used * 10.0).round() as u16;
        let remaining = (100.0 - clamped_used).round().clamp(0.0, 100.0) as u8;
        Self {
            used_pct_tenths: Some(used_tenths),
            remaining_pct: Some(remaining),
            resets_at_epoch,
            window_minutes,
        }
    }

    pub fn from_remaining_fraction(
        remaining_fraction: f64,
        resets_at_epoch: Option<i64>,
        window_minutes: Option<u32>,
    ) -> Self {
        let clamped_rem = remaining_fraction.clamp(0.0, 1.0);
        let remaining = (clamped_rem * 100.0).round().clamp(0.0, 100.0) as u8;
        let used_tenths = ((1.0 - clamped_rem) * 1000.0).round().clamp(0.0, 1000.0) as u16;
        Self {
            used_pct_tenths: Some(used_tenths),
            remaining_pct: Some(remaining),
            resets_at_epoch,
            window_minutes,
        }
    }

    /// Returns `true` if this window has a reset timestamp that is already in the past.
    pub fn is_expired(&self, now_epoch: i64) -> bool {
        self.resets_at_epoch.is_some_and(|ts| ts <= now_epoch)
    }

    /// Effective remaining percentage at `now_epoch`: returns `None` once the reset time has
    /// passed so an old cached/stale window is never presented as current remaining quota.
    pub fn effective_remaining_pct(&self, now_epoch: i64) -> Option<u8> {
        if self.is_expired(now_epoch) {
            None
        } else {
            self.remaining_pct
        }
    }
}

/// Evaluate whether a snapshot timestamp is stale relative to `now_epoch`.
pub fn is_timestamp_stale(updated_at_epoch: Option<i64>, now_epoch: i64, max_age_secs: i64) -> bool {
    let Some(ts) = updated_at_epoch else {
        return false;
    };
    now_epoch.saturating_sub(ts) >= max_age_secs
}

/// Numeric-only Claude context window metrics from statusLine JSON.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeContext {
    pub remaining_pct: Option<u8>,
    pub used_pct: Option<u8>,
    pub context_window_size: Option<u64>,
    pub total_input_tokens: Option<u64>,
    pub total_output_tokens: Option<u64>,
    pub exceeds_200k_tokens: Option<bool>,
}

/// Parsed Claude statusLine snapshot (strictly numeric/model/quota fields, no IDs/paths/chat).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeStatusSnapshot {
    pub model_display_name: Option<String>,
    pub context: ClaudeContext,
    pub five_hour: Option<QuotaWindow>,
    pub seven_day: Option<QuotaWindow>,
    pub updated_at_epoch: Option<i64>,
}

impl ClaudeStatusSnapshot {
    pub fn is_stale(&self, now_epoch: i64, threshold_secs: i64) -> bool {
        is_timestamp_stale(self.updated_at_epoch, now_epoch, threshold_secs)
    }

    pub fn has_quota(&self) -> bool {
        self.five_hour.is_some() || self.seven_day.is_some()
    }
}

/// Aggregated Claude account quota (taken from the freshest statusLine file carrying `rate_limits`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeQuotaSummary {
    pub five_hour: Option<QuotaWindow>,
    pub seven_day: Option<QuotaWindow>,
    pub updated_at_epoch: Option<i64>,
}

impl ClaudeQuotaSummary {
    pub fn is_stale(&self, now_epoch: i64, threshold_secs: i64) -> bool {
        is_timestamp_stale(self.updated_at_epoch, now_epoch, threshold_secs)
    }
}

/// Per-session Claude usage projection (keyed by Miny session id, e.g. `"s1"`).
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ClaudeSessionUsage {
    pub context_remaining_pct: Option<u8>,
    pub model_display_name: Option<String>,
    pub updated_at_epoch: Option<i64>,
}

impl ClaudeSessionUsage {
    pub fn is_stale(&self, now_epoch: i64, threshold_secs: i64) -> bool {
        is_timestamp_stale(self.updated_at_epoch, now_epoch, threshold_secs)
    }
}

/// Runtime status read from `~/.claude/sessions/<pid>.json` (`status` field only).
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub enum ClaudeRuntimeStatus {
    Busy,
    Idle,
    Waiting,
    #[default]
    Unknown,
}

/// Numeric/status-only record extracted from `~/.claude/sessions/<pid>.json`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct ClaudeSessionState {
    pub pid: u32,
    pub status: ClaudeRuntimeStatus,
    pub status_updated_at_epoch: Option<i64>,
}

/// Numeric-only snapshot extracted from the tail of a Codex `rollout-*.jsonl` file.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct CodexSnapshot {
    pub primary_quota: Option<QuotaWindow>,
    pub secondary_quota: Option<QuotaWindow>,
    pub context_remaining_pct: Option<u8>,
    pub context_window_size: Option<u64>,
    pub last_input_tokens: Option<u64>,
    pub event_timestamp_epoch: Option<i64>,
    pub updated_at_epoch: Option<i64>,
    /// Number of malformed or truncated lines encountered while scanning the tail.
    pub parse_errors: usize,
}

impl CodexSnapshot {
    pub fn is_stale(&self, now_epoch: i64, threshold_secs: i64) -> bool {
        is_timestamp_stale(self.updated_at_epoch, now_epoch, threshold_secs)
    }

    pub fn has_any_data(&self) -> bool {
        self.primary_quota.is_some() || self.context_remaining_pct.is_some()
    }
}

/// agy account quota plan classification.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum AgyPlanKind {
    ProOrUltra,
    FreeOrPlus,
    WorkspaceOrPayg { info_text: String },
    #[default]
    Unknown,
}

/// agy model quota group identity.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AgyGroupKind {
    Gemini,
    ClaudeAndGpt,
    Other(String),
}

/// Quota buckets for one agy model group.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AgyGroupQuota {
    pub kind: AgyGroupKind,
    pub display_name: String,
    pub five_hour: Option<QuotaWindow>,
    pub weekly: Option<QuotaWindow>,
}

/// Parsed snapshot from `agy usage --json`.
///
/// Phase 4b intentionally leaves `context_remaining_pct` as `None` and `session_status_known` as
/// `false` because reading agy's SQLite/protobuf stores would require extra dependencies.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct AgyQuotaSnapshot {
    pub plan: AgyPlanKind,
    pub groups: Vec<AgyGroupQuota>,
    pub updated_at_epoch: Option<i64>,
    pub context_remaining_pct: Option<u8>,
    pub session_status_known: bool,
}

impl AgyQuotaSnapshot {
    pub fn is_stale(&self, now_epoch: i64, threshold_secs: i64) -> bool {
        is_timestamp_stale(self.updated_at_epoch, now_epoch, threshold_secs)
    }

    pub fn primary_group(&self) -> Option<&AgyGroupQuota> {
        self.groups
            .iter()
            .find(|g| g.kind == AgyGroupKind::Gemini)
            .or_else(|| self.groups.first())
    }

    pub fn secondary_group(&self) -> Option<&AgyGroupQuota> {
        let primary = self.primary_group()?;
        self.groups.iter().find(|g| g.kind != primary.kind)
    }
}

/// Combined usage update delivered into `AppModel` via `AppEvent::UsageUpdated`.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct UsageSnapshot {
    pub claude_quota: Option<ClaudeQuotaSummary>,
    pub claude_sessions: BTreeMap<String, ClaudeSessionUsage>,
    pub claude_pid_status: BTreeMap<u32, ClaudeSessionState>,
    pub codex: Option<CodexSnapshot>,
    pub agy: Option<AgyQuotaSnapshot>,
}
