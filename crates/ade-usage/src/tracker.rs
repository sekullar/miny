//! Low-overhead local file change tracker (mtime + size fingerprinting, zero idle threads).

use std::{
    collections::BTreeMap,
    fs,
    path::{Path, PathBuf},
    time::{Duration, SystemTime},
};

use crate::{
    claude::{
        default_claude_sessions_dir, default_status_dir, read_claude_sessions_dir, read_status_dir,
    },
    codex::{DEFAULT_TAIL_MAX_BYTES, find_latest_rollout, read_rollout_tail, resolve_codex_home},
    types::{AgyQuotaSnapshot, UsageSnapshot},
};

/// Minimum interval between local mtime checks while the main window is visible.
pub const USAGE_POLL_INTERVAL: Duration = Duration::from_secs(10);

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct DirFingerprint {
    entries: BTreeMap<String, (u64, u128)>,
}

#[derive(Clone, Debug, Default, PartialEq, Eq)]
struct FileFingerprint {
    path: Option<PathBuf>,
    len: u64,
    mtime_nanos: u128,
}

fn system_time_nanos(t: SystemTime) -> u128 {
    t.duration_since(SystemTime::UNIX_EPOCH)
        .map_or(0, |d| d.as_nanos())
}

fn fingerprint_json_dir(dir: &Path, digits_only_stem: bool) -> DirFingerprint {
    let mut entries = BTreeMap::new();
    let Ok(read_dir) = fs::read_dir(dir) else {
        return DirFingerprint { entries };
    };
    for entry in read_dir.flatten() {
        let path = entry.path();
        if path.extension().and_then(|e| e.to_str()) != Some("json") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if stem.starts_with('.') {
            continue;
        }
        if digits_only_stem && (stem.is_empty() || !stem.bytes().all(|b| b.is_ascii_digit())) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let mtime = meta.modified().map(system_time_nanos).unwrap_or(0);
        entries.insert(stem.to_owned(), (meta.len(), mtime));
    }
    DirFingerprint { entries }
}

fn fingerprint_file(path: Option<&Path>) -> FileFingerprint {
    let Some(p) = path else {
        return FileFingerprint::default();
    };
    let Ok(meta) = fs::metadata(p) else {
        return FileFingerprint::default();
    };
    let mtime_nanos = meta.modified().map(system_time_nanos).unwrap_or(0);
    FileFingerprint {
        path: Some(p.to_path_buf()),
        len: meta.len(),
        mtime_nanos,
    }
}

/// Tracks local usage sources (Claude statusLine dir, Claude sessions dir, Codex latest rollout)
/// using metadata fingerprints so unchanged files incur zero file reads and zero JSON parses.
#[derive(Debug)]
pub struct LocalUsageTracker {
    status_dir: PathBuf,
    claude_sessions_dir: Option<PathBuf>,
    codex_home: Option<PathBuf>,
    claude_enabled: bool,
    initialized: bool,
    status_fp: DirFingerprint,
    claude_sessions_fp: DirFingerprint,
    codex_fp: FileFingerprint,
    snapshot: UsageSnapshot,
}

impl LocalUsageTracker {
    pub fn from_defaults() -> Self {
        Self::new(
            default_status_dir(),
            default_claude_sessions_dir(),
            resolve_codex_home(),
        )
    }

    pub fn new(
        status_dir: PathBuf,
        claude_sessions_dir: Option<PathBuf>,
        codex_home: Option<PathBuf>,
    ) -> Self {
        Self {
            status_dir,
            claude_sessions_dir,
            codex_home,
            claude_enabled: true,
            initialized: false,
            status_fp: DirFingerprint::default(),
            claude_sessions_fp: DirFingerprint::default(),
            codex_fp: FileFingerprint::default(),
            snapshot: UsageSnapshot::default(),
        }
    }

    /// Enable or disable local Claude statusLine and session status reading.
    /// When disabled, clears cached Claude data and returns the updated snapshot if changed.
    pub fn set_claude_enabled(&mut self, enabled: bool) -> Option<UsageSnapshot> {
        if self.claude_enabled == enabled {
            return None;
        }
        self.claude_enabled = enabled;
        if !enabled {
            let before = self.snapshot.clone();
            self.snapshot.claude_quota = None;
            self.snapshot.claude_sessions.clear();
            self.snapshot.claude_pid_status.clear();
            self.status_fp = DirFingerprint::default();
            self.claude_sessions_fp = DirFingerprint::default();
            if self.snapshot != before {
                return Some(self.snapshot.clone());
            }
            return None;
        }
        self.initialized = false;
        self.poll_local()
    }

    pub fn claude_enabled(&self) -> bool {
        self.claude_enabled
    }

    /// Update the cached agy snapshot (produced by startup or manual refresh) and return the
    /// combined snapshot if it changed.
    pub fn apply_agy_snapshot(&mut self, agy: Option<AgyQuotaSnapshot>) -> Option<UsageSnapshot> {
        if self.snapshot.agy == agy {
            return None;
        }
        self.snapshot.agy = agy;
        Some(self.snapshot.clone())
    }

    /// Update the cached Claude quota summary (e.g. from the on-demand hidden `/usage` probe)
    /// without overwriting a fresher live `statusLine` reading.
    pub fn apply_claude_quota_snapshot(
        &mut self,
        claude: Option<crate::types::ClaudeQuotaSummary>,
    ) -> Option<UsageSnapshot> {
        let next = claude?;
        let keep_existing = self.snapshot.claude_quota.as_ref().is_some_and(|prev| {
            prev.updated_at_epoch.unwrap_or(0) > next.updated_at_epoch.unwrap_or(0)
        });
        if keep_existing || self.snapshot.claude_quota.as_ref() == Some(&next) {
            return None;
        }
        self.snapshot.claude_quota = Some(next);
        Some(self.snapshot.clone())
    }

    /// Inspect metadata fingerprints and re-parse ONLY sources whose files actually changed.
    /// Returns `Some(UsageSnapshot)` only when the parsed snapshot differs from the previous one.
    pub fn poll_local(&mut self) -> Option<UsageSnapshot> {
        let mut parsed_any = false;
        let before = self.snapshot.clone();

        if self.claude_enabled {
            let next_status_fp = fingerprint_json_dir(&self.status_dir, false);
            if !self.initialized || next_status_fp != self.status_fp {
                self.status_fp = next_status_fp;
                let (quota, sessions) = read_status_dir(&self.status_dir);
                if let Some(disk_quota) = quota {
                    let keep_existing = self.snapshot.claude_quota.as_ref().is_some_and(|prev| {
                        prev.updated_at_epoch.unwrap_or(0) > disk_quota.updated_at_epoch.unwrap_or(0)
                    });
                    if !keep_existing {
                        self.snapshot.claude_quota = Some(disk_quota);
                    }
                }
                self.snapshot.claude_sessions = sessions;
                parsed_any = true;
            }

            if let Some(ref sessions_dir) = self.claude_sessions_dir {
                let next_cs_fp = fingerprint_json_dir(sessions_dir, true);
                if !self.initialized || next_cs_fp != self.claude_sessions_fp {
                    self.claude_sessions_fp = next_cs_fp;
                    self.snapshot.claude_pid_status = read_claude_sessions_dir(sessions_dir);
                    parsed_any = true;
                }
            }
        }

        if let Some(ref codex_home) = self.codex_home {
            let latest = find_latest_rollout(codex_home);
            let next_codex_fp = fingerprint_file(latest.as_deref());
            if !self.initialized || next_codex_fp != self.codex_fp {
                self.codex_fp = next_codex_fp;
                self.snapshot.codex = latest
                    .as_deref()
                    .and_then(|p| read_rollout_tail(p, DEFAULT_TAIL_MAX_BYTES).ok().flatten());
                parsed_any = true;
            }
        }

        self.initialized = true;
        if parsed_any && self.snapshot != before {
            Some(self.snapshot.clone())
        } else {
            None
        }
    }

    /// Force a local-only rescan (no network, no subprocesses) of Claude statusLine/session files
    /// and Codex rollouts. Re-discovers default Codex home if constructed via `from_defaults`.
    pub fn force_rescan_local(&mut self) -> Option<UsageSnapshot> {
        if self.codex_home.is_none() {
            self.codex_home = resolve_codex_home();
        }
        self.initialized = false;
        self.status_fp = DirFingerprint::default();
        self.claude_sessions_fp = DirFingerprint::default();
        self.codex_fp = FileFingerprint::default();
        self.poll_local()
    }

    /// Seed the tracker's cached Claude/agy snapshots from persisted `state.json` at startup
    /// before the first live scan finishes.
    pub fn seed_cached(
        &mut self,
        claude_quota: Option<crate::types::ClaudeQuotaSummary>,
        agy: Option<AgyQuotaSnapshot>,
    ) {
        if self.snapshot.claude_quota.is_none() {
            self.snapshot.claude_quota = claude_quota;
        }
        if self.snapshot.agy.is_none() {
            self.snapshot.agy = agy;
        }
    }

    pub fn current(&self) -> &UsageSnapshot {
        &self.snapshot
    }
}
